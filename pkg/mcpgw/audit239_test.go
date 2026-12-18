package mcpgw

import (
	"context"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"net/url"
	"regexp"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	"google.golang.org/protobuf/proto"
	"google.golang.org/protobuf/types/known/timestamppb"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	"github.com/samir2015dzh/aide/pkg/identity"
	"github.com/samir2015dzh/aide/pkg/relay"
)

// Regression tests for 工单 #239's MCP gateway items (G-01 to G-06).

// hookedBackend is the fixture's SQLBackend with hooks into some calls.
type hookedBackend struct {
	*SQLBackend
	mu             sync.Mutex
	afterRevoke    func()
	beforePutToken func()
	// putConnection, when set, is told of each connection to store and may
	// fail it, afterPutConnection of each stored; getDoorbell may fail a
	// doorbell's lookup.
	putConnection      func(*Connection) error
	afterPutConnection func(*Connection)
	getDoorbell        func() error
	listConnections    func(ConnectionFilter)
}

func (h *hookedBackend) ListConnections(ctx context.Context, f ConnectionFilter) ([]*Connection, error) {
	h.mu.Lock()
	hook := h.listConnections
	h.mu.Unlock()
	if hook != nil {
		hook(f)
	}
	return h.SQLBackend.ListConnections(ctx, f)
}

func (h *hookedBackend) PutConnection(ctx context.Context, c *Connection) error {
	h.mu.Lock()
	before, after := h.putConnection, h.afterPutConnection
	h.mu.Unlock()
	if before != nil {
		if err := before(c); err != nil {
			return err
		}
	}
	err := h.SQLBackend.PutConnection(ctx, c)
	if after != nil && err == nil {
		after(c)
	}
	return err
}

func (h *hookedBackend) GetDoorbell(ctx context.Context, ownerID, inbox, name string) (*Doorbell, error) {
	h.mu.Lock()
	f := h.getDoorbell
	h.mu.Unlock()
	if f != nil {
		if err := f(); err != nil {
			return nil, err
		}
	}
	return h.SQLBackend.GetDoorbell(ctx, ownerID, inbox, name)
}

func (h *hookedBackend) hooks() (afterRevoke, beforePutToken func()) {
	h.mu.Lock()
	defer h.mu.Unlock()
	return h.afterRevoke, h.beforePutToken
}

func (h *hookedBackend) set(afterRevoke, beforePutToken func()) {
	h.mu.Lock()
	h.afterRevoke, h.beforePutToken = afterRevoke, beforePutToken
	h.mu.Unlock()
}

func (h *hookedBackend) RevokeTokens(ctx context.Context, connectionID, familyID string, now time.Time) error {
	err := h.SQLBackend.RevokeTokens(ctx, connectionID, familyID, now)
	if f, _ := h.hooks(); f != nil {
		f()
	}
	return err
}

func (h *hookedBackend) PutToken(ctx context.Context, t *Token) error {
	if _, f := h.hooks(); f != nil {
		f()
	}
	return h.SQLBackend.PutToken(ctx, t)
}

// withHooks has the fixture's gateway store through h.
func withHooks(h *hookedBackend) func(*Config) {
	return func(c *Config) {
		sb := c.Backend.(*SQLBackend)
		if err := sb.ensureInboxes(context.Background()); err != nil {
			panic(err)
		}
		h.SQLBackend = sb
		c.Backend = h
	}
}

// connectApp connects a client and returns its tokens and its connection.
func (f *fixture) connectApp(client, redirect string) (access, refresh string, conn *Connection) {
	f.t.Helper()
	code := f.browser().consentCode(client, redirect)
	status, tok := f.token(url.Values{"grant_type": {"authorization_code"}, "code": {code}, "redirect_uri": {redirect}, "client_id": {client}, "code_verifier": {verifier}})
	if status != 200 {
		f.t.Fatalf("token exchange: %d %v", status, tok)
	}
	access, refresh = tok["access_token"].(string), tok["refresh_token"].(string)
	ctx := context.Background()
	t, err := f.g.db.GetToken(ctx, hashSecret("token", access))
	if err != nil || t == nil {
		f.t.Fatalf("the access token: %v %v", t, err)
	}
	if conn, err = f.g.db.GetConnection(ctx, t.ConnectionID); err != nil || conn == nil {
		f.t.Fatalf("the connection: %v %v", conn, err)
	}
	return access, refresh, conn
}

