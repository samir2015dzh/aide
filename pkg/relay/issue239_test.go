package relay

import (
	"context"
	"errors"
	"log/slog"
	"net/http/httptest"
	"path/filepath"
	"runtime"
	"slices"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"connectrpc.com/connect"
	"github.com/coder/websocket"
	"google.golang.org/protobuf/proto"
	"google.golang.org/protobuf/types/known/timestamppb"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	relayv1 "github.com/samir2015dzh/aide/gen/go/aide/relay/v1"
	"github.com/samir2015dzh/aide/gen/go/aide/relay/v1/relayv1connect"
	"github.com/samir2015dzh/aide/pkg/identity"
	"github.com/samir2015dzh/aide/pkg/transport"
)

// Regression tests for the concurrency audit of 2026-12-03 (工单 #239),
// pkg/relay part.

// setUpTestServer is a server set up with account "me" and its URL.
func setUpTestServer(t *testing.T) (*Server, relayv1connect.RelayPublicServiceClient, string, *relayv1.LogInResponse) {
	t.Helper()
	s, err := New(Config{DataDir: t.TempDir(), Logger: slog.New(slog.DiscardHandler)})
	if err != nil {
		t.Fatal(err)
	}
	hs := httptest.NewServer(s.Handler())
	t.Cleanup(func() { hs.Close(); s.Close() })
	pub := relayv1connect.NewRelayPublicServiceClient(hs.Client(), hs.URL)
	code, _ := s.SetupCode()
	_, dj := joiner(relayv1.JoinKind_JOIN_KIND_DEVICE)
	set, err := pub.SetUp(context.Background(), &relayv1.SetUpRequest{SetupCode: code, Account: "me", Password: "correct horse", Joiner: dj})
	if err != nil {
		t.Fatal(err)
	}
	return s, pub, hs.URL, set
}

// blocked is how many goroutines with fn on their stack are blocked for
// reason (as a goroutine's stack trace gives it: "sync.Mutex.Lock").
func blocked(reason, fn string) int {
	buf := make([]byte, 4<<20)
	buf = buf[:runtime.Stack(buf, true)]
	n := 0
	for _, g := range strings.Split(string(buf), "\n\n") {
		if strings.Contains(g, "["+reason) && strings.Contains(g, fn) {
			n++
		}
	}
	return n
}

// waitBlocked waits until n goroutines with fn on their stack are blocked
// for reason.
func waitBlocked(t *testing.T, reason, fn string, n int) {
	for deadline := time.Now().Add(10 * time.Second); time.Now().Before(deadline); time.Sleep(time.Millisecond) {
		if blocked(reason, fn) >= n {
			return
		}
	}
	t.Errorf("no %d goroutines in %s blocked for %s", n, fn, reason)
}

// runAside runs f in another goroutine, and returns once it is done or
// blocked on a mutex in fn (waiting for the caller), with a channel closed
// when it is done.
func runAside(fn string, f func()) <-chan struct{} {
	done := make(chan struct{})
	go func() { f(); close(done) }()
	for {
		select {
		case <-done:
			return done
		case <-time.After(time.Millisecond):
			if blocked("sync.Mutex.Lock", fn) > 0 {
				return done
			}
		}
	}
}

// midCall is the store with, once armed, mid run in the middle of its
// next call of the method named on (Grants, PushTargets, PutGrant,
// Persona, Boundary, WaitingMessages or WaitingSize): after the read or
// write, before the caller has its result; SetRootChain: before the write.
type midCall struct {
	*Store
	on    string
	armed atomic.Bool
	mid   func()
}

func (m *midCall) during(method string) {
	if method == m.on && m.armed.CompareAndSwap(true, false) {
		m.mid()
	}
}

func (m *midCall) Grants(ownerID string) ([]*identityv1.Signed, error) {
	gs, err := m.Store.Grants(ownerID)
	m.during("Grants")
	return gs, err
}

func (m *midCall) PutGrant(ownerID string, g *identityv1.Grant, sg *identityv1.Signed) error {
	err := m.Store.PutGrant(ownerID, g, sg)
	m.during("PutGrant")
	return err
}

func (m *midCall) Persona(ownerID, id string) (*identityv1.Persona, error) {
	p, err := m.Store.Persona(ownerID, id)
	m.during("Persona")
	return p, err
}

func (m *midCall) Boundary(ownerID string) (StoredCard, bool, error) {
	b, ok, err := m.Store.Boundary(ownerID)
	m.during("Boundary")
	return b, ok, err
}

func (m *midCall) WaitingMessages(ownerID, inbox string) ([]Message, error) {
	ms, err := m.Store.WaitingMessages(ownerID, inbox)
	m.during("WaitingMessages")
	return ms, err
}

func (m *midCall) SetRootChain(ownerID string, c *identityv1.RootChain) error {
	m.during("SetRootChain")
	return m.Store.SetRootChain(ownerID, c)
}

func (m *midCall) WaitingSize(ownerID, inbox string) (int, int, error) {
	n, size, err := m.Store.WaitingSize(ownerID, inbox)
	m.during("WaitingSize")
	return n, size, err
}

func (m *midCall) PushTargets(ownerID string) (map[string]*relayv1.PushTarget, error) {
	pts, err := m.Store.PushTargets(ownerID)
	m.during("PushTargets")
	return pts, err
}

