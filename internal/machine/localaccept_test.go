package machine

import (
	"context"
	"errors"
	"io"
	"log/slog"
	"net"
	"sync/atomic"
	"testing"
	"time"
)

// flakyListener fails to take a connection a few times, then waits until
// it is closed.
type flakyListener struct {
	fails  int32
	calls  atomic.Int32
	closed chan struct{}
}

func (l *flakyListener) Accept() (net.Conn, error) {
	if l.calls.Add(1) <= l.fails {
		return nil, errors.New("accept: too many open files")
	}
	<-l.closed
	return nil, net.ErrClosed
}
func (l *flakyListener) Close() error   { close(l.closed); return nil }
func (l *flakyListener) Addr() net.Addr { return &net.UnixAddr{Name: "flaky", Net: "unix"} }

// 工单 #297 #21: the local door takes connections again after an error
// taking one, and ends once it is closed.
func TestLocalDoorOutlivesAcceptErrors(t *testing.T) {
	n := &Machine{log: slog.New(slog.NewTextHandler(io.Discard, nil))}
	ln := &flakyListener{fails: 3, closed: make(chan struct{})}
	ctx, cancel := context.WithCancel(context.Background())
	done := make(chan struct{})
	go func() { n.acceptLocal(ctx, ln); close(done) }()
	for deadline := time.Now().Add(5 * time.Second); ln.calls.Load() <= ln.fails; time.Sleep(5 * time.Millisecond) {
		select {
		case <-done:
			t.Fatalf("the door closed after %d errors", ln.calls.Load())
		default:
		}
		if time.Now().After(deadline) {
			t.Fatalf("%d tries", ln.calls.Load())
		}
	}
	cancel()
	ln.Close()
	select {
	case <-done:
	case <-time.After(5 * time.Second):
		t.Fatal("the door did not end with its listener")
	}
}
