package machine

import (
	"context"
	"sync/atomic"
	"testing"
	"time"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/provider"
)

// A turn that went on by itself after a rate limit and is interrupted
// while its retry waits to start (queued) or starts (preparing) ends as
// any interrupted turn does: with its TurnCompleted, counted, and no
// longer in progress (工单 #239 S-04).
func TestS04InterruptedRetryEndsTheTurn(t *testing.T) {
	for _, at := range []sessionv1.SessionStatus{sessionv1.SessionStatus_SESSION_STATUS_QUEUED, sessionv1.SessionStatus_SESSION_STATUS_PREPARING} {
		t.Run(at.String(), func(t *testing.T) {
			p := &startTrouble{}
			h := newHarnessWith(t, retryLimits(300*time.Millisecond), map[string]provider.Provider{"flaky": p})
			var low atomic.Bool
			h.s.memoryLow = func() (bool, string) { return low.Load(), "test" }
			id := h.startAgent("flaky", "fail-times 1 "+capacity)
			h.waitRetry(id)
			if at == sessionv1.SessionStatus_SESSION_STATUS_QUEUED {
				low.Store(true) // the retry waits queued
			} else {
				p.set(0, nil, true) // the retry's agent never comes up
			}
			waitFor(t, at.String(), func() bool { return h.lastStatus(id) == at })
			if _, err := h.s.Interrupt(context.Background(), h.p, id); err != nil {
				t.Fatal(err)
			}
			sess := h.wait(id, idle)
			tc := h.lastTurn(id)
			if tc.Turn != 1 || tc.Failure.GetKind() != sessionv1.FailureKind_FAILURE_KIND_INTERRUPTED || h.count(id, turnCompleted) != 1 {
				t.Fatalf("turn: %v\n%s", tc, h.dump(id))
			}
			if sess.Progress.TurnStartedAt != nil || sess.Progress.TurnCount != 1 {
				t.Fatalf("progress: %v", sess.Progress)
			}
			low.Store(false)
			p.set(0, nil, false)
			h.send(id, "say next")
			h.wait(id, idle)
			if tc := h.lastTurn(id); tc.IsError || tc.Turn != 2 || tc.Result != "next" {
				t.Fatalf("next turn: %v\n%s", tc, h.dump(id))
			}
		})
	}
}