func eventually(t *testing.T, what string, cond func() bool) {
	t.Helper()
	deadline := time.Now().Add(10 * time.Second)
	for !cond() {
		if time.Now().After(deadline) {
			t.Fatalf("timed out waiting for %s", what)
		}
		time.Sleep(10 * time.Millisecond)
	}
}

func (f *fixture) live(id string) bool {
	c, err := f.g.db.GetConnection(context.Background(), id)
	return err == nil && c != nil && c.Live()
}

// 工单 #239 G-01: the owner revoking an MCP agent in the app (the relay
// revokes its grant and tells the gateway, Forget) ends its connection at
// once, as docs/mcp-gateway.md §11 says: its tokens stop working with no
// call of the app's to learn it.
func TestG01RevokedAgentEndsItsConnection(t *testing.T) {
	f := newFixture(t, nil)
	redirect := "http://127.0.0.1/callback"
	access, _, conn := f.connectApp(f.register(redirect), redirect)
	if err := f.g.cfg.Relay.ApplyRevocations(conn.OwnerID, &identityv1.RevocationList{RevokedGrantIds: []string{conn.GrantID}}); err != nil {
		t.Fatal(err)
	}
	eventually(t, "the revoked agent's connection to end", func() bool { return !f.live(conn.ID) })
	c, _ := f.g.db.GetConnection(context.Background(), conn.ID)
	if c.State != StateRevoked || c.SealedKey != nil {
		t.Fatalf("the ended connection: %s, key kept %v", c.State, c.SealedKey != nil)
	}
	if f.mcpStatus(access) != 401 {
		t.Fatal("a revoked agent's tokens must stop working")
	}
}

// 工单 #239 G-01: an app connecting again, with as many connections as
// allowed, takes its own earlier connection's place instead of being
// refused for it.
func TestG01AppReconnectsAtTheLimit(t *testing.T) {
	f := newFixture(t, nil)
	ctx := context.Background()
	redirect := "http://127.0.0.1/callback"
	app := f.register(redirect)
	_, _, first := f.connectApp(app, redirect)
	now := f.clock.now()
	for i := range maxConnections - 1 {
		if err := f.g.db.PutConnection(ctx, &Connection{ID: fmt.Sprintf("mc_other%d", i), AccountID: "a1", OwnerID: first.OwnerID,
			ClientID: fmt.Sprintf("other-app-%d", i), State: StateActive, CreatedAt: now}); err != nil {
			t.Fatal(err)
		}
	}
	f.clock.add(time.Minute)
	f.browser().consentCode(app, redirect)
	if f.live(first.ID) {
		t.Fatal("the app's earlier connection is not replaced")
	}
	if live, _ := f.g.db.ListConnections(ctx, ConnectionFilter{AccountID: "a1", States: []string{StateActive}}); len(live) != maxConnections {
		t.Fatalf("live connections: %d", len(live))
	}
}

