package machine

import (
	"context"
	"sync/atomic"
	"testing"
	"time"
)

// An interrupt that comes as a turn is queued to start again (its retry
// after a rate limit, or its re-run in a fresh agent session) stops it:
// the turn ends once, interrupted, and does not run again over the
// interrupt (工单 #239 S-L03, the same gap in startRetry and restartFresh).
func TestSL03InterruptAsATurnIsRequeuedStopsIt(t *testing.T) {
	for _, how := range []string{"retry", "fresh"} {
		t.Run(how, func(t *testing.T) {
			h := newHarness(t, retryLimits(time.Hour))
			var id string
			var calls atomic.Int32
			fireAt := int32(1)
			if how == "retry" {
				id = h.start("fail-times 1 " + capacity)
				h.waitRetry(id)
			} else {
				id = h.start("say one")
				h.wait(id, idle)
				h.stopProcess(id)
				fireAt = 2 // after the message queues its turn, as the resume is refused
			}
			h.s.mu.Lock()
			l := h.s.live[id]
			h.s.mu.Unlock()
			starts := h.rec.count()
			h.s.queued = func() {
				if calls.Add(1) != fireAt {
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
			if how == "retry" {
				h.send(id, "say two") // it starts the retry now
			} else {
				h.send(id, "refuse-resume\nsay resumed")
			}
			waitFor(t, "the interrupt and the requeue past it", func() bool {
				return calls.Load() >= fireAt && !running("(*Sessions).restartFresh") && !running("(*Sessions).startRetry")
			})
			h.wait(id, idle)
			h.s.w.sync(writeOp{})
			ran := h.rec.count() - starts
			want := 0 // the retry never starts
			if how == "fresh" {
				want = 1 // the start whose resume was refused
			}
			if n := h.count(id, turnCompleted); ran != want || h.lastStatus(id) != idle || n != map[string]int{"retry": 1, "fresh": 2}[how] {
				t.Fatalf("%d starts after the interrupt's turn, %d turns completed, last status %v:\n%s", ran, n, h.lastStatus(id), h.dump(id))
			}
		})
	}
}

// An interrupt as dispatch takes a requeued turn to start (it found it
// queued, and made it preparing) stops it before an agent starts: the turn
// ends once, interrupted, and no empty turn runs over it. Before the
// status changed under the lock of the check, an interrupt in between found
// the turn still queued, dropped what it was to run and ended it, and the
// start went on with nothing (TestSL03InterruptAsATurnIsRequeuedStopsIt's
// intermittent "2 starts, 3 turns completed").
func TestInterruptAsDispatchStartsARequeuedTurnStopsIt(t *testing.T) {
	for _, how := range []string{"retry", "fresh"} {
		t.Run(how, func(t *testing.T) {
			h := newHarness(t, retryLimits(time.Hour))
			var id string
			if how == "retry" {
				id = h.start("fail-times 1 " + capacity)
				h.waitRetry(id)
			} else {
				id = h.start("say one")
				h.wait(id, idle)
				h.stopProcess(id)
			}
			starts := h.rec.count()
			var calls atomic.Int32
			fireAt := int32(1)
			if how == "fresh" {
				fireAt = 2 // the message's start is the first, its fresh re-run the second
			}
			h.s.preparing = func(sid string) {
				if sid != id || calls.Add(1) != fireAt {
					return
				}
				// dispatch holds its lock here: the interrupt only marks
				// the start stopped, and prepare ends it.
				if _, err := h.s.Interrupt(context.Background(), h.p, id); err != nil {
					t.Error(err)
				}
			}
			if how == "retry" {
				h.send(id, "say two")
			} else {
				h.send(id, "refuse-resume\nsay resumed")
			}
			waitFor(t, "the interrupt as the requeued turn starts", func() bool {
				return calls.Load() >= fireAt
			})
			h.wait(id, idle)
			waitFor(t, "the start to end", func() bool {
				return !running("(*Sessions).prepare")
			})
			h.s.w.sync(writeOp{})
			ran := h.rec.count() - starts
			want := map[string]int{"retry": 0, "fresh": 1}[how]
			if n := h.count(id, turnCompleted); ran != want || h.lastStatus(id) != idle || n != map[string]int{"retry": 1, "fresh": 2}[how] {
				t.Fatalf("%d starts after the interrupt's turn, %d turns completed, last status %v:\n%s", ran, n, h.lastStatus(id), h.dump(id))
			}
		})
	}
}
