package machine

import (
	"context"
	"strings"
	"sync/atomic"
	"testing"
	"time"
)

// A message that joins a turn being restarted (the one that starts its
// retry after a rate limit, or one that comes while the retry waits to
// start) is recorded in that turn, before an interrupt that comes right
// then ends it (工单 #239 7.1, the order of emitUser in startRetry and in
// take's QUEUED branch).
func TestRestartJoinedMessageRecordedBeforeTheInterrupt239(t *testing.T) {
	for _, how := range []string{"retry", "queued"} {
		t.Run(how, func(t *testing.T) {
			h := newHarness(t, retryLimits(time.Hour))
			id := h.start("fail-times 1 " + capacity)
			h.waitRetry(id)
			h.s.mu.Lock()
			l := h.s.live[id]
			h.s.mu.Unlock()
			var fired atomic.Bool
			interrupt := func() {
				if !fired.CompareAndSwap(false, true) {
					return
				}
				if _, err := h.s.Interrupt(context.Background(), h.p, id); err != nil {
					t.Error(err)
				}
				waitFor(t, "the interrupt to end the turn", func() bool {
					l.mu.Lock()
					defer l.mu.Unlock()
					return l.row.Status == idle
				})
			}
			text := "say two"
			if how == "retry" {
				h.s.queued = interrupt
			} else {
				text = "say three"
				h.s.joining = interrupt
				var sent atomic.Bool
				h.s.queued = func() { // the retry is queued: a message joins it
					if sent.CompareAndSwap(false, true) {
						if _, err := h.s.Send(context.Background(), h.p, id, text, nil); err != nil {
							t.Error(err)
						}
					}
				}
			}
			h.send(id, "say two") // it starts the retry now
			if !fired.Load() {
				t.Fatal("the interrupt never came")
			}
			h.wait(id, idle)
			h.s.w.sync(writeOp{})
			msg, done := -1, -1
			for _, e := range h.events(id) {
				if m := e.GetUserMessage(); m != nil && strings.Contains(m.Text, text) {
					msg = int(e.Seq)
				}
				if e.GetTurnCompleted() != nil && done < 0 {
					done = int(e.Seq)
				}
			}
			if msg < 0 || done < 0 || msg > done {
				t.Fatalf("%q recorded at %d, the interrupted turn completed at %d:\n%s", text, msg, done, h.dump(id))
			}
			if n := h.count(id, turnCompleted); n != 1 {
				t.Fatalf("%d turns completed:\n%s", n, h.dump(id))
			}
		})
	}
}
