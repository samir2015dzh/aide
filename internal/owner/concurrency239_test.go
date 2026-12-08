package owner

import (
	"bufio"
	"context"
	"crypto/x509"
	"log/slog"
	"net/http"
	"net/http/httptest"
	"path/filepath"
	"runtime"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"github.com/coder/websocket"
	"github.com/hashicorp/yamux"
	"google.golang.org/protobuf/types/known/timestamppb"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
	relayv1 "github.com/samir2015dzh/aide/gen/go/aide/relay/v1"
	"github.com/samir2015dzh/aide/internal/machine"
	"github.com/samir2015dzh/aide/internal/provider"
	"github.com/samir2015dzh/aide/pkg/identity"
	"github.com/samir2015dzh/aide/pkg/relay"
	"github.com/samir2015dzh/aide/pkg/transport"
)

// Regression tests of 工单 #239 (the 2026-12-03 concurrency audit), the
// owner's part: O-01–O-08 and the leads O-L01–O-L07.

// testIdent is an owner's identity, as this device holds it once set up.
type testIdent struct {
	ownerID string
	rootKey *identity.SoftwareKey
	rootPub []byte
	device  *identity.SoftwareKey
	chain   *identityv1.RootChain
	cert    *identityv1.Signed
	trust   *identity.Trust
}

func newTestIdent(t *testing.T) testIdent {
	t.Helper()
	root, err := identity.GenerateKey()
	if err != nil {
		t.Fatal(err)
	}
	device, err := identity.GenerateKey()
	if err != nil {
		t.Fatal(err)
	}
	rootPub := identity.MarshalPublicKey(root.Public())
	ownerID := identity.OwnerID(rootPub)
	rc, err := identity.Sign(&identityv1.RootCert{OwnerId: ownerID, Version: 1, IssuedAt: timestamppb.Now(),
		RootKeys: []*identityv1.RootKey{{PublicKey: rootPub}}}, root)
	if err != nil {
		t.Fatal(err)
	}
	chain := &identityv1.RootChain{Certs: []*identityv1.Signed{rc}}
	dc, err := identity.Sign(&identityv1.OwnerDeviceCert{OwnerId: ownerID, DevicePublicKey: identity.MarshalPublicKey(device.Public()), IssuedAt: timestamppb.Now()}, root)
	if err != nil {
		t.Fatal(err)
	}
	tr := identity.NewTrust(ownerID)
	if _, err := tr.AcceptRootChain(chain); err != nil {
		t.Fatal(err)
	}
	return testIdent{ownerID: ownerID, rootKey: root, rootPub: rootPub, device: device, chain: chain, cert: dc, trust: tr}
}

// identOwner is a device whose current profile is set up (in memory) for an
// owner whose relay is at relayURL.
func identOwner(t *testing.T, relayURL string) (*Device, *Owner, testIdent) {
	t.Helper()
	dev, err := Open(Config{DataDir: t.TempDir(), Logger: slog.New(slog.DiscardHandler)})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(dev.Close)
	id := newTestIdent(t)
	o := dev.owner()
	pub, _ := identity.ParsePublicKey(id.rootPub)
	o.mu.Lock()
	o.ownerID, o.relayURL, o.rootPub, o.trust, o.device, o.deviceCert = id.ownerID, relayURL, pub, id.trust, id.device, id.cert
	o.mu.Unlock()
	return dev, o, id
}

// fakeRelay answers the relay's WebSocket as its mode says.
type fakeRelay struct {
	*httptest.Server
	mode    atomic.Int32  // one of the relay* modes
	dials   atomic.Int32  // connections asked for
	arrived chan struct{} // a connection was asked for
	gate    chan struct{} // relayAccept waits for it before answering, when set
}

const (
	relayAccept      = iota // admits the device and keeps the connection
	relayUnavailable        // 503, as a relay down behind its proxy
	relayHang               // never answers
	relayCut                // admits the device, then drops the connection at once
)

