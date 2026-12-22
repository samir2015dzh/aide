package peer

import (
	"context"
	"net"
	"net/http"
	"net/http/httptest"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	"github.com/coder/websocket"
	"github.com/hashicorp/yamux"
	"google.golang.org/protobuf/types/known/timestamppb"
	"google.golang.org/protobuf/types/known/wrapperspb"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	relayv1 "github.com/samir2015dzh/aide/gen/go/aide/relay/v1"
	"github.com/samir2015dzh/aide/internal/reason"
	"github.com/samir2015dzh/aide/pkg/identity"
	"github.com/samir2015dzh/aide/pkg/transport"
)

// lanMachine is a machine the owner's device can reach two ways: through
// the relay, and on a TCP address of the same network (as a machine on the
// same LAN, or with a public IPv6 address, would be). It counts each.
type lanMachine struct {
	dialer    *Dialer
	machineID string
	lan       string // its address on the network
	relay     *httptest.Server
	mu        sync.Mutex
	sessions  []*yamux.Session // the relay's, to end with it
	tunnels   atomic.Int32     // tunnels the relay spliced to it
	accepts   atomic.Int32     // connections taken on its network address
	refuse    atomic.Bool      // the relay takes no tunnel to it
}

func newLANMachine(t *testing.T) *lanMachine {
	t.Helper()
	root, _ := identity.GenerateKey()
	device, _ := identity.GenerateKey()
	machKey, _ := identity.GenerateKey()
	ownerID := identity.OwnerID(identity.MarshalPublicKey(root.Public()))
	machineID := identity.MachineID(identity.MarshalPublicKey(machKey.Public()))
	rc, err := identity.Sign(&identityv1.RootCert{OwnerId: ownerID, Version: 1, IssuedAt: timestamppb.Now(),
		RootKeys: []*identityv1.RootKey{{PublicKey: identity.MarshalPublicKey(root.Public())}}}, root)
	if err != nil {
		t.Fatal(err)
	}
	chain := &identityv1.RootChain{Certs: []*identityv1.Signed{rc}}
	dc, err := identity.Sign(&identityv1.OwnerDeviceCert{OwnerId: ownerID, DevicePublicKey: identity.MarshalPublicKey(device.Public()), IssuedAt: timestamppb.Now()}, root)
	if err != nil {
		t.Fatal(err)
	}
	mc, err := identity.Sign(&identityv1.MachineCert{OwnerId: ownerID, MachineId: machineID, MachinePublicKey: identity.MarshalPublicKey(machKey.Public()), IssuedAt: timestamppb.Now()}, root)
	if err != nil {
		t.Fatal(err)
	}
	machTrust, devTrust := identity.NewTrust(ownerID), identity.NewTrust(ownerID)
	if _, err := machTrust.AcceptRootChain(chain); err != nil {
		t.Fatal(err)
	}
	if _, err := devTrust.AcceptRootChain(chain); err != nil {
		t.Fatal(err)
	}
	machineCreds := func() *identityv1.Credentials {
		return &identityv1.Credentials{RootChain: chain, MachineName: "box", Subject: &identityv1.Credentials_MachineCert{MachineCert: mc}}
	}
	mux := http.NewServeMux()
	mux.Handle(echoHandler())
	serveMachine := func(raw net.Conn) {
		defer raw.Close()
		tc, _, err := transport.ServerHandshake(t.Context(), raw, machKey.CryptoSigner(), machineCreds, machTrust, func(*identity.Subject) error { return nil })
		if err != nil {
			return
		}
		defer tc.Close()
		transport.ServeH2(t.Context(), tc, mux)
	}
	m := &lanMachine{machineID: machineID}

	ln, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { ln.Close() })
	m.lan = ln.Addr().String()
	go func() {
		for {
			c, err := ln.Accept()
			if err != nil {
				return
			}
			m.accepts.Add(1)
			go serveMachine(c)
		}
	}()

	m.relay = httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		ws, err := websocket.Accept(w, r, &websocket.AcceptOptions{Subprotocols: []string{"aide.v1"}})
		if err != nil {
			return
		}
		conn := transport.NetConnFromWS(ws)
		defer conn.Close()
		_ = transport.WriteFrame(conn, &relayv1.Challenge{Nonce: make([]byte, 32), RelayId: "relay"})
		var hello relayv1.Hello
		if err := transport.ReadFrame(conn, &hello); err != nil {
			return
		}
		_ = transport.WriteFrame(conn, &relayv1.HelloResult{Ok: true})
		sess, err := yamux.Server(conn, transport.YamuxConfig())
		if err != nil {
			return
		}
		defer sess.Close()
		m.mu.Lock()
		m.sessions = append(m.sessions, sess)
		m.mu.Unlock()
		for {
			st, err := sess.AcceptStream()
			if err != nil {
				return
			}
			go func() {
				var h relayv1.StreamHeader
				if err := transport.ReadFrame(st, &h); err != nil || h.Kind != relayv1.StreamKind_STREAM_KIND_TUNNEL {
					st.Close()
					return
				}
				if m.refuse.Load() {
					transport.Refuse(st, &h, transport.ReasonBusy, "too many open")
					return
				}
				m.tunnels.Add(1)
				serveMachine(st)
			}()
		}
	}))
	t.Cleanup(m.relay.Close)
	m.dialer = &Dialer{RelayURL: m.relay.URL, Role: relayv1.Role_ROLE_OWNER, Key: device, Trust: devTrust,
		Credentials: func() *identityv1.Credentials {
			return &identityv1.Credentials{RootChain: chain, Subject: &identityv1.Credentials_DeviceCert{DeviceCert: dc}}
		}}
	return m
}

