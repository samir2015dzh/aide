package mcpgw

import (
	"context"
	"errors"
	"net/http"
	"net/http/httptest"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	"github.com/samir2015dzh/aide/pkg/relay"
)

// Regression tests for 工单 #239's MCP gateway leads that held (G-L01,
// G-L02, G-L03, G-L05, G-L07).

// ringFixture is a fixture whose doorbells ring a counting webhook, with an
// agent's doorbell and a message waiting for it.
func ringFixture(t *testing.T, mod func(*Config)) (f *fixture, d *Doorbell, rings *atomic.Int32) {
	t.Helper()
	rings = &atomic.Int32{}
	hook := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) { rings.Add(1) }))
	t.Cleanup(hook.Close)
	f = newFixture(t, func(c *Config) {
		c.WebhookClient = hook.Client()
		if mod != nil {
			mod(c)
		}
	})
	ctx := context.Background()
	d = &Doorbell{OwnerID: f.g.cfg.Relay.SingleOwner(), Inbox: "c_bot", URL: hook.URL, UpdatedAt: f.clock.now()}
	var err error
	if d.SealedSecret, err = f.g.cfg.Vault.Seal([]byte("secret"), doorbellAAD(d, "secret")); err != nil {
		t.Fatal(err)
	}
	if err := f.g.doorbells.PutDoorbell(ctx, d); err != nil {
		t.Fatal(err)
	}
	if err := f.g.cfg.Relay.Store().PutMessage(d.OwnerID, relay.Message{ID: "m1", Inbox: d.Inbox, Sealed: []byte("x"), ReceivedAt: time.Now(),
		ExpiresAt: time.Now().Add(time.Hour)}); err != nil {
		t.Fatal(err)
	}
	return f, d, rings
}

// 工单 #239 G-L01: a ring that waited for its minute when the doorbell was
// cleared (ClearWake, then set again) rings no more: the ringing a new
// message starts is the one that rings, once.
func TestGL01AQuietedRingRingsNoMore(t *testing.T) {
	f, d, rings := ringFixture(t, nil)
	key := bellKey(d.OwnerID, d.Inbox, d.Name)
	f.g.rings.mu.Lock()
	f.g.rings.state = map[string]*ringState{key: {last: f.clock.now().Add(-time.Minute + 300*time.Millisecond)}}
	f.g.rings.mu.Unlock()
	f.g.ringSoon(key, true) // waits 300 ms for its minute
	f.g.quiet(key)          // ClearWake
	f.g.ringSoon(key, true) // a new message
	eventually(t, "the new message's ring", func() bool { return rings.Load() == 1 })
	time.Sleep(time.Second)
	if n := rings.Load(); n != 1 {
		t.Fatalf("rang %d times within a minute", n)
	}
}

// 工单 #239 G-L02: a late answer from a doorbell's earlier webhook (the owner
// set another since, or cleared it) neither stops the new one's ringing nor
// leaves a ring of its own behind.
func TestGL02ALateAnswerOfAReplacedDoorbell(t *testing.T) {
	f, d, _ := ringFixture(t, nil)
	ctx := context.Background()
	key := bellKey(d.OwnerID, d.Inbox, d.Name)
	stale := *d
	// The owner sets another webhook; its check marked what waits as rung.
	f.clock.add(time.Second)
	d.URL, d.UpdatedAt = d.URL+"/new", f.clock.now()
	if err := f.g.doorbells.PutDoorbell(ctx, d); err != nil {
		t.Fatal(err)
	}
	f.g.tried(ctx, d)
	f.clock.add(time.Second)
	f.g.rang(ctx, &stale, "", http.StatusUnauthorized, nil)
	f.g.rings.mu.Lock()
	st := f.g.rings.state[key]
	f.g.rings.mu.Unlock()
	if st == nil {
		t.Fatal("the new webhook's ringing stopped")
	}
	if cur, _ := f.g.doorbells.GetDoorbell(ctx, d.OwnerID, d.Inbox, d.Name); cur == nil || cur.Broken != "" {
		t.Fatalf("the new webhook: %+v", cur)
	}
	if rs, _ := f.g.doorbells.ListRings(ctx, d.OwnerID, d.Inbox, d.Name); len(rs) != 0 {
		t.Fatalf("the earlier webhook's answer is listed: %+v", rs)
	}
	// Cleared: nothing is left behind.
	if err := f.g.ClearWake(ctx, d.OwnerID, d.Inbox, d.Name); err != nil {
		t.Fatal(err)
	}
	f.g.rang(ctx, d, "", http.StatusServiceUnavailable, nil)
	if rs, _ := f.g.doorbells.ListRings(ctx, d.OwnerID, d.Inbox, d.Name); len(rs) != 0 {
		t.Fatalf("a cleared doorbell's rings: %+v", rs)
	}
}

