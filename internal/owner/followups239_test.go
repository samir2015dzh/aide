package owner

import (
	"context"
	"net/http"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	"google.golang.org/protobuf/proto"
	"google.golang.org/protobuf/types/known/timestamppb"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
	"github.com/samir2015dzh/aide/pkg/identity"
)

// Regression tests of what fixing 工单 #239 turned up besides the audit's
// list (its report's "新发现的同型问题").

// leaveRacing runs read while Leave clears the owner (under o.mu), with
// nothing but that lock between them: read starts once Leave is done by the
// clock, which orders nothing for the race detector, so a read of the
// owner's fields without o.mu is reported (go test -race).
func leaveRacing(o *Owner, read func()) {
	var wg sync.WaitGroup
	wg.Go(func() {
		o.mu.Lock()
		o.ownerID, o.relayURL, o.rootPub, o.trust, o.device, o.deviceCert = "", "", nil, nil, nil, nil
		o.mu.Unlock()
	})
	wg.Go(func() {
		time.Sleep(50 * time.Millisecond)
		read()
	})
	wg.Wait()
}

// Revoking an agent as this device leaves reads the owner under o.mu.
func TestRevokeClientAfterLeave(t *testing.T) {
	_, o, _ := identOwner(t, "http://127.0.0.1:1")
	ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	defer cancel()
	leaveRacing(o, func() {
		if _, err := o.RevokeClient(ctx, "g_1"); err == nil {
			t.Error("revoked for an owner left")
		}
	})
}

// signedOwner is a device logged in to a relay of its own, which signs with
// the owner's root key here (signHook), connected to it.
func signedOwner(t *testing.T) (*Owner, *identity.SoftwareKey) {
	t.Helper()
	url, root := ownerRelay(t, nil)
	_, o := emptyOwner(t)
	ctx, cancel := context.WithTimeout(context.Background(), 15*time.Second)
	defer cancel()
	if _, err := o.LogIn(ctx, &localv1.LogInRequest{RelayUrl: url, Account: "owner", Password: "correct horse battery", Label: "pc"}); err != nil {
		t.Fatal(err)
	}
	o.signHook = func(_ context.Context, msgs []proto.Message) ([]*identityv1.Signed, error) {
		var out []*identityv1.Signed
		for _, m := range msgs {
			s, err := identity.Sign(m, root)
			if err != nil {
				return nil, err
			}
			out = append(out, s)
		}
		return out, nil
	}
	if _, err := o.relay(ctx); err != nil {
		t.Fatal(err)
	}
	return o, root
}

// left is the owner's trust as Leave leaves it: gone once the relay
// answered (the connection in hand still answers).
func left(o *Owner) {
	o.mu.Lock()
	o.trust = nil
	o.mu.Unlock()
}

// noPanic fails t if fn panics.
func noPanic(t *testing.T, what string, fn func()) {
	t.Helper()
	defer func() {
		if p := recover(); p != nil {
			t.Fatalf("%s: %v", what, p)
		}
	}()
	fn()
}

// This computer's CLI logged in through the app as the device left its
// owner: no panic on the trust Leave cleared.
func TestIssueLocalClientAfterLeave(t *testing.T) {
	o, _ := signedOwner(t)
	left(o)
	key, _ := identity.GenerateKey()
	ctx, cancel := context.WithTimeout(context.Background(), 15*time.Second)
	defer cancel()
	noPanic(t, "issuing the CLI's grant as the device left", func() {
		if _, err := o.IssueLocalClient(ctx, identity.MarshalPublicKey(key.Public()), "cli"); err == nil {
			t.Error("issued for an owner left")
		}
	})
}