// stopRelay ends the relay and the connections it holds.
func (m *lanMachine) stopRelay() {
	m.relay.Close()
	m.mu.Lock()
	defer m.mu.Unlock()
	for _, s := range m.sessions {
		s.Close()
	}
}

// TestMachinesOnlyThroughRelay: a machine reachable on the same network is
// still reached through the relay, however it is asked for (Machine, Warm,
// FanOut, again after Forget), and not at all once the relay is gone: the
// owner's device never dials a machine's network address (工单 #252).
func TestMachinesOnlyThroughRelay(t *testing.T) {
	m := newLANMachine(t)
	ctx, cancel := context.WithTimeout(context.Background(), 20*time.Second)
	defer cancel()
	c, err := m.dialer.Connect(ctx)
	if err != nil {
		t.Fatal(err)
	}
	defer c.Close()
	call := func(n *Machine) {
		t.Helper()
		if res, err := echoOf(n).Call(ctx, wrapperspb.String("hi")); err != nil || res.Value != "hi" {
			t.Fatalf("a call on the machine: %v %v", res, err)
		}
	}

	n, err := c.Machine(ctx, m.machineID)
	if err != nil {
		t.Fatal(err)
	}
	call(n)
	if got := m.tunnels.Load(); got != 1 {
		t.Fatalf("relay tunnels = %d, want 1", got)
	}

	c.Forget(m.machineID)
	c.Warm([]string{m.machineID})
	if errs := c.FanOut(ctx, []string{m.machineID}, func(ctx context.Context, n *Machine) error {
		_, err := echoOf(n).Call(ctx, wrapperspb.String("again"))
		return err
	}); len(errs) != 0 {
		t.Fatalf("fan out: %v", errs)
	}
	if got := m.tunnels.Load(); got != 2 {
		t.Fatalf("relay tunnels = %d, want 2", got)
	}

	// The relay gone: the machine is out of reach, though its network
	// address still answers.
	m.stopRelay()
	c.Forget(m.machineID)
	brief, stop := context.WithTimeout(ctx, 2*time.Second)
	defer stop()
	if _, err := c.Machine(brief, m.machineID); err == nil {
		t.Fatal("reached the machine without the relay")
	}
	if raw, err := net.Dial("tcp", m.lan); err != nil {
		t.Fatalf("the machine's network address: %v", err)
	} else {
		raw.Close()
	}
	time.Sleep(50 * time.Millisecond)
	if got := m.accepts.Load(); got != 1 { // the test's own dial just above
		t.Fatalf("connections on the machine's network address = %d, want only the test's own", got)
	}
}

// Why the relay takes no tunnel reaches the caller as the relay gave it, with
// the reason the apps have words for (工单 #309).
func TestRelayRefusalReachesCaller(t *testing.T) {
	m := newLANMachine(t)
	c, err := m.dialer.Connect(t.Context())
	if err != nil {
		t.Fatal(err)
	}
	defer c.Close()
	m.refuse.Store(true)
	_, err = c.Machine(t.Context(), m.machineID)
	if ce, key := reason.With(err); key != transport.ReasonBusy || ce.Message() != "too many open" {
		t.Fatalf("refused: %v", err)
	}
	m.refuse.Store(false)
	if _, err := c.Machine(t.Context(), m.machineID); err != nil {
		t.Fatalf("asked again once it takes them: %v", err)
	}
}