// 工单 #239 G-01: the sweep ends the connections no app can use any more:
// no refresh token that works (revoked, or unused for refreshIdle), or a
// grant that expired. A connection whose code may still be exchanged is
// left alone.
func TestG01SweepEndsLapsedConnections(t *testing.T) {
	f := newFixture(t, nil)
	ctx := context.Background()
	redirect := "http://127.0.0.1/callback"
	client := f.register(redirect)

	// Its tokens revoked (RFC 7009 on the access token revokes its family).
	access, _, revoked := f.connectApp(client, redirect)
	res, err := http.PostForm(f.srv.URL+"/oauth/revoke", url.Values{"token": {access}, "client_id": {client}})
	if err != nil {
		t.Fatal(err)
	}
	res.Body.Close()
	// Just made, its code not exchanged yet.
	waiting := &Connection{ID: "mc_waiting", AccountID: "a1", OwnerID: revoked.OwnerID, ClientID: "other", State: StateActive, CreatedAt: f.clock.now()}
	if err := f.g.db.PutConnection(ctx, waiting); err != nil {
		t.Fatal(err)
	}
	f.g.endLapsed(ctx)
	if !f.live(revoked.ID) || !f.live(waiting.ID) {
		t.Fatal("a connection made within a code's life is ended")
	}
	f.clock.add(codeTTL + time.Minute)
	f.g.endLapsed(ctx)
	if f.live(revoked.ID) || f.live(waiting.ID) {
		t.Fatal("connections without a working refresh token are kept")
	}

	// Unused for refreshIdle.
	f.clock.add(time.Minute)
	_, _, idle := f.connectApp(client, redirect)
	f.clock.add(time.Hour)
	f.g.endLapsed(ctx)
	if !f.live(idle.ID) {
		t.Fatal("a connection in use is ended")
	}
	f.clock.add(refreshIdle)
	f.g.endLapsed(ctx)
	if f.live(idle.ID) {
		t.Fatal("a connection unused for refreshIdle is kept")
	}

	// Its grant expired, though its refresh token works.
	f.clock.add(time.Minute)
	_, _, expiring := f.connectApp(client, redirect)
	key, _ := identity.GenerateKey()
	sg, err := identity.Sign(&identityv1.Grant{GrantId: "g_expiring", ClientId: "c_expiring", ExpiresAt: timestamppb.New(f.clock.now().Add(time.Hour))}, key)
	if err != nil {
		t.Fatal(err)
	}
	expiring.Grant, _ = proto.Marshal(sg)
	if err := f.g.db.PutConnection(ctx, expiring); err != nil {
		t.Fatal(err)
	}
	f.g.endLapsed(ctx)
	if !f.live(expiring.ID) {
		t.Fatal("a connection with a live grant is ended")
	}
	f.clock.add(2 * time.Hour)
	f.g.endLapsed(ctx)
	if c, _ := f.g.db.GetConnection(ctx, expiring.ID); c == nil || c.State != StateExpired {
		t.Fatalf("a connection whose grant expired: %+v", c)
	}
}

// 工单 #239 G-02: a ring a doorbell owes (here the one 15 minutes after a
// ring the webhook failed) still rings after the relay restarted.
func TestG02OwedRingsSurviveARestart(t *testing.T) {
	var rings atomic.Int32
	hook := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) { rings.Add(1) }))
	defer hook.Close()
	f := newFixture(t, func(c *Config) { c.WebhookClient = hook.Client() })
	ctx := context.Background()
	owner, inbox := f.g.cfg.Relay.SingleOwner(), "c_bot"
	now := f.clock.now()
	d := &Doorbell{OwnerID: owner, Inbox: inbox, URL: hook.URL, UpdatedAt: now, LastRingAt: now.Add(-5 * time.Minute), LastStatus: 503,
		Failing: "the webhook failed (503)", FailStep: "http", Failures: 1}
	var err error
	if d.SealedSecret, err = f.g.cfg.Vault.Seal([]byte("secret"), doorbellAAD(d, "secret")); err != nil {
		t.Fatal(err)
	}
	if err := f.g.doorbells.PutDoorbell(ctx, d); err != nil {
		t.Fatal(err)
	}
	if err := f.g.cfg.Relay.Store().PutMessage(owner, relay.Message{ID: "m1", Inbox: inbox, Sealed: []byte("x"), ReceivedAt: time.Now(),
		ExpiresAt: time.Now().Add(time.Hour)}); err != nil {
		t.Fatal(err)
	}

	// The relay restarts: a gateway on the same stores, its ringer new.
	g2, err := New(f.g.cfg)
	if err != nil {
		t.Fatal(err)
	}
	defer g2.Close()
	key := bellKey(owner, inbox, "")
	eventually(t, "the owed ring recalled", func() bool {
		g2.rings.mu.Lock()
		defer g2.rings.mu.Unlock()
		return g2.rings.state[key] != nil
	})
	f.clock.add(10 * time.Minute)
	g2.ringAgainDue()
	eventually(t, "the owed ring", func() bool { return rings.Load() == 1 })
}

