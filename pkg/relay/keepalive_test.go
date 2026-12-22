package relay

import (
	"io"
	"net"
	"sync/atomic"
	"testing"
	"time"

	"github.com/hashicorp/yamux"
)

// frozen holds back what it read while set, as a suspended process reads
// nothing (its kernel still takes the bytes in).
type frozen struct {
	net.Conn
	set atomic.Bool
}

func (f *frozen) Read(p []byte) (int, error) {
	n, err := f.Conn.Read(p)
	for f.set.Load() {
		time.Sleep(5 * time.Millisecond)
	}
	return n, err
}

// keptAlive connects a yamux client to a server kept alive with quiet, the
// client frozen for frozenFor, and reports whether the server's session
// is still open a while after it thawed. With busy, the client is heard
// from all along (it sends, on a link too busy for its answers to pings).
func keptAlive(t *testing.T, frozenFor, quiet time.Duration, busy bool) bool {
	l, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	defer l.Close()
	cfg := yamux.DefaultConfig()
	cfg.EnableKeepAlive = false
	cfg.ConnectionWriteTimeout = 100 * time.Millisecond
	cfg.LogOutput = io.Discard
	accepted := make(chan net.Conn, 1)
	go func() {
		c, _ := l.Accept()
		accepted <- c
	}()
	cc, err := net.Dial("tcp", l.Addr().String())
	if err != nil {
		t.Fatal(err)
	}
	f := &frozen{Conn: cc}
	client, err := yamux.Client(f, cfg)
	if err != nil {
		t.Fatal(err)
	}
	defer client.Close()
	heard := &heardConn{Conn: <-accepted}
	heard.at.Store(time.Now().UnixNano())
	server, err := yamux.Server(heard, cfg)
	if err != nil {
		t.Fatal(err)
	}
	defer server.Close()
	last := heard.last
	if busy {
		last = time.Now
	}
	go func() {
		if keepAlive(server, last, 20*time.Millisecond, quiet) {
			server.Close()
		}
	}()
	time.Sleep(100 * time.Millisecond)
	f.set.Store(true)
	time.Sleep(frozenFor)
	f.set.Store(false)
	time.Sleep(300 * time.Millisecond)
	return !server.IsClosed()
}

// A peer that says nothing for a while (the iPhone app suspended; a
// machine asleep or off the network) keeps its connection until quiet went
// by, and no longer. One whose answers to pings do not come, but that is
// still heard from, keeps it.
func TestKeepAlive(t *testing.T) {
	if !keptAlive(t, 500*time.Millisecond, 2*time.Second, false) {
		t.Error("closed after a pause shorter than quiet")
	}
	if keptAlive(t, 1500*time.Millisecond, 500*time.Millisecond, false) {
		t.Error("kept after a pause longer than quiet")
	}
	if !keptAlive(t, 1500*time.Millisecond, 500*time.Millisecond, true) {
		t.Error("closed a peer that was heard from all along")
	}
}