// watchMachine is a WatchUpdates stream of machineID's, as the relay keeps it.
func watchMachine(s *Server, ten *tenant, machineID string) *updates {
	q := newUpdates()
	s.mu.Lock()
	ten.watchers[machineID] = map[*updates]struct{}{q: {}}
	s.mu.Unlock()
	return q
}

// #239 L-01: a device or a machine revoked while it is being admitted
// (once admit checked it, before it is registered) is not left connected,
// and a removed machine's cert is not written back.
func TestL01RevokedWhileAdmitted(t *testing.T) {
	for _, kind := range []relayv1.JoinKind{relayv1.JoinKind_JOIN_KIND_DEVICE, relayv1.JoinKind_JOIN_KIND_MACHINE} {
		t.Run(kind.String(), func(t *testing.T) {
			s, pub, url, set := setUpTestServer(t)
			ctx := context.Background()
			key, j := joiner(kind)
			res, err := pub.LogIn(ctx, &relayv1.LogInRequest{Account: "me", Password: "correct horse", Joiner: j})
			if err != nil {
				t.Fatal(err)
			}
			creds := &identityv1.Credentials{RootChain: res.RootChain}
			role, rev := relayv1.Role_ROLE_OWNER, &identityv1.RevocationList{RevokedDeviceKeys: []string{identity.KeyID(key.Public())}}
			machineID := identity.MachineID(j.PublicKey)
			if kind == relayv1.JoinKind_JOIN_KIND_MACHINE {
				creds.Subject = &identityv1.Credentials_MachineCert{MachineCert: res.Credential}
				role, rev = relayv1.Role_ROLE_MACHINE, &identityv1.RevocationList{RevokedMachineIds: []string{machineID}}
			} else {
				creds.Subject = &identityv1.Credentials_DeviceCert{DeviceCert: res.Credential}
			}
			s.admitHook = func() {
				if err := s.ApplyRevocations(set.OwnerId, rev); err != nil {
					t.Error(err)
				}
			}
			d := &transport.Dialer{RelayURL: url, Role: role, Key: key, Credentials: func() *identityv1.Credentials { return creds }}
			if c, err := d.Dial(ctx); err == nil {
				select {
				case <-c.Done():
				case <-time.After(5 * time.Second):
					c.Close()
					t.Error("revoked while it was admitted, it stays connected")
				}
			}
			if certs, err := s.store.MachineCerts(set.OwnerId); err != nil || certs[machineID] != nil {
				t.Fatalf("the removed machine's cert is kept: %v", err)
			}
		})
	}
}

// #239 L-01, as chainChanged: an owner device whose root key leaves the
// root chain while it is being admitted is not left connected.
func TestL01RemovedFromChainWhileAdmitted(t *testing.T) {
	s, _, url, set := setUpTestServer(t)
	ctx := context.Background()
	ten, err := s.tenantFor(set.OwnerId)
	if err != nil {
		t.Fatal(err)
	}
	// A device from before accounts: its own root key in the root cert.
	serverKey, err := s.sqlite.ServerKey()
	if err != nil {
		t.Fatal(err)
	}
	rootKey, _ := identity.GenerateKey()
	devKey, _ := identity.GenerateKey()
	cur := ten.trust.Root()
	next, err := identity.Sign(&identityv1.RootCert{OwnerId: set.OwnerId, Version: cur.Version + 1, IssuedAt: timestamppb.Now(),
		RootKeys: append(cur.RootKeys, &identityv1.RootKey{PublicKey: identity.MarshalPublicKey(rootKey.Public()), Label: "old phone", Platform: "ios"})}, serverKey)
	if err != nil {
		t.Fatal(err)
	}
	chain := ten.trust.RootChain()
	chain.Certs = append(chain.Certs, next)
	if err := s.acceptRootChain(ten, chain); err != nil {
		t.Fatal(err)
	}
	dc, err := identity.Sign(&identityv1.OwnerDeviceCert{OwnerId: set.OwnerId, DevicePublicKey: identity.MarshalPublicKey(devKey.Public()), Label: "old phone", IssuedAt: timestamppb.Now()}, rootKey)
	if err != nil {
		t.Fatal(err)
	}
	creds := &identityv1.Credentials{RootChain: chain, Subject: &identityv1.Credentials_DeviceCert{DeviceCert: dc}}
	s.admitHook = func() {
		if _, err := s.removeDevice(ten, identity.KeyID(rootKey.Public())); err != nil {
			t.Error(err)
		}
	}
	d := &transport.Dialer{RelayURL: url, Role: relayv1.Role_ROLE_OWNER, Key: devKey, Credentials: func() *identityv1.Credentials { return creds }}
	if c, err := d.Dial(ctx); err == nil {
		select {
		case <-c.Done():
		case <-time.After(5 * time.Second):
			c.Close()
			t.Fatal("removed from the root chain while it was admitted, it stays connected")
		}
	}
}

