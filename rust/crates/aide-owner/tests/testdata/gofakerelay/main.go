// Command gofakerelay is a relay that answers as a test asks, for
// aide-owner's concurrency tests (src/concurrency239.rs, as Go's
// internal/owner concurrency239_test.go's fakeRelay): it prints its URL
// ({"url"}) on stdout, then answers one JSON case a line on stdin with one
// JSON answer a line.
//
// Cases ({"op": ...}):
//
//   - mode {mode}: how the next connections are answered: 0 admits the
//     device and keeps the connection, 1 answers 503 (a relay down behind
//     its proxy), 2 never answers, 3 admits the device, then drops the
//     connection at once.
//   - gate: admitting (mode 0) waits until open, from here on.
//   - open: the connections waiting at the gate go on.
//   - dials: {dials}, the connections asked for so far.
//   - arrived: once a connection was asked for: {dials}.
package main

import (
	"bufio"
	"context"
	"encoding/json"
	"fmt"
	"net"
	"net/http"
	"net/http/httptest"
	"os"
	"sync"
	"sync/atomic"
	"time"

	"github.com/coder/websocket"
	"github.com/hashicorp/yamux"

	relayv1 "github.com/samir2015dzh/aide/gen/go/aide/relay/v1"
	"github.com/samir2015dzh/aide/pkg/transport"
)

const (
	relayAccept = iota
	relayUnavailable
	relayHang
	relayCut
)

type bufNetConn struct {
	net.Conn
	r *bufio.Reader
}

func (c bufNetConn) Read(p []byte) (int, error) { return c.r.Read(p) }

type fakeRelay struct {
	mode  atomic.Int32
	dials atomic.Int32
	mu    sync.Mutex
	gate  chan struct{} // nil: no gate
	done  context.Context
}

func (f *fakeRelay) gateNow() chan struct{} {
	f.mu.Lock()
	defer f.mu.Unlock()
	return f.gate
}

func (f *fakeRelay) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	f.dials.Add(1)
	mode := f.mode.Load()
	switch mode {
	case relayUnavailable:
		w.WriteHeader(http.StatusServiceUnavailable)
		return
	case relayHang:
		select {
		case <-r.Context().Done():
		case <-f.done.Done():
		}
		return
	}
	if g := f.gateNow(); g != nil && mode == relayAccept {
		select {
		case <-g:
		case <-f.done.Done():
			return
		}
	}
	ws, err := websocket.Accept(w, r, &websocket.AcceptOptions{Subprotocols: []string{"aide.v1"}})
	if err != nil {
		return
	}
	conn := transport.NetConnFromWS(ws)
	defer conn.Close()
	if err := transport.WriteFrame(conn, &relayv1.Challenge{Nonce: make([]byte, 32), RelayId: "r"}); err != nil {
		return
	}
	br := bufio.NewReader(conn)
	var hello relayv1.Hello
	if err := transport.ReadFrame(br, &hello); err != nil {
		return
	}
	if err := transport.WriteFrame(conn, &relayv1.HelloResult{Ok: true}); err != nil {
		return
	}
	if mode == relayCut {
		return
	}
	sess, err := yamux.Server(bufNetConn{conn, br}, transport.YamuxConfig())
	if err != nil {
		return
	}
	select {
	case <-sess.CloseChan():
	case <-f.done.Done():
		sess.Close()
	}
}

func main() {
	ctx, cancel := context.WithCancel(context.Background())
	f := &fakeRelay{done: ctx}
	srv := httptest.NewServer(f)
	out := json.NewEncoder(os.Stdout)
	if err := out.Encode(map[string]string{"url": srv.URL}); err != nil {
		os.Exit(1)
	}
	in := bufio.NewScanner(os.Stdin)
	for in.Scan() {
		var c struct {
			Op   string `json:"op"`
			Mode int32  `json:"mode"`
		}
		ans := map[string]any{}
		if err := json.Unmarshal(in.Bytes(), &c); err != nil {
			ans["err"] = err.Error()
		}
		switch c.Op {
		case "mode":
			f.mode.Store(c.Mode)
		case "gate":
			f.mu.Lock()
			f.gate = make(chan struct{})
			f.mu.Unlock()
		case "open":
			f.mu.Lock()
			if f.gate != nil {
				close(f.gate)
			}
			f.mu.Unlock()
		case "dials":
		case "arrived":
			for f.dials.Load() == 0 {
				time.Sleep(5 * time.Millisecond)
			}
		default:
			ans["err"] = fmt.Sprintf("unknown op %q", c.Op)
		}
		ans["dials"] = f.dials.Load()
		if err := out.Encode(ans); err != nil {
			break
		}
	}
	cancel()
	srv.CloseClientConnections()
	srv.Close()
}