// 工单 #239 G-03: a connection's end runs to its end though the request
// that ended it goes away midway (here, once its tokens are revoked).
func TestG03EndOutlivesItsRequest(t *testing.T) {
	h := &hookedBackend{}
	f := newFixture(t, withHooks(h))
	bg := context.Background()
	redirect := "http://127.0.0.1/callback"
	access, _, conn := f.connectApp(f.register(redirect), redirect)
	if _, _, err := f.g.inbox(bg, conn); err != nil {
		t.Fatal(err)
	}
	d := &Doorbell{OwnerID: conn.OwnerID, Inbox: aideClientID(conn), URL: "https://bot.example/hook", SealedSecret: []byte("s"), UpdatedAt: f.clock.now()}
	if err := f.g.doorbells.PutDoorbell(bg, d); err != nil {
		t.Fatal(err)
	}
	ctx, cancel := context.WithCancel(bg)
	h.set(cancel, nil)
	f.g.endConnection(ctx, conn.ID, StateRevoked, "disconnected by the app")
	h.set(nil, nil)
	c, _ := f.g.db.GetConnection(bg, conn.ID)
	if c == nil || c.Live() || c.SealedKey != nil {
		t.Fatalf("a connection whose request went away is left live, or keeps its key: %v", c != nil && c.Live())
	}
	if in, _ := f.g.inboxes.GetInbox(bg, conn.ID); in != nil {
		t.Fatal("its inbox is kept")
	}
	if bells, _ := f.g.doorbells.ListDoorbells(bg, conn.OwnerID, d.Inbox); len(bells) != 0 {
		t.Fatalf("its doorbells are kept: %+v", bells)
	}
	if f.mcpStatus(access) != 401 {
		t.Fatal("its tokens must stop working")
	}
}

// 工单 #239 G-04: a code replayed while its first exchange has yet to store
// the tokens it gives still revokes them.
func TestG04ReplayDuringTheExchangeRevokes(t *testing.T) {
	h := &hookedBackend{}
	f := newFixture(t, withHooks(h))
	redirect := "http://127.0.0.1/callback"
	client := f.register(redirect)
	code := f.browser().consentCode(client, redirect)
	form := url.Values{"grant_type": {"authorization_code"}, "code": {code}, "redirect_uri": {redirect}, "client_id": {client}, "code_verifier": {verifier}}
	post := func() (int, string) {
		res, err := http.PostForm(f.srv.URL+"/oauth/token", form)
		if err != nil {
			return 0, err.Error()
		}
		defer res.Body.Close()
		b, _ := io.ReadAll(res.Body)
		return res.StatusCode, string(b)
	}
	storing, release, revoked := make(chan struct{}), make(chan struct{}), make(chan struct{})
	var storeOnce, revokeOnce sync.Once
	h.set(func() { revokeOnce.Do(func() { close(revoked) }) }, func() {
		storeOnce.Do(func() {
			close(storing)
			<-release
		})
	})
	type answer struct {
		status int
		body   string
	}
	first, replay := make(chan answer, 1), make(chan answer, 1)
	go func() { s, b := post(); first <- answer{s, b} }()
	<-storing
	go func() { s, b := post(); replay <- answer{s, b} }()
	// Without the fix the replay revokes (nothing) at once; with it, it
	// waits for the exchange, and the wait ends here.
	select {
	case <-revoked:
	case <-time.After(time.Second):
	}
	close(release)
	a, r := <-first, <-replay
	if a.status != 200 || r.status != 400 {
		t.Fatalf("the exchange: %d %s; the replay: %d %s", a.status, a.body, r.status, r.body)
	}
	m := regexpAccess.FindStringSubmatch(a.body)
	if m == nil {
		t.Fatalf("no access token: %s", a.body)
	}
	if f.mcpStatus(m[1]) != 401 {
		t.Fatal("the tokens of a replayed code must stop working")
	}
}

var regexpAccess = regexp.MustCompile(`"access_token":"([^"]+)"`)