// #239 L-04: Close does not wait on a connection that is still being
// admitted: one that has not sent its Hello yet, or one admitted after
// Close went over the peers.
func TestL04CloseDuringAdmission(t *testing.T) {
	// closes runs Close; if it waits on the connection, the connection is
	// ended from its other side (end) so that the test can.
	closes := func(s *Server, end func()) bool {
		done := make(chan struct{})
		go func() { s.Close(); close(done) }()
		select {
		case <-done:
			return true
		case <-time.After(5 * time.Second):
			end()
			<-done
			return false
		}
	}
	t.Run("before hello", func(t *testing.T) {
		s, _, url, _ := setUpTestServer(t)
		ctx := context.Background()
		wsURL, _ := transport.WebSocketURL(url, "/v1/connect")
		ws, _, err := websocket.Dial(ctx, wsURL, &websocket.DialOptions{Subprotocols: []string{"aide.v1"}})
		if err != nil {
			t.Fatal(err)
		}
		conn := transport.NetConnFromWS(ws)
		defer conn.Close()
		var ch relayv1.Challenge
		if err := transport.ReadFrame(conn, &ch); err != nil {
			t.Fatal(err)
		}
		if !closes(s, func() { conn.Close() }) {
			t.Fatal("Close waits on a connection that has not sent its Hello")
		}
	})
	t.Run("admitted while closing", func(t *testing.T) {
		s, pub, url, _ := setUpTestServer(t)
		ctx := context.Background()
		key, j := joiner(relayv1.JoinKind_JOIN_KIND_DEVICE)
		res, err := pub.LogIn(ctx, &relayv1.LogInRequest{Account: "me", Password: "correct horse", Joiner: j})
		if err != nil {
			t.Fatal(err)
		}
		creds := &identityv1.Credentials{RootChain: res.RootChain, Subject: &identityv1.Credentials_DeviceCert{DeviceCert: res.Credential}}
		conns := make(chan *transport.RelayConn, 1)
		closed := make(chan bool, 1)
		s.admitHook = func() {
			// Close goes over the peers before this one is registered.
			go func() { closed <- closes(s, func() { (<-conns).Close() }) }()
			waitBlocked(t, "sync.WaitGroup.Wait", "relay.(*Server).Close", 1)
		}
		d := &transport.Dialer{RelayURL: url, Role: relayv1.Role_ROLE_OWNER, Key: key, Credentials: func() *identityv1.Credentials { return creds }}
		c, err := d.Dial(ctx)
		if err == nil {
			defer c.Close()
		}
		conns <- c
		if !<-closed {
			t.Fatal("Close waits on a connection admitted while it closed")
		}
	})
}

// #239 L-02: guesses in flight together are not all compared: the lock
// after lockAfter wrong passwords holds for those that were waiting, for
// LogIn and the same in IssueGrant and SetLogin.
func TestL02ConcurrentGuessesLock(t *testing.T) {
	const guesses = 18
	entry := map[string]string{"LogIn": "relay.(*publicService).LogIn", "IssueGrant": "relay.(*Server).IssueGrant", "SetLogin": "relay.(*ownerControl).SetLogin"}
	for name, guess := range map[string]func(s *Server, set *relayv1.LogInResponse) error{
		"LogIn": func(s *Server, _ *relayv1.LogInResponse) error {
			_, j := joiner(relayv1.JoinKind_JOIN_KIND_AGENT)
			_, err := (&publicService{s: s}).LogIn(context.Background(), &relayv1.LogInRequest{Account: "me", Password: "a guess", Joiner: j})
			return err
		},
		"IssueGrant": func(s *Server, _ *relayv1.LogInResponse) error {
			_, j := joiner(relayv1.JoinKind_JOIN_KIND_AGENT)
			_, _, err := s.IssueGrant("me", "a guess", j.PublicKey, "agent", "mcp")
			return err
		},
		"SetLogin": func(s *Server, set *relayv1.LogInResponse) error {
			ten, _ := s.tenantFor(set.OwnerId)
			ctx := context.WithValue(context.Background(), peerKey{}, &peer{t: ten, role: relayv1.Role_ROLE_OWNER})
			_, err := (&ownerControl{s: s}).SetLogin(ctx, &relayv1.SetLoginRequest{CurrentPassword: "a guess", NewPassword: "a new password"})
			return err
		},
	} {
		t.Run(name, func(t *testing.T) {
			s, _, _, set := setUpTestServer(t)
			// All are in flight before the first is compared.
			s.setupMu.Lock()
			errs := make(chan error, guesses)
			for range guesses {
				go func() { errs <- guess(s, set) }()
			}
			waitBlocked(t, "sync.Mutex.Lock", entry[name], guesses)
			s.setupMu.Unlock()
			compared := 0
			for range guesses {
				switch err := <-errs; connect.CodeOf(err) {
				case connect.CodePermissionDenied:
					compared++
				case connect.CodeResourceExhausted:
				default:
					t.Errorf("a guess: %v", err)
				}
			}
			if compared > lockAfter {
				t.Fatalf("%d of %d guesses were compared, not %d", compared, guesses, lockAfter)
			}
		})
	}
}