func newFakeRelay(t *testing.T, mode int32, gate chan struct{}) *fakeRelay {
	f := &fakeRelay{arrived: make(chan struct{}, 1024), gate: gate}
	f.mode.Store(mode)
	done := t.Context()
	f.Server = httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		f.dials.Add(1)
		select {
		case f.arrived <- struct{}{}:
		default:
		}
		mode := f.mode.Load()
		switch mode {
		case relayUnavailable:
			w.WriteHeader(http.StatusServiceUnavailable)
			return
		case relayHang:
			select {
			case <-r.Context().Done():
			case <-done.Done():
			}
			return
		}
		if f.gate != nil && mode == relayAccept {
			select {
			case <-f.gate:
			case <-done.Done():
				return
			}
		}
		ws, err := websocket.Accept(w, r, &websocket.AcceptOptions{Subprotocols: []string{"aide.v1"}})
		if err != nil {
			return
		}
		conn := transport.NetConnFromWS(ws)
		defer conn.Close()
		transport.WriteFrame(conn, &relayv1.Challenge{Nonce: make([]byte, 32), RelayId: "r"})
		br := bufio.NewReader(conn)
		var hello relayv1.Hello
		if err := transport.ReadFrame(br, &hello); err != nil {
			return
		}
		transport.WriteFrame(conn, &relayv1.HelloResult{Ok: true})
		if mode == relayCut {
			return
		}
		sess, err := yamux.Server(bufNetConn{conn, br}, transport.YamuxConfig())
		if err != nil {
			return
		}
		select {
		case <-sess.CloseChan():
		case <-done.Done():
			sess.Close()
		}
	}))
	t.Cleanup(f.Close)
	return f
}

// goroutinesIn counts the goroutines with fn (as "pkg.(*T).m(") in their stack.
func goroutinesIn(fn string) int {
	buf := make([]byte, 1<<22)
	buf = buf[:runtime.Stack(buf, true)]
	n := 0
	for _, g := range strings.Split(string(buf), "\n\n") {
		if strings.Contains(g, fn) {
			n++
		}
	}
	return n
}

// eventually waits up to d for cond, and says whether it came.
func eventually(d time.Duration, cond func() bool) bool {
	deadline := time.Now().Add(d)
	for {
		if cond() {
			return true
		}
		if time.Now().After(deadline) {
			return false
		}
		time.Sleep(10 * time.Millisecond)
	}
}

// testSources are sources for r, as startLocked makes them, without their run.
func testSources(r *replica) *sources {
	ctx, cancel := context.WithCancel(context.Background())
	s := &sources{ctx: ctx, cancel: cancel, who: r.o.who(), settled: make(chan struct{}), listed: make(chan struct{}),
		feeds: map[string]*feed{}, rewatch: make(chan chan struct{})}
	r.mu.Lock()
	r.src = s
	r.mu.Unlock()
	return s
}

// #239 O-03: a profile switched away from (its Run stopped) does not
// connect to its relay again, as its replica's sources, still running, ask
// for it; nor does a dial under way when it stopped stay connected.
func TestO03StoppedProfileStaysOffline(t *testing.T) {
	rl := newFakeRelay(t, relayAccept, nil)
	dev, o, _ := identOwner(t, rl.URL)
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	ran := make(chan struct{})
	go func() {
		defer close(ran)
		dev.Run(ctx)
	}()
	if !eventually(5*time.Second, o.relayUp) {
		t.Fatal("the profile that runs did not connect")
	}
	dev.stop() // as switchTo stops the profile it leaves
	if o.relayUp() {
		t.Fatal("connected once stopped")
	}
	if c, err := o.relay(ctx); err == nil || o.relayUp() {
		t.Fatalf("a stopped profile connected again: %v, %v", c, err)
	}
	cancel()
	<-ran
}

// #239 O-L03: a dial under way when the profile signs out, done after it,
// is not kept: a signed-out profile stays offline.
func TestOL03DialDoneAfterSignOutIsDropped(t *testing.T) {
	gate := make(chan struct{})
	rl := newFakeRelay(t, relayAccept, gate)
	_, o, _ := identOwner(t, rl.URL)
	type dialed struct {
		err error
	}
	res := make(chan dialed, 1)
	go func() {
		_, err := o.relay(context.Background())
		res <- dialed{err}
	}()
	<-rl.arrived
	// As SignOut does, after it told the relay to stop the notifications.
	o.st.set(kSignedOut, []byte("1"))
	o.mu.Lock()
	o.signedOut = true
	o.mu.Unlock()
	close(gate)
	got := <-res
	if got.err == nil || o.relayUp() {
		t.Fatalf("signed out, and connected by the dial under way (err %v)", got.err)
	}
}

// #239 O-L01: a relay connection found dead is closed as it is let go of,
// so whoever still holds it cannot dial a connection nobody closes.
func TestOL01DeadClientIsClosed(t *testing.T) {
	rl := newFakeRelay(t, relayAccept, nil)
	_, o, _ := identOwner(t, rl.URL)
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	defer cancel()
	old, err := o.relay(ctx)
	if err != nil {
		t.Fatal(err)
	}
	old.Drop() // the relay went
	<-old.Done()
	c, err := o.relay(ctx)
	if err != nil || c == old {
		t.Fatalf("not connected again: %v", err)
	}
	dials := rl.dials.Load()
	if _, err := old.Control(); err == nil {
		t.Fatalf("the connection let go of dialed the relay again (%d dials, then %d)", dials, rl.dials.Load())
	}
}

