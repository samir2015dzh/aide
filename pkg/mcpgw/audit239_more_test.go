package mcpgw

import (
	"context"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	"github.com/samir2015dzh/aide/pkg/relay"
)

// Regression tests for what 工单 #239's gateway work found besides the
// audit's items.

// 工单 #239 (found with G-L02): a check of a doorbell cleared, or set again,
// while it rang lists no ring of its own and marks nothing as rung.
func TestG239CheckOfAChangedDoorbellLeavesNoRing(t *testing.T) {
	var during atomic.Value // func(), run as the webhook answers
	hook := httptest.NewServer(http.HandlerFunc(func(http.ResponseWriter, *http.Request) {
		if f, _ := during.Load().(func()); f != nil {
			f()
		}
	}))
	defer hook.Close()
	f := newFixture(t, func(c *Config) { c.WebhookClient = hook.Client() })
	ctx := context.Background()
	owner, inbox := f.g.cfg.Relay.SingleOwner(), "c_bot"
	put := func(url string) *Doorbell {
		d := &Doorbell{OwnerID: owner, Inbox: inbox, URL: url, UpdatedAt: f.clock.now()}
		d.SealedSecret, _ = f.g.cfg.Vault.Seal([]byte("secret"), doorbellAAD(d, "secret"))
		if err := f.g.doorbells.PutDoorbell(ctx, d); err != nil {
			t.Fatal(err)
		}
		return d
	}
	if err := f.g.cfg.Relay.Store().PutMessage(owner, relay.Message{ID: "m1", Inbox: inbox, Sealed: []byte("x"), ReceivedAt: time.Now(),
		ExpiresAt: time.Now().Add(time.Hour)}); err != nil {
		t.Fatal(err)
	}
	key := bellKey(owner, inbox, "")
	noRing := func(what string) {
		t.Helper()
		if rs, _ := f.g.doorbells.ListRings(ctx, owner, inbox, ""); len(rs) != 0 {
			t.Fatalf("%s: rings listed %+v", what, rs)
		}
		f.g.rings.mu.Lock()
		st := f.g.rings.state[key]
		f.g.rings.mu.Unlock()
		if st != nil {
			t.Fatalf("%s: what waits is marked rung", what)
		}
	}

	// Cleared while it was checked.
	put(hook.URL)
	during.Store(func() { f.g.doorbells.DeleteDoorbell(ctx, owner, inbox, "") })
	f.g.CheckWake(ctx, owner, inbox, "")
	noRing("cleared")

	// Set again, to another webhook, while it was checked.
	put(hook.URL)
	during.Store(func() {
		f.clock.add(time.Second)
		put(hook.URL + "/new")
	})
	f.g.CheckWake(ctx, owner, inbox, "")
	during.Store(func() {})
	noRing("set again")
}

// 工单 #239 (found with G-01): the connection a revocation ends is ended
// within the gateway's life: Close waits for it, and nothing starts after.
func TestG239CloseWaitsForARevokedAgentsEnd(t *testing.T) {
	h := &hookedBackend{}
	f := newFixture(t, withHooks(h))
	release := make(chan struct{})
	var once sync.Once
	t.Cleanup(func() { once.Do(func() { close(release) }) })
	var calls atomic.Int32
	h.mu.Lock()
	h.listConnections = func(fl ConnectionFilter) {
		if fl.OwnerID == "o_gone" {
			calls.Add(1)
			<-release
		}
	}
	h.mu.Unlock()
	f.g.Forget(context.Background(), "o_gone", "c_gone")
	closed := make(chan struct{})
	go func() {
		f.g.Close()
		close(closed)
	}()
	select {
	case <-closed:
		t.Fatal("Close returned while a revoked agent's connection was being ended")
	case <-time.After(200 * time.Millisecond):
	}
	once.Do(func() { close(release) })
	<-closed
	before := calls.Load()
	f.g.Forget(context.Background(), "o_gone", "c_gone")
	time.Sleep(200 * time.Millisecond)
	if calls.Load() != before {
		t.Fatal("a closed gateway ended connections")
	}
}

// sharedStore is the nodes' shared state, for tests: claims only.
type sharedStore struct {
	mu     sync.Mutex
	claims map[string]time.Time
}

// sharedNode is one node's view of it, counting its recalls' claims.
type sharedNode struct {
	s       *sharedStore
	recalls atomic.Int32
}

func (n *sharedNode) Lock(context.Context, string, time.Duration) (func(), error) {
	return func() {}, nil
}
func (n *sharedNode) Lead(string, time.Duration) bool                        { return true }
func (n *sharedNode) Allow(string, string, int, time.Duration) (bool, error) { return true, nil }
func (n *sharedNode) Claim(name string, ttl time.Duration) bool {
	if strings.HasPrefix(name, "ring-recall:") {
		n.recalls.Add(1)
	}
	n.s.mu.Lock()
	defer n.s.mu.Unlock()
	if until, ok := n.s.claims[name]; ok && time.Now().Before(until) {
		return false
	}
	if n.s.claims == nil {
		n.s.claims = map[string]time.Time{}
	}
	n.s.claims[name] = time.Now().Add(ttl)
	return true
}

// 工单 #239 (found with G-02): on a center of several nodes, the rings a
// doorbell owed are taken up by one node of those that restart, not by
// each.
func TestG239RecalledRingsOnOneNode(t *testing.T) {
	store := &sharedStore{}
	f, d, _ := ringFixture(t, func(c *Config) { c.Shared = &sharedNode{s: store} })
	ctx := context.Background()
	d.LastRingAt, d.UpdatedAt = f.clock.now().Add(-5*time.Minute), f.clock.now()
	if err := f.g.doorbells.PutDoorbell(ctx, d); err != nil {
		t.Fatal(err)
	}
	key := bellKey(d.OwnerID, d.Inbox, d.Name)
	type node struct {
		g      *Gateway
		shared *sharedNode
	}
	var nodes []node
	for range 2 {
		cfg := f.g.cfg
		n := &sharedNode{s: store}
		cfg.Shared = n
		g, err := New(cfg)
		if err != nil {
			t.Fatal(err)
		}
		t.Cleanup(g.Close)
		nodes = append(nodes, node{g, n})
	}
	holds := func(g *Gateway) bool {
		g.rings.mu.Lock()
		defer g.rings.mu.Unlock()
		return g.rings.state[key] != nil
	}
	eventually(t, "the restarted nodes' recall", func() bool {
		a, b := holds(nodes[0].g), holds(nodes[1].g)
		return a && b || a && nodes[1].shared.recalls.Load() > 0 || b && nodes[0].shared.recalls.Load() > 0
	})
	if holds(nodes[0].g) == holds(nodes[1].g) {
		t.Fatal("both nodes took up the owed rings")
	}
}