// #239 L-03: what aide-relay password writes to relay.db while the server
// runs (another process, another Server on the same data) is not written
// over by the server's next revocation: the devices it signed out stay
// signed out.
func TestL03PasswordCommandRevocationsKept(t *testing.T) {
	s, pub, _, set := setUpTestServer(t)
	ctx := context.Background()
	devKey, dj := joiner(relayv1.JoinKind_JOIN_KIND_DEVICE)
	if _, err := pub.LogIn(ctx, &relayv1.LogInRequest{Account: "me", Password: "correct horse", Joiner: dj}); err != nil {
		t.Fatal(err)
	}
	cli, err := New(Config{DataDir: s.cfg.DataDir, Logger: slog.New(slog.DiscardHandler)})
	if err != nil {
		t.Fatal(err)
	}
	n, err := cli.SetPassword("me", "a new password")
	cli.Close()
	if err != nil || n == 0 {
		t.Fatalf("SetPassword: %d %v", n, err)
	}
	// The running server revokes something else (a machine leaves, say).
	if err := s.ApplyRevocations(set.OwnerId, &identityv1.RevocationList{RevokedMachineIds: []string{"m_gone"}}); err != nil {
		t.Fatal(err)
	}
	rev, err := s.store.Revocations(set.OwnerId)
	if err != nil {
		t.Fatal(err)
	}
	if !setOf(rev.RevokedDeviceKeys)[identity.KeyID(devKey.Public())] {
		t.Fatalf("the device the password command signed out is admitted again: %v", rev.RevokedDeviceKeys)
	}
	ten, _ := s.tenantFor(set.OwnerId)
	if s.checkNotRevoked(ten, &identity.Subject{Kind: identity.SubjectOwnerDevice, PublicKey: devKey.Public()}) == nil {
		t.Fatal("the running server admits the device the password command signed out")
	}
}

// #239 L-05: a removed machine's name is free again: the same computer,
// erased and logged in again under a new key, keeps its name.
func TestL05RemovedMachineNameFree(t *testing.T) {
	s, pub, _, set := setUpTestServer(t)
	ctx := context.Background()
	ten, _ := s.tenantFor(set.OwnerId)
	_, mj := joiner(relayv1.JoinKind_JOIN_KIND_MACHINE)
	mj.Label = "laptop"
	res, err := pub.LogIn(ctx, &relayv1.LogInRequest{Account: "me", Password: "correct horse", Joiner: mj})
	if err != nil || res.MachineName != "laptop" {
		t.Fatalf("log in: %v %v", res.GetMachineName(), err)
	}
	id := identity.MachineID(mj.PublicKey)
	mctx := context.WithValue(ctx, peerKey{}, &peer{t: ten, role: relayv1.Role_ROLE_MACHINE, subject: &identity.Subject{Kind: identity.SubjectMachine, ID: id}})
	if _, err := (&machineControl{s: s}).ReportStatus(mctx, &relayv1.ReportStatusRequest{Name: "laptop", Version: "1"}); err != nil {
		t.Fatal(err)
	}
	if err := s.ApplyRevocations(set.OwnerId, &identityv1.RevocationList{RevokedMachineIds: []string{id}}); err != nil {
		t.Fatal(err)
	}
	_, again := joiner(relayv1.JoinKind_JOIN_KIND_MACHINE)
	again.Label = "laptop"
	if res, err = pub.LogIn(ctx, &relayv1.LogInRequest{Account: "me", Password: "correct horse", Joiner: again}); err != nil || res.MachineName != "laptop" {
		t.Fatalf("logged in again, it is named %q (%v), not laptop", res.GetMachineName(), err)
	}
}

// #239 L-06: a machine's stream is left with the newest of its grants, not
// an older list built before a grant was published and put after the
// newer one.
func TestL06GrantsNotPutOutOfOrder(t *testing.T) {
	s, _, _, set := setUpTestServer(t)
	ten, _ := s.tenantFor(set.OwnerId)
	q := watchMachine(s, ten, "m_1")
	key, _ := s.sqlite.ServerKey()
	ck, _ := identity.GenerateKey()
	g := DefaultGrant(set.OwnerId, identity.MarshalPublicKey(ck.Public()), "agent", time.Now())
	sg, _ := identity.Sign(g, key)
	mc := &midCall{Store: s.sqlite, on: "Grants"}
	s.store = mc
	var published <-chan struct{}
	// Once the first lists the grants, another is published, and pushed.
	mc.mid = func() {
		published = runAside("relay.(*Server).pushGrants", func() {
			if err := s.store.PutGrant(set.OwnerId, g, sg); err != nil {
				t.Error(err)
			}
			s.pushGrants(ten)
		})
	}
	mc.armed.Store(true)
	s.pushGrants(ten)
	<-published
	var last *relayv1.MachineGrants
	for _, u := range q.take() {
		if gs := u.GetGrants(); gs != nil {
			last = gs
		}
	}
	if len(last.GetGrants()) != 1 {
		t.Fatalf("the machine is left with %d grants, not the one published", len(last.GetGrants()))
	}
}