// 工单 #239 G-05: the sweep never lets go of a connection's lock that a
// caller took from connLock and is about to lock: two callers would hold
// two locks of one connection.
func TestG05SweepKeepsALockAboutToBeTaken(t *testing.T) {
	f := newFixture(t, nil)
	l := f.g.connLock("mc_x")
	f.g.sweepLimits()
	l.Lock()
	in, out := make(chan struct{}), make(chan struct{})
	go func() {
		defer close(out)
		l2 := f.g.connLock("mc_x")
		l2.Lock()
		close(in)
		l2.Unlock()
	}()
	select {
	case <-in:
		l.Unlock()
		t.Fatal("two callers hold one connection's lock")
	case <-time.After(200 * time.Millisecond):
	}
	l.Unlock()
	<-in
	// The second caller has let go only once its Unlock has returned: it
	// gives its hold back after the mutex, so the lock it took is still held
	// (refs 1) between the two (工单 #299).
	<-out
	f.g.sweepLimits()
	f.g.mu.Lock()
	n := len(f.g.connLocks)
	f.g.mu.Unlock()
	if n != 0 {
		t.Fatalf("locks nobody holds are kept: %d", n)
	}
}

// 工单 #239 G-06: metadata documents not seen before are fetched and kept at
// most as often as clients register, and those never used for a
// connection are swept.
func TestG06UnknownClientDocumentsAreLimited(t *testing.T) {
	var fetched atomic.Int32
	var srvURL string
	srv := httptest.NewTLSServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		fetched.Add(1)
		w.Header().Set("Content-Type", "application/json")
		fmt.Fprintf(w, `{"client_id":%q,"client_name":"Any","redirect_uris":["https://app.example/callback"]}`, srvURL+r.URL.Path)
	}))
	defer srv.Close()
	srvURL = srv.URL
	f := newFixture(t, func(c *Config) { c.CIMDClient = srv.Client() })
	noFollow := &http.Client{CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }}
	authorize := func(i int) int {
		res, err := noFollow.Get(f.authorizeURL(fmt.Sprintf("%s/c/%d.json", srv.URL, i), "https://app.example/callback", nil))
		if err != nil {
			t.Fatal(err)
		}
		res.Body.Close()
		return res.StatusCode
	}
	for i := range 12 {
		status := authorize(i)
		if want := http.StatusFound; i >= 10 {
			want = http.StatusTooManyRequests
			if status != want {
				t.Fatalf("an unknown client's document past the limit: %d, %d fetched", status, fetched.Load())
			}
		} else if status != want {
			t.Fatalf("authorize %d: %d", i, status)
		}
	}
	if authorize(0) != http.StatusFound {
		t.Fatal("a known client is refused")
	}
	db := f.g.db.(*SQLBackend).DB
	count := func() (n int) {
		db.QueryRow(`SELECT COUNT(*) FROM mcp_clients WHERE source='cimd'`).Scan(&n)
		return n
	}
	if n := count(); n != 10 {
		t.Fatalf("documents kept: %d", n)
	}
	if err := f.g.db.Sweep(context.Background(), f.clock.now().Add(8*24*time.Hour)); err != nil {
		t.Fatal(err)
	}
	if n := count(); n != 0 {
		t.Fatalf("documents never used, kept after the sweep: %d", n)
	}

	// Where the address has a key, nothing is fetched for a stranger
	// without it (nor counted against the owner's own apps).
	keyed := newFixture(t, func(c *Config) {
		c.CIMDClient, c.ResourceURL, c.KeyedResource = srv.Client(), c.ResourceURL+"/k3y", true
	})
	before := fetched.Load()
	for i := range 12 {
		res, err := noFollow.Get(keyed.authorizeURL(fmt.Sprintf("%s/k/%d.json", srv.URL, i), "https://app.example/callback", nil))
		if err != nil {
			t.Fatal(err)
		}
		res.Body.Close()
		if res.StatusCode != http.StatusBadRequest {
			t.Fatalf("a stranger's unknown client: %d", res.StatusCode)
		}
	}
	res, err := noFollow.Get(keyed.authorizeURL(srv.URL+"/k/owner.json", "https://app.example/callback", url.Values{"resource": {keyed.srv.URL + "/mcp/k3y"}}))
	if err != nil {
		t.Fatal(err)
	}
	res.Body.Close()
	if res.StatusCode != http.StatusFound || fetched.Load() != before+1 {
		t.Fatalf("the owner's app: %d, %d fetched", res.StatusCode, fetched.Load()-before)
	}
}
