package owner

import (
	"bufio"
	"context"
	"encoding/json"
	"net"
	"net/http"
	"net/http/httptest"
	"sync/atomic"
	"testing"
	"time"

	"github.com/coder/websocket"
	"github.com/hashicorp/yamux"
	"google.golang.org/protobuf/types/known/timestamppb"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	relayv1 "github.com/samir2015dzh/aide/gen/go/aide/relay/v1"
	"github.com/samir2015dzh/aide/pkg/identity"
	"github.com/samir2015dzh/aide/pkg/transport"
)

type bufNetConn struct {
	net.Conn
	r *bufio.Reader
}

func (c bufNetConn) Read(p []byte) (int, error) { return c.r.Read(p) }

// TestMachinesOnlyThroughRelay: a machine seen online, reachable on an
// address of the device's own network that it announced (and that an
// earlier version kept), is reached through the relay all the same: the
// device dials that address neither while the relay connects, nor when it
// connects to the machine, nor again after its network changed; and the
// address kept is cleared (工单 #252).
func TestMachinesOnlyThroughRelay(t *testing.T) {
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
	tr := identity.NewTrust(ownerID)
	if _, err := tr.AcceptRootChain(chain); err != nil {
		t.Fatal(err)
	}
	mux := http.NewServeMux()
	mux.HandleFunc("/ready", func(http.ResponseWriter, *http.Request) {})
	machCreds := func() *identityv1.Credentials {
		return &identityv1.Credentials{RootChain: chain, MachineName: "box", Subject: &identityv1.Credentials_MachineCert{MachineCert: mc}}
	}
	serveMachine := func(c net.Conn) {
		defer c.Close()
		tc, _, err := transport.ServerHandshake(t.Context(), c, machKey.CryptoSigner(), machCreds, tr, func(*identity.Subject) error { return nil })
		if err != nil {
			return
		}
		defer tc.Close()
		transport.ServeH2(t.Context(), tc, mux)
	}

	// The machine's address on the device's network, which it serves.
	var accepts, tunnels atomic.Int32
	ln, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	defer ln.Close()
	go func() {
		for {
			raw, err := ln.Accept()
			if err != nil {
				return
			}
			accepts.Add(1)
			go serveMachine(raw)
		}
	}()
	// A relay slow to connect (while an earlier version raced the machine's
	// address), which splices tunnels to the machine.
	relay := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		select {
		case <-time.After(250 * time.Millisecond):
		case <-r.Context().Done():
			return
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
		sess, err := yamux.Server(bufNetConn{conn, br}, transport.YamuxConfig())
		if err != nil {
			return
		}
		defer sess.Close()
		for {
			st, err := sess.AcceptStream()
			if err != nil {
				return
			}
			go func() {
				var h relayv1.StreamHeader
				if err := transport.ReadFrame(st, &h); err != nil || h.Kind != relayv1.StreamKind_STREAM_KIND_TUNNEL || h.MachineId != machineID {
					st.Close()
					return
				}
				tunnels.Add(1)
				serveMachine(st)
			}()
		}
	}))
	defer relay.Close()

	// What an earlier version kept of the address the machine announced.
	dir := t.TempDir()
	before, err := Open(Config{DataDir: dir})
	if err != nil {
		t.Fatal(err)
	}
	kept, _ := json.Marshal(map[string][]string{machineID: {ln.Addr().String()}})
	if err := before.owner().st.set(kDirectAddrs, kept); err != nil {
		t.Fatal(err)
	}
	before.Close()

	dev, err := Open(Config{DataDir: dir})
	if err != nil {
		t.Fatal(err)
	}
	defer dev.Close()
	o := dev.owner()
	if b, _ := o.st.get(kDirectAddrs); len(b) != 0 {
		t.Fatalf("the machine addresses kept are still there: %s", b)
	}
	o.mu.Lock()
	o.ownerID, o.relayURL, o.trust, o.device, o.deviceCert, o.seen = ownerID, relay.URL, tr, device, dc, machineID
	o.mu.Unlock()

	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	defer cancel()
	c, err := o.relay(ctx)
	if err != nil {
		t.Fatalf("o.relay: %v", err)
	}
	call := func() {
		t.Helper()
		m, err := c.Machine(ctx, machineID)
		if err != nil {
			t.Fatalf("c.Machine: %v", err)
		}
		req, _ := http.NewRequestWithContext(ctx, "GET", "https://machine/ready", nil)
		res, err := m.HTTP().Do(req)
		if err != nil {
			t.Fatalf("a call on the machine: %v", err)
		}
		res.Body.Close()
	}
	call()
	if got := tunnels.Load(); got != 1 {
		t.Fatalf("relay tunnels = %d, want 1", got)
	}
	// The device's network changed: the relay still answers, and the
	// machine is still reached through it.
	dev.Reconnect()
	c.Forget(machineID)
	call()
	if got := tunnels.Load(); got != 2 {
		t.Fatalf("relay tunnels = %d, want 2", got)
	}
	time.Sleep(100 * time.Millisecond)
	if got := accepts.Load(); got != 0 {
		t.Fatalf("the device dialed the machine's network address %d times", got)
	}
}