// #239 L-L01: as L-06, for the push targets: a machine is not left without
// a device that registered for notifications meanwhile.
func TestLL01PushTargetsNotPutOutOfOrder(t *testing.T) {
	s, pub, _, set := setUpTestServer(t)
	ctx := context.Background()
	ten, _ := s.tenantFor(set.OwnerId)
	q := watchMachine(s, ten, "m_1")
	devKey, dj := joiner(relayv1.JoinKind_JOIN_KIND_DEVICE)
	dev, err := pub.LogIn(ctx, &relayv1.LogInRequest{Account: "me", Password: "correct horse", Joiner: dj})
	if err != nil {
		t.Fatal(err)
	}
	reg, err := identity.Sign(&identityv1.PushRegistration{OwnerId: set.OwnerId, DevicePublicKey: dj.PublicKey, Token: "apns-token",
		Environment: "production", NoticePublicKey: make([]byte, 32)}, devKey)
	if err != nil {
		t.Fatal(err)
	}
	octx := context.WithValue(ctx, peerKey{}, &peer{t: ten, role: relayv1.Role_ROLE_OWNER, deviceCert: dev.Credential,
		subject: &identity.Subject{Kind: identity.SubjectOwnerDevice, PublicKey: devKey.Public()}})
	mc := &midCall{Store: s.sqlite, on: "PushTargets"}
	s.store = mc
	var registered <-chan struct{}
	// Once the first lists the push targets, a device registers.
	mc.mid = func() {
		registered = runAside("relay.(*Server).broadcastPushTargets", func() {
			if _, err := (&ownerControl{s: s}).RegisterPush(octx, &relayv1.RegisterPushRequest{Registration: reg}); err != nil {
				t.Error(err)
			}
		})
	}
	mc.armed.Store(true)
	s.broadcastPushTargets(ten)
	<-registered
	var last *relayv1.PushTargets
	for _, u := range q.take() {
		if pts := u.GetPushTargets(); pts != nil {
			last = pts
		}
	}
	if len(last.GetTargets()) != 1 {
		t.Fatalf("the machine is left with %d push targets, not the device that registered", len(last.GetTargets()))
	}
}

// #239 L-L02: a login whose password was checked before a new password
// was set, and kept after, is signed out by it too (an agent's, here; a
// device's and IssueGrant's the same).
func TestLL02LogInDuringNewPassword(t *testing.T) {
	s, _, _, set := setUpTestServer(t)
	ctx := context.Background()
	ten, _ := s.tenantFor(set.OwnerId)
	mc := &midCall{Store: s.sqlite, on: "PutGrant"}
	s.store = mc
	var changed <-chan struct{}
	// Once the agent's grant is kept, before its login is: a new password.
	mc.mid = func() {
		changed = runAside("relay.(*ownerControl).SetLogin", func() {
			octx := context.WithValue(ctx, peerKey{}, &peer{t: ten, role: relayv1.Role_ROLE_OWNER})
			if _, err := (&ownerControl{s: s}).SetLogin(octx, &relayv1.SetLoginRequest{CurrentPassword: "correct horse", NewPassword: "a new password"}); err != nil {
				t.Error(err)
			}
		})
	}
	mc.armed.Store(true)
	_, aj := joiner(relayv1.JoinKind_JOIN_KIND_AGENT)
	res, err := (&publicService{s: s}).LogIn(ctx, &relayv1.LogInRequest{Account: "me", Password: "correct horse", Joiner: aj})
	if err != nil {
		t.Fatal(err)
	}
	<-changed
	g := &identityv1.Grant{}
	identity.Unverified(res.Credential, g)
	if rev, _ := s.store.Revocations(set.OwnerId); !setOf(rev.RevokedGrantIds)[g.GrantId] {
		t.Fatal("an agent logged in with the old password is not signed out by the new one")
	}
}

// failingGrants is the store, unable to list the grants.
type failingGrants struct{ *Store }

func (failingGrants) Grants(string) ([]*identityv1.Signed, error) {
	return nil, errors.New("the disk is full")
}

// #239 L-L03: a new password whose signing out fails leaves the logins it
// would have signed out listed, so that they can be signed out still.
func TestLL03SignOutFailureKeepsLogins(t *testing.T) {
	s, pub, _, set := setUpTestServer(t)
	ctx := context.Background()
	ten, _ := s.tenantFor(set.OwnerId)
	devKey, dj := joiner(relayv1.JoinKind_JOIN_KIND_DEVICE)
	if _, err := pub.LogIn(ctx, &relayv1.LogInRequest{Account: "me", Password: "correct horse", Joiner: dj}); err != nil {
		t.Fatal(err)
	}
	s.store = failingGrants{s.sqlite}
	octx := context.WithValue(ctx, peerKey{}, &peer{t: ten, role: relayv1.Role_ROLE_OWNER})
	if _, err := (&ownerControl{s: s}).SetLogin(octx, &relayv1.SetLoginRequest{CurrentPassword: "correct horse", NewPassword: "a new password"}); err == nil {
		t.Fatal("signing out did not fail")
	}
	s.store = s.sqlite
	devices, err := s.devices(ten)
	if err != nil {
		t.Fatal(err)
	}
	for _, d := range devices.Devices {
		if d.KeyId == identity.KeyID(devKey.Public()) {
			return
		}
	}
	if s.checkNotRevoked(ten, &identity.Subject{Kind: identity.SubjectOwnerDevice, PublicKey: devKey.Public()}) == nil {
		t.Fatal("the device is neither signed out nor listed any more")
	}
}

