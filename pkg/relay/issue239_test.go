package relay

import (
	"context"
	"log/slog"
	"net/http/httptest"
	"runtime"
	"strings"
	"testing"
	"time"

	"connectrpc.com/connect"
	"github.com/coder/websocket"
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

// waitBlocked waits until n goroutines with fn on their stack are blocked
// for reason (as a goroutine's stack trace gives it: "sync.Mutex.Lock").
func waitBlocked(t *testing.T, reason, fn string, n int) {
	for deadline := time.Now().Add(10 * time.Second); time.Now().Before(deadline); time.Sleep(time.Millisecond) {
		buf := make([]byte, 4<<20)
		buf = buf[:runtime.Stack(buf, true)]
		waiting := 0
		for _, g := range strings.Split(string(buf), "\n\n") {
			if strings.Contains(g, "["+reason) && strings.Contains(g, fn) {
				waiting++
			}
		}
		if waiting >= n {
			return
		}
	}
	t.Errorf("no %d goroutines in %s blocked for %s", n, fn, reason)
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
			waitBlocked(t, "sync.Mutex.Lock", "relay.(*Server).checkPassword", guesses)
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
