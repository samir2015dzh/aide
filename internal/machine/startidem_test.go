package machine

import (
	"context"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/provider"
)

// Starts with one idempotency key that overlap (a client's retry after a
// timeout, while the first is still being made) make one session: the
// later ones wait for the first and get its session (工单 #239 S-03).
func TestS03OverlappingStartsWithOneKeyMakeOneSession(t *testing.T) {
	h := newHarness(t, DefaultLimits())
	// Held where the start checks the agent, between the key's check and
	// its store, until all four are there or a while passed.
	var in atomic.Int32
	all := make(chan struct{})
	info := h.s.info
	h.s.info = func(name string) provider.Info {
		if in.Add(1) == 4 {
			close(all)
		}
		select {
		case <-all:
		case <-time.After(500 * time.Millisecond):
		}
		return info(name)
	}
	var wg sync.WaitGroup
	ids := make([]string, 4)
	for i := range ids {
		wg.Add(1)
		go func() {
			defer wg.Done()
			sess, err := h.s.Start(context.Background(), h.p, &sessionv1.StartSessionRequest{ProjectId: "demo", Agent: "fake", Prompt: "say one", IdempotencyKey: "k"})
			if err != nil {
				t.Error(err)
				return
			}
			ids[i] = sess.SessionId
		}()
	}
	wg.Wait()
	for _, id := range ids[1:] {
		if id != ids[0] {
			t.Fatalf("one key, sessions %v", ids)
		}
	}
	h.wait(ids[0], idle)
	if n := h.rec.count(); n != 1 {
		t.Fatalf("%d agents started", n)
	}
}