// #239 L-L04: two changes to an agent's grant at once (a rename, what it
// replaces) both stay: the second is not signed as the same version as
// the first and dropped.
func TestLL04ConcurrentGrantResigns(t *testing.T) {
	s, _, _, _ := setUpTestServer(t)
	ck, _ := identity.GenerateKey()
	sg, _, err := s.IssueGrant("me", "correct horse", identity.MarshalPublicKey(ck.Public()), "agent", "mcp")
	if err != nil {
		t.Fatal(err)
	}
	g := &identityv1.Grant{}
	identity.Unverified(sg, g)
	mc := &midCall{Store: s.sqlite, on: "Grants"}
	s.store = mc
	var replaced <-chan struct{}
	// Once the rename read the grant: what it replaces is set.
	mc.mid = func() {
		replaced = runAside("relay.(*Server).SetGrantReplaces", func() {
			if _, err := s.SetGrantReplaces(g.GrantId, []string{"c_old"}); err != nil {
				t.Error(err)
			}
		})
	}
	mc.armed.Store(true)
	if _, err := s.RenameGrant(g.GrantId, "agent", "renamed"); err != nil {
		t.Fatal(err)
	}
	<-replaced
	stored, err := s.store.GrantForClient(g.OwnerId, g.ClientId)
	if err != nil {
		t.Fatal(err)
	}
	identity.Unverified(stored, g)
	if g.ClientLabel != "renamed" || len(g.ReplacesClientIds) != 1 {
		t.Fatalf("the grant kept is named %q and replaces %v: a change was lost", g.ClientLabel, g.ReplacesClientIds)
	}
}

// #239 L-L05: a contact deleted while a session is bound to it stays
// deleted.
func TestLL05PersonaDeletedWhileBound(t *testing.T) {
	s, pub, _, set := setUpTestServer(t)
	ctx := context.Background()
	ten, _ := s.tenantFor(set.OwnerId)
	_, dj := joiner(relayv1.JoinKind_JOIN_KIND_DEVICE)
	dev, err := pub.LogIn(ctx, &relayv1.LogInRequest{Account: "me", Password: "correct horse", Joiner: dj})
	if err != nil {
		t.Fatal(err)
	}
	octx := context.WithValue(ctx, peerKey{}, &peer{t: ten, role: relayv1.Role_ROLE_OWNER, deviceCert: dev.Credential})
	o := &ownerControl{s: s}
	saved, err := o.SavePersona(octx, &relayv1.SavePersonaRequest{Persona: &identityv1.Persona{Name: "Ann", MachineId: "m_1", ProjectId: "p_1", Agent: "claude"}})
	if err != nil {
		t.Fatal(err)
	}
	id := saved.Persona.PersonaId
	mc := &midCall{Store: s.sqlite, on: "Persona"}
	s.store = mc
	var deleted <-chan struct{}
	// Once the binding read the contact: it is deleted.
	mc.mid = func() {
		deleted = runAside("relay.(*ownerControl).DeletePersona", func() {
			if _, err := o.DeletePersona(octx, &relayv1.DeletePersonaRequest{PersonaId: id}); err != nil {
				t.Error(err)
			}
		})
	}
	mc.armed.Store(true)
	o.BindPersonaSession(octx, &relayv1.BindPersonaSessionRequest{PersonaId: id, SessionId: "s_1"})
	<-deleted
	if p, err := s.sqlite.Persona(set.OwnerId, id); err != nil || p != nil {
		t.Fatalf("the deleted contact is back: %v %v", p, err)
	}
}

// #239 L-L06: an older information boundary published at the same time as
// a newer one does not replace it.
func TestLL06OlderBoundaryNotKept(t *testing.T) {
	s, pub, _, set := setUpTestServer(t)
	ctx := context.Background()
	ten, _ := s.tenantFor(set.OwnerId)
	devKey, dj := joiner(relayv1.JoinKind_JOIN_KIND_DEVICE)
	dev, err := pub.LogIn(ctx, &relayv1.LogInRequest{Account: "me", Password: "correct horse", Joiner: dj})
	if err != nil {
		t.Fatal(err)
	}
	octx := context.WithValue(ctx, peerKey{}, &peer{t: ten, role: relayv1.Role_ROLE_OWNER, deviceCert: dev.Credential})
	o := &ownerControl{s: s}
	boundary := func(at time.Time) *relayv1.PublishBoundaryPolicyRequest {
		sp, err := identity.Sign(&identityv1.BoundaryPolicy{OwnerId: set.OwnerId, IssuedAt: timestamppb.New(at)}, devKey)
		if err != nil {
			t.Fatal(err)
		}
		return &relayv1.PublishBoundaryPolicyRequest{Boundary: &relayv1.Boundary{Policy: sp, DeviceCert: dev.Credential}}
	}
	now := time.Now()
	older, newer := boundary(now.Add(-time.Hour)), boundary(now)
	mc := &midCall{Store: s.sqlite, on: "Boundary"}
	s.store = mc
	var published <-chan struct{}
	// Once the older one's publishing read what is kept: the newer one is
	// published.
	mc.mid = func() {
		published = runAside("relay.(*ownerControl).PublishBoundaryPolicy", func() {
			if _, err := o.PublishBoundaryPolicy(octx, newer); err != nil {
				t.Error(err)
			}
		})
	}
	mc.armed.Store(true)
	o.PublishBoundaryPolicy(octx, older)
	<-published
	kept, _, err := s.sqlite.Boundary(set.OwnerId)
	if err != nil {
		t.Fatal(err)
	}
	if !proto.Equal(kept.Card, newer.Boundary.Policy) {
		t.Fatal("the older information boundary replaced the newer one")
	}
}

