package peer

import (
	"bufio"
	"context"
	"net/http"
	"net/http/httptest"
	"runtime"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"github.com/coder/websocket"
	"github.com/hashicorp/yamux"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	relayv1 "github.com/samir2015dzh/aide/gen/go/aide/relay/v1"
	"github.com/samir2015dzh/aide/pkg/identity"
	"github.com/samir2015dzh/aide/pkg/transport"
)

// #239 O-L02: dialing the relay again (its connection was lost) does not
// hold the client's lock: Close, which the owner calls holding its own
// lock, returns at once while a dial to a relay that does not answer goes on.
func TestOL02CloseDoesNotWaitForADial(t *testing.T) {
	var dials atomic.Int32
	arrived := make(chan struct{}, 8)
	release := make(chan struct{})
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		arrived <- struct{}{}
		if dials.Add(1) > 1 { // the relay stopped answering
			select {
			case <-release:
			case <-r.Context().Done():
			}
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
		sess, err := yamux.Server(bufConn{conn, br}, transport.YamuxConfig())
		if err != nil {
			return
		}
		select {
		case <-sess.CloseChan():
		case <-release:
		}
	}))
	t.Cleanup(srv.Close)
	t.Cleanup(func() { close(release) })
	key, _ := identity.GenerateKey()
	d := &Dialer{RelayURL: srv.URL, Role: relayv1.Role_ROLE_CLIENT, Key: key,
		Credentials: func() *identityv1.Credentials { return &identityv1.Credentials{} }}
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	defer cancel()
	c, err := d.Connect(ctx)
	if err != nil {
		t.Fatal(err)
	}
	<-arrived
	c.Drop()
	<-c.Done()
	go c.Control() // dials again, and waits
	<-arrived
	closed := make(chan struct{})
	go func() {
		defer close(closed)
		c.Close()
	}()
	select {
	case <-closed:
	case <-time.After(2 * time.Second):
		t.Fatal("Close waits for the dial under way")
	}
}

// #239 O-L02, again: with the dial outside the lock, calls that find the
// relay connection lost while another call is dialing it wait for that
// dial instead of each dialing one of their own (pkg/mcpgw counts them).
func TestOL02CallsShareTheDialUnderWay(t *testing.T) {
	var dials atomic.Int32
	arrived := make(chan int32, 8)
	gate := make(chan struct{}) // holds the second dial
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		n := dials.Add(1)
		arrived <- n
		if n == 2 {
			select {
			case <-gate:
			case <-r.Context().Done():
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
		sess, err := yamux.Server(bufConn{conn, br}, transport.YamuxConfig())
		if err != nil {
			return
		}
		<-sess.CloseChan()
	}))
	t.Cleanup(srv.Close)
	key, _ := identity.GenerateKey()
	d := &Dialer{RelayURL: srv.URL, Role: relayv1.Role_ROLE_CLIENT, Key: key,
		Credentials: func() *identityv1.Credentials { return &identityv1.Credentials{} }}
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	defer cancel()
	c, err := d.Connect(ctx)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { c.Close() })
	<-arrived
	c.Drop()
	<-c.Done()

	type result struct {
		conn *transport.RelayConn
		err  error
	}
	first, second := make(chan result, 1), make(chan result, 1)
	go func() { conn, err := c.relay(ctx); first <- result{conn, err} }()
	<-arrived // the first call's dial, held by the relay
	go func() { conn, err := c.relay(ctx); second <- result{conn, err} }()
	// The second call either dials too (the relay sees it) or waits for the
	// first call's dial (its goroutine blocks in relay itself).
	for !waitingInRelay(1) {
		select {
		case n := <-arrived:
			close(gate)
			t.Fatalf("the second call dialed the relay as well (dial %d)", n)
		case <-time.After(time.Millisecond):
		}
	}
	close(gate)
	r1, r2 := <-first, <-second
	if r1.err != nil || r2.err != nil {
		t.Fatalf("the calls: %v, %v", r1.err, r2.err)
	}
	if r1.conn != r2.conn || c.conn.Load() != r1.conn {
		t.Fatal("the calls did not end on the same connection")
	}
	if n := dials.Load(); n != 2 {
		t.Fatalf("%d relay dials, want 2", n)
	}
}

// waitingInRelay reports whether n goroutines are blocked in Client.relay
// itself (in its own select or channel wait, not in a dial it makes).
func waitingInRelay(n int) bool {
	buf := make([]byte, 1<<20)
	buf = buf[:runtime.Stack(buf, true)]
	got := 0
	for _, g := range strings.Split(string(buf), "\n\n") {
		lines := strings.Split(g, "\n")
		if len(lines) < 2 {
			continue
		}
		if (strings.Contains(lines[0], "[select") || strings.Contains(lines[0], "[chan receive")) &&
			strings.Contains(lines[1], "peer.(*Client).relay(") {
			got++
		}
	}
	return got >= n
}