// This device's own machine installed as the device left its owner: no
// panic on the trust Leave cleared.
func TestInstallLocalMachineAfterLeave(t *testing.T) {
	o, root := signedOwner(t)
	o.mu.Lock()
	ownerID, rootPub := o.ownerID, o.rootPub
	o.mu.Unlock()
	nc, err := o.localMachineCert(ownerID, rootPub)
	if err != nil {
		t.Fatal(err)
	}
	signed, err := identity.Sign(nc, root)
	if err != nil {
		t.Fatal(err)
	}
	left(o)
	ctx, cancel := context.WithTimeout(context.Background(), 15*time.Second)
	defer cancel()
	noPanic(t, "installing the machine as the device left", func() {
		if err := o.installLocalMachine(ctx, signed, "box"); err == nil {
			o.stopLocalMachine()
			t.Error("installed for an owner left")
		}
	})
}

// Logged in, with this device's own machine asked for, which then does not
// start (here: the relay's connections refused once logged in): the login
// stands, and says so; the machine's failure does not undo it.
func TestLoginStandsWhenTheMachineFails(t *testing.T) {
	var loggedIn atomic.Bool
	url, _ := ownerRelay(t, func(h http.Handler) http.Handler {
		return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			if loggedIn.Load() && r.URL.Path == "/v1/connect" {
				w.WriteHeader(http.StatusServiceUnavailable)
				return
			}
			h.ServeHTTP(w, r)
			if strings.HasSuffix(r.URL.Path, "/LogIn") {
				loggedIn.Store(true)
			}
		})
	})
	_, o := emptyOwner(t)
	ctx, cancel := context.WithTimeout(context.Background(), 30*time.Second)
	defer cancel()
	res, err := o.LogIn(ctx, &localv1.LogInRequest{RelayUrl: url, Account: "owner", Password: "correct horse battery", Label: "pc", LocalMachineName: "box"})
	if !loggedIn.Load() {
		t.Fatalf("the relay never logged the device in: %v", err)
	}
	if err != nil {
		t.Fatalf("logged in, and told it did not: %v", err)
	}
	if st := o.Status(); !st.Initialized || st.OwnerId != res.OwnerId || st.LocalMachineEnabled {
		t.Fatalf("status after logging in without its machine: %+v", st)
	}
}

// A call to the relay's control services ends with its context, though
// the client must dial the relay first and the relay does not answer.
func TestControlEndsWithItsContext(t *testing.T) {
	rl := newFakeRelay(t, relayHang, nil)
	_, o, _ := identOwner(t, rl.URL)
	o.mu.Lock()
	o.client = o.dialerLocked().Detached() // connects when first asked
	o.mu.Unlock()
	ctx, cancel := context.WithTimeout(context.Background(), 300*time.Millisecond)
	defer cancel()
	start := time.Now()
	_, _, err := o.control(ctx)
	if d := time.Since(start); d > 3*time.Second {
		t.Fatalf("control took %v, its context 300ms (err %v)", d.Round(time.Millisecond), err)
	}
	if err == nil {
		t.Fatal("the relay does not answer, and control said nothing")
	}
}

// The server's signature answered as the device left its owner: no panic
// on the trust Leave cleared (signRoot without the test hook).
func TestSignRootAfterLeave(t *testing.T) {
	o, _ := signedOwner(t)
	o.signHook = nil // the server signs
	o.mu.Lock()
	ownerID := o.ownerID
	o.mu.Unlock()
	key, _ := identity.GenerateKey()
	pub := identity.MarshalPublicKey(key.Public())
	g := &identityv1.Grant{OwnerId: ownerID, GrantId: "g_left", Version: 1, ClientId: identity.ClientID(pub), ClientPublicKey: pub, ClientLabel: "cli",
		MachineIds: []string{"*"}, ProjectIds: []string{"*"}, Agents: []string{"*"},
		NotBefore: timestamppb.New(time.Now().Add(-time.Minute)), ExpiresAt: timestamppb.New(identity.NoExpiry)}
	left(o)
	ctx, cancel := context.WithTimeout(context.Background(), 15*time.Second)
	defer cancel()
	noPanic(t, "signing as the device left", func() {
		if _, err := o.signRoot(ctx, g); err != errLeft {
			t.Errorf("signed for an owner left: %v, want %v", err, errLeft)
		}
	})
}