// #239 L-L07: messages sent to an inbox at the same time do not take it
// past its quota: each is checked against what the others put.
func TestLL07InboxQuotaHeldAtOnce(t *testing.T) {
	s, pub, _, set := setUpTestServer(t)
	ctx := context.Background()
	ten, _ := s.tenantFor(set.OwnerId)
	_, mj := joiner(relayv1.JoinKind_JOIN_KIND_MACHINE)
	if _, err := pub.LogIn(ctx, &relayv1.LogInRequest{Account: "me", Password: "correct horse", Joiner: mj}); err != nil {
		t.Fatal(err)
	}
	inbox := identity.MachineID(mj.PublicKey)
	// Nearly full: room for one more small message.
	now := time.Now()
	if err := s.sqlite.PutMessage(set.OwnerId, Message{ID: "msg_" + strings.Repeat("0", 26), Inbox: inbox, Sealed: make([]byte, maxInboxBytes-100),
		ReceivedAt: now, ExpiresAt: now.Add(MessageRetention), Sender: "c_other"}); err != nil {
		t.Fatal(err)
	}
	send := func(from, id string) error {
		pctx := context.WithValue(ctx, peerKey{}, &peer{t: ten, role: relayv1.Role_ROLE_MACHINE, subject: &identity.Subject{Kind: identity.SubjectMachine, ID: from}})
		_, err := (&messageService{s: s}).Send(pctx, &relayv1.SendSealedRequest{Message: &relayv1.SealedMessage{MessageId: "msg_" + strings.Repeat(id, 26), Inbox: inbox, Sealed: make([]byte, 64)}})
		return err
	}
	mc := &midCall{Store: s.sqlite, on: "WaitingSize"}
	s.store = mc
	var sent <-chan struct{}
	// Once the first send read what waits: another is sent.
	mc.mid = func() {
		sent = runAside("relay.(*messageService).Send", func() { send("m_b", "b") })
	}
	mc.armed.Store(true)
	send("m_a", "a")
	<-sent
	waiting, err := s.sqlite.WaitingMessages(set.OwnerId, inbox)
	if err != nil {
		t.Fatal(err)
	}
	size := 0
	for _, w := range waiting {
		size += len(w.Sealed)
	}
	if size > maxInboxBytes {
		t.Fatalf("%d bytes wait in an inbox that takes %d", size, maxInboxBytes)
	}
}

// #239 L-L08: of two root chains accepted at once, the longer is the one
// kept, as it is the one held.
func TestLL08LongerRootChainKept(t *testing.T) {
	s, _, _, set := setUpTestServer(t)
	ten, _ := s.tenantFor(set.OwnerId)
	serverKey, err := s.sqlite.ServerKey()
	if err != nil {
		t.Fatal(err)
	}
	root := ten.trust.Root()
	other, _ := identity.GenerateKey()
	next := func(c *identityv1.RootChain, keys []*identityv1.RootKey) *identityv1.RootChain {
		rc, err := identity.Sign(&identityv1.RootCert{OwnerId: set.OwnerId, Version: uint64(len(c.Certs)) + 1, IssuedAt: timestamppb.Now(), RootKeys: keys}, serverKey)
		if err != nil {
			t.Fatal(err)
		}
		return &identityv1.RootChain{Certs: append(slices.Clone(c.Certs), rc)}
	}
	withOther := next(ten.trust.RootChain(), append(slices.Clone(root.RootKeys), &identityv1.RootKey{PublicKey: identity.MarshalPublicKey(other.Public()), Label: "phone", Platform: "ios"}))
	without := next(withOther, root.RootKeys)
	mc := &midCall{Store: s.sqlite, on: "SetRootChain"}
	s.store = mc
	var longer <-chan struct{}
	// Once the shorter one is accepted, before it is kept: the longer one.
	mc.mid = func() {
		longer = runAside("relay.(*Server).acceptRootChain", func() {
			if err := s.acceptRootChain(ten, without); err != nil {
				t.Error(err)
			}
		})
	}
	mc.armed.Store(true)
	if err := s.acceptRootChain(ten, withOther); err != nil {
		t.Fatal(err)
	}
	<-longer
	kept, err := s.sqlite.RootChain(set.OwnerId)
	if err != nil {
		t.Fatal(err)
	}
	if held := ten.trust.RootChain(); len(kept.Certs) != len(held.Certs) {
		t.Fatalf("a root chain of %d certs is kept, %d held", len(kept.Certs), len(held.Certs))
	}
}