// 工单 #239 G-L03: an inbox made again for an ended connection (a tool call
// under way when it ended) goes at the sweep.
func TestGL03AnEndedConnectionsInboxGoes(t *testing.T) {
	f := newFixture(t, nil)
	ctx := context.Background()
	redirect := "http://127.0.0.1/callback"
	_, _, conn := f.connectApp(f.register(redirect), redirect)
	if _, _, err := f.g.inbox(ctx, conn); err != nil {
		t.Fatal(err)
	}
	inFlight := *conn
	if err := f.g.endConnection(ctx, conn.ID, StateRevoked, "disconnected by the app"); err != nil {
		t.Fatal(err)
	}
	if _, err := f.g.identity(&inFlight); err != nil {
		t.Fatal(err)
	}
	f.g.inboxRegistered(conn.ID)("poll")
	if in, _ := f.g.inboxes.GetInbox(ctx, conn.ID); in == nil {
		t.Fatal("the inbox was not made again: the test shows nothing")
	}
	if err := f.g.db.Sweep(ctx, f.clock.now()); err != nil {
		t.Fatal(err)
	}
	if in, _ := f.g.inboxes.GetInbox(ctx, conn.ID); in != nil {
		t.Fatal("an ended connection's inbox outlives the sweep")
	}
}

// 工单 #239 G-L05: two consents of one app for one account at once leave
// one connection, the newer, rather than each ending the other.
func TestGL05TwoConsentsAtOnceLeaveOne(t *testing.T) {
	h := &hookedBackend{}
	f := newFixture(t, withHooks(h))
	ctx := context.Background()
	c := &Client{ID: "app", Name: "App", RedirectURIs: []string{"http://127.0.0.1/callback"}}
	var mu sync.Mutex
	seen := map[string]bool{}
	second := make(chan struct{})
	h.mu.Lock()
	h.afterPutConnection = func(conn *Connection) {
		mu.Lock()
		if conn.State != StateActive || seen[conn.ID] {
			mu.Unlock()
			return
		}
		seen[conn.ID] = true
		n := len(seen)
		mu.Unlock()
		if n == 1 {
			<-second // goes on once the other is stored too
		} else {
			close(second)
		}
	}
	h.mu.Unlock()
	var wg sync.WaitGroup
	for range 2 {
		wg.Go(func() {
			c := *c // each consent reads the app of its own
			if _, err := f.g.createConnection(ctx, &Authorization{}, Account{ID: "a1"}, &c, "ua", testAccount, testPassword); err != nil {
				t.Error(err)
			}
		})
	}
	wg.Wait()
	live, _ := f.g.db.ListConnections(ctx, ConnectionFilter{AccountID: "a1", States: []string{StateActive}})
	if len(live) != 1 {
		t.Fatalf("live connections of the app: %d", len(live))
	}
}

// 工单 #239 G-L05: a grant signed for a connection that could not be stored
// is revoked: no agent stays in the owner's list that nothing acts as.
func TestGL05AGrantWithoutItsConnectionIsRevoked(t *testing.T) {
	h := &hookedBackend{}
	f := newFixture(t, withHooks(h))
	ctx := context.Background()
	h.mu.Lock()
	h.putConnection = func(*Connection) error { return errors.New("disk full") }
	h.mu.Unlock()
	c := &Client{ID: "app", Name: "App", RedirectURIs: []string{"http://127.0.0.1/callback"}}
	if _, err := f.g.createConnection(ctx, &Authorization{}, Account{ID: "a1"}, c, "ua", testAccount, testPassword); err == nil {
		t.Fatal("stored nothing, and succeeded")
	}
	owner := f.g.cfg.Relay.SingleOwner()
	if grants, err := f.g.cfg.Relay.Backend().Grants(owner); err != nil || len(grants) != 0 {
		t.Fatalf("grants left: %d %v", len(grants), err)
	}
}

// 工单 #239 G-L07: a message whose doorbell could not be looked up (the
// store failed or was slow) still rings, the lookup tried again.
func TestGL07AFailedLookupStillRings(t *testing.T) {
	h := &hookedBackend{}
	var failed atomic.Bool
	f, d, rings := ringFixture(t, withHooks(h))
	h.mu.Lock()
	h.getDoorbell = func() error {
		if failed.CompareAndSwap(false, true) {
			return context.DeadlineExceeded
		}
		return nil
	}
	h.mu.Unlock()
	f.g.onMessage(d.OwnerID, d.Inbox, nil)
	eventually(t, "the ring", func() bool { return rings.Load() == 1 })
}