// #239 O-05: two stops and starts of the device's profile at once (a
// switch while a sign-out restarts it, say) leave one Run, which the
// device's stop stops.
func TestO05OverlappingRestartsLeaveOneRun(t *testing.T) {
	dev, err := Open(Config{DataDir: t.TempDir(), Logger: slog.New(slog.DiscardHandler)})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(dev.Close)
	o := dev.owner()
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	ran := make(chan struct{})
	go func() {
		defer close(ran)
		dev.Run(ctx)
	}()
	const fn = "owner.(*Owner).Run("
	if !eventually(5*time.Second, func() bool { return goroutinesIn(fn) == 1 }) {
		t.Fatalf("%d Runs, want 1", goroutinesIn(fn))
	}
	// Its machine takes its time to stop, as stopLocalMachine waits for it.
	slow := make(chan struct{})
	o.mu.Lock()
	o.localCancel, o.localDone = func() {}, slow
	o.mu.Unlock()
	first := make(chan struct{})
	go func() {
		defer close(first)
		dev.restart()
	}()
	if !eventually(5*time.Second, func() bool {
		o.mu.Lock()
		defer o.mu.Unlock()
		return o.localCancel == nil // its Run stopping, waiting for the machine
	}) {
		t.Fatal("the first restart did not stop the profile")
	}
	second := make(chan struct{})
	go func() {
		defer close(second)
		dev.restart()
	}()
	select {
	case <-second:
	case <-time.After(200 * time.Millisecond):
	}
	close(slow)
	<-first
	<-second
	if !eventually(5*time.Second, func() bool { return goroutinesIn(fn) == 1 }) {
		t.Fatalf("%d Runs after two restarts at once, want 1", goroutinesIn(fn))
	}
	cancel()
	<-ran
	if !eventually(5*time.Second, func() bool { return goroutinesIn(fn) == 0 }) {
		t.Fatalf("%d Runs left once the device stopped", goroutinesIn(fn))
	}
}

// loggedInOwner is a device logged in to a relay of its own (in process),
// with the account and password the relay was set up with.
func loggedInOwner(t *testing.T) (*Device, *Owner) {
	t.Helper()
	url, _ := ownerRelay(t, nil)
	dev, o := emptyOwner(t)
	ctx, cancel := context.WithTimeout(context.Background(), 15*time.Second)
	defer cancel()
	if _, err := o.LogIn(ctx, &localv1.LogInRequest{RelayUrl: url, Account: "owner", Password: "correct horse battery", Label: "pc"}); err != nil {
		t.Fatal(err)
	}
	return dev, o
}

// ownerRelay is a relay (in process) set up for an owner whose root key it
// holds (returned), with the account "owner" and its password; wrap, when
// set, stands between it and the network.
func ownerRelay(t *testing.T, wrap func(http.Handler) http.Handler) (string, *identity.SoftwareKey) {
	t.Helper()
	root, _ := identity.GenerateKey()
	rootPub := identity.MarshalPublicKey(root.Public())
	ownerID := identity.OwnerID(rootPub)
	rootCert, _ := identity.Sign(&identityv1.RootCert{OwnerId: ownerID, Version: 1, IssuedAt: timestamppb.Now(),
		RootKeys: []*identityv1.RootKey{{PublicKey: rootPub, Label: "server", Platform: "linux"}}}, root)
	chain := &identityv1.RootChain{Certs: []*identityv1.Signed{rootCert}}
	dir := t.TempDir()
	st, err := relay.OpenStore(filepath.Join(dir, "relay.db"))
	if err != nil {
		t.Fatal(err)
	}
	der, _ := x509.MarshalPKCS8PrivateKey(root.Key)
	if err := st.SaveSetup(ownerID, chain, der, relay.NewAccount("owner", "correct horse battery")); err != nil {
		t.Fatal(err)
	}
	st.Close()
	rs, err := relay.New(relay.Config{DataDir: dir, Logger: slog.New(slog.DiscardHandler)})
	if err != nil {
		t.Fatal(err)
	}
	h := rs.Handler()
	if wrap != nil {
		h = wrap(h)
	}
	srv := httptest.NewServer(h)
	t.Cleanup(func() {
		srv.CloseClientConnections()
		srv.Close()
		rs.Close()
	})
	return srv.URL, root
}

// emptyOwner is a device not set up, whose own machine, once it has one,
// runs no coding agents.
func emptyOwner(t *testing.T) (*Device, *Owner) {
	t.Helper()
	dev, err := Open(Config{DataDir: t.TempDir(), Logger: slog.New(slog.DiscardHandler),
		MachineConfig: machine.Config{Providers: map[string]provider.Provider{}}})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(dev.Close)
	return dev, dev.owner()
}