// #239 L-L10: two processes asking for the setup code at once (aide-relay
// serve and aide-relay setup-code, on the same relay.db) are given the
// same one, the one kept.
func TestLL10SetupCodeAtOnce(t *testing.T) {
	path := filepath.Join(t.TempDir(), "relay.db")
	var stores [2]*Store
	for i := range stores {
		st, err := OpenStore(path)
		if err != nil {
			t.Fatal(err)
		}
		defer st.Close()
		stores[i] = st
	}
	// A third writer holds the database while both read that there is no
	// code yet, and wait to write one.
	other, err := OpenStore(path)
	if err != nil {
		t.Fatal(err)
	}
	defer other.Close()
	conn, err := other.db.Conn(context.Background())
	if err != nil {
		t.Fatal(err)
	}
	defer conn.Close()
	if _, err := conn.ExecContext(context.Background(), "BEGIN IMMEDIATE"); err != nil {
		t.Fatal(err)
	}
	type answer struct {
		code string
		err  error
	}
	answers := make(chan answer, 2)
	for _, st := range stores {
		go func() {
			code, _, err := st.SetupCode(time.Now(), time.Hour)
			answers <- answer{code, err}
		}()
	}
	for deadline := time.Now().Add(10 * time.Second); ; time.Sleep(time.Millisecond) {
		if writing("relay.(*Store).SetupCode") == 2 {
			break
		}
		if time.Now().After(deadline) {
			t.Fatal("the two did not get to writing")
		}
	}
	conn.ExecContext(context.Background(), "ROLLBACK")
	conn.Close()
	a, b := <-answers, <-answers
	if a.err != nil || b.err != nil {
		t.Fatal(a.err, b.err)
	}
	kept, _, _, err := other.setupCode()
	if err != nil {
		t.Fatal(err)
	}
	if a.code != kept || b.code != kept {
		t.Fatalf("given %s and %s, kept %s", a.code, b.code, kept)
	}
}

// writing is how many goroutines with fn on their stack are writing to a
// database (in an Exec).
func writing(fn string) int {
	buf := make([]byte, 4<<20)
	buf = buf[:runtime.Stack(buf, true)]
	n := 0
	for _, g := range strings.Split(string(buf), "\n\n") {
		if strings.Contains(g, fn) && strings.Contains(g, "database/sql.(*DB).ExecContext") || strings.Contains(g, fn) && strings.Contains(g, "database/sql.(*Tx).ExecContext") {
			n++
		}
	}
	return n
}

// #239, as L-05: a status report a removed machine had on its way, taken
// after the removal and before its connection is closed, does not take
// its name back.
func TestL05ReportAfterRemovalNameFree(t *testing.T) {
	s, pub, _, set := setUpTestServer(t)
	ctx := context.Background()
	ten, _ := s.tenantFor(set.OwnerId)
	_, mj := joiner(relayv1.JoinKind_JOIN_KIND_MACHINE)
	mj.Label = "laptop"
	if _, err := pub.LogIn(ctx, &relayv1.LogInRequest{Account: "me", Password: "correct horse", Joiner: mj}); err != nil {
		t.Fatal(err)
	}
	id := identity.MachineID(mj.PublicKey)
	if err := s.ApplyRevocations(set.OwnerId, &identityv1.RevocationList{RevokedMachineIds: []string{id}}); err != nil {
		t.Fatal(err)
	}
	mctx := context.WithValue(ctx, peerKey{}, &peer{t: ten, role: relayv1.Role_ROLE_MACHINE, subject: &identity.Subject{Kind: identity.SubjectMachine, ID: id}})
	(&machineControl{s: s}).ReportStatus(mctx, &relayv1.ReportStatusRequest{Name: "laptop", Version: "1"})
	_, again := joiner(relayv1.JoinKind_JOIN_KIND_MACHINE)
	again.Label = "laptop"
	if res, err := pub.LogIn(ctx, &relayv1.LogInRequest{Account: "me", Password: "correct horse", Joiner: again}); err != nil || res.MachineName != "laptop" {
		t.Fatalf("logged in again, it is named %q (%v), not laptop", res.GetMachineName(), err)
	}
}

// #239 L-L07, its other half: sending a message counts what waits in the
// inbox by size, without reading every body waiting (up to 16 MB) each time.
func TestLL07SendDoesNotReadWaitingBodies(t *testing.T) {
	s, pub, _, set := setUpTestServer(t)
	ctx := context.Background()
	ten, _ := s.tenantFor(set.OwnerId)
	_, mj := joiner(relayv1.JoinKind_JOIN_KIND_MACHINE)
	if _, err := pub.LogIn(ctx, &relayv1.LogInRequest{Account: "me", Password: "correct horse", Joiner: mj}); err != nil {
		t.Fatal(err)
	}
	inbox := identity.MachineID(mj.PublicKey)
	mc := &midCall{Store: s.sqlite, on: "WaitingMessages"}
	s.store = mc
	read := false
	mc.mid = func() { read = true }
	mc.armed.Store(true)
	pctx := context.WithValue(ctx, peerKey{}, &peer{t: ten, role: relayv1.Role_ROLE_MACHINE, subject: &identity.Subject{Kind: identity.SubjectMachine, ID: "m_a"}})
	if _, err := (&messageService{s: s}).Send(pctx, &relayv1.SendSealedRequest{Message: &relayv1.SealedMessage{MessageId: "msg_" + strings.Repeat("a", 26), Inbox: inbox, Sealed: make([]byte, 64)}}); err != nil {
		t.Fatal(err)
	}
	if read {
		t.Fatal("sending read the bodies waiting in the inbox")
	}
}