// #239 O-L04: a connection the relay admits and that drops at once (a
// middlebox that cuts it after the upgrade) is dialed again after a wait,
// as a failed dial is, not at once in a loop.
func TestOL04DroppedAtOnceWaitsBeforeDialing(t *testing.T) {
	rl := newFakeRelay(t, relayCut, nil)
	_, o, _ := identOwner(t, rl.URL)
	ctx, cancel := context.WithTimeout(context.Background(), 2500*time.Millisecond)
	defer cancel()
	o.stayConnected(ctx)
	if n := rl.dials.Load(); n > 4 {
		t.Fatalf("%d dials in 2.5 s to a relay that drops each connection at once, want a few", n)
	}
}

// 工单 #253: the post-connect helpers (fetchMCPOn, refreshCardsOn) spawned by
// relay() must use the connection that just opened and must never trigger a
// fresh dial if that connection has already dropped (bypassing stayConnected's
// backoff and causing dial amplification on relayCut).
func TestStartupHelpersOnDroppedConnDoNotRedial(t *testing.T) {
	rl := newFakeRelay(t, relayCut, nil)
	_, o, _ := identOwner(t, rl.URL)
	c, err := o.relay(context.Background())
	if err != nil {
		t.Fatal(err)
	}
	select {
	case <-c.Done():
	case <-time.After(5 * time.Second):
		t.Fatal("relayCut connection did not drop")
	}
	before := rl.dials.Load()
	o.fetchMCPOn(c)
	o.refreshCardsOn(c)
	if got := rl.dials.Load(); got != before {
		t.Fatalf("post-connect helpers dialed %d extra times on a dropped connection", got-before)
	}
}

// #239 O-L05: a list the relay answered as this device left its owner
// (Leave cleared the trust) is not checked against a nil trust.
func TestOL05ListAfterLeaveDoesNotPanic(t *testing.T) {
	_, o, id := identOwner(t, "http://127.0.0.1:1")
	mk, _ := identity.GenerateKey()
	mc, err := identity.Sign(&identityv1.MachineCert{OwnerId: id.ownerID, MachineId: identity.MachineID(identity.MarshalPublicKey(mk.Public())),
		MachinePublicKey: identity.MarshalPublicKey(mk.Public()), IssuedAt: timestamppb.Now()}, id.rootKey)
	if err != nil {
		t.Fatal(err)
	}
	res := &relayv1.ListMachinesResponse{Machines: []*relayv1.MachineEntry{{MachineCert: mc, Online: true}}}
	if got := o.machinesFrom(res); len(got) != 1 {
		t.Fatalf("listed %v", got)
	}
	o.mu.Lock() // as Leave does
	o.ownerID, o.relayURL, o.rootPub, o.trust, o.device, o.deviceCert, o.removed = "", "", nil, nil, nil, nil, false
	o.mu.Unlock()
	defer func() {
		if p := recover(); p != nil {
			t.Fatalf("a list answered after Leave: %v", p)
		}
	}()
	o.machinesFrom(res)
}

// #239 O-08: the identity is kept in one commit: a write that fails (a
// crash) part way leaves no half of it, which load would refuse or take
// for an owner without its device cert.
func TestO08SaveIdentityAllOrNothing(t *testing.T) {
	dir := t.TempDir()
	dev, err := Open(Config{DataDir: dir, Logger: slog.New(slog.DiscardHandler)})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(dev.Close)
	o := dev.owner()
	id := newTestIdent(t)
	if _, err := o.st.db.Exec(`CREATE TRIGGER refuse_cert BEFORE INSERT ON kv WHEN NEW.key='` + kDeviceCert + `' BEGIN SELECT RAISE(ABORT, 'disk full'); END`); err != nil {
		t.Fatal(err)
	}
	err = o.saveIdentity(id.ownerID, "http://127.0.0.1:1", id.rootPub, id.chain, id.device, id.cert, "owner")
	if err == nil {
		t.Fatal("the device cert was not kept, and saveIdentity said nothing")
	}
	for _, k := range []string{kOwnerID, kRelayURL, kRootPub, kRootChain, kAccount} {
		if v, _ := o.st.get(k); len(v) != 0 {
			t.Errorf("%s kept without the rest of the identity", k)
		}
	}
	if o.Initialized() {
		t.Error("set up, though the identity was not kept")
	}
	if _, err := o.st.db.Exec(`DROP TRIGGER refuse_cert`); err != nil {
		t.Fatal(err)
	}
	if err := o.saveIdentity(id.ownerID, "http://127.0.0.1:1", id.rootPub, id.chain, id.device, id.cert, "owner"); err != nil {
		t.Fatal(err)
	}
	if err := o.load(); err != nil {
		t.Fatalf("the identity kept does not load: %v", err)
	}
}
