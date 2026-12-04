package machine

import (
	"strings"
	"sync/atomic"
	"testing"
)

// Two starts of the turns waiting messages from other askers wait for (as
// Recover and the status it sets each begin one) start one asker's turn:
// the second finds it queued, and each asker's message has a turn of its
// own (工单 #239 S-L04).
func TestSL04TwoStartsOfWaitingTurnsKeepAskersApart(t *testing.T) {
	h := newHarness(t, DefaultLimits())
	id := h.start("say one")
	h.wait(id, idle)
	h.stopProcess(id) // as after a restart: the next turn starts an agent process
	h.s.mu.Lock()
	l := h.s.live[id]
	h.s.mu.Unlock()
	l.mu.Lock()
	l.asked = []message{{text: "say from a", by: "c_a"}, {text: "say from b", by: "c_b"}}
	l.mu.Unlock()
	var again atomic.Bool
	h.s.queued = func() {
		if again.CompareAndSwap(false, true) {
			h.s.startAsked(l)
		}
	}
	h.mark[id] = len(h.events(id))
	h.s.startAsked(l)
	h.s.queued = nil
	waitFor(t, "the waiting messages' turns", func() bool {
		l.mu.Lock()
		waiting := len(l.asked)
		l.mu.Unlock()
		return waiting == 0 && h.count(id, turnCompleted) >= 2 && statusOf(t, h.n, id) == idle
	})
	h.s.w.sync(writeOp{})
	for _, e := range h.events(id) {
		if u := e.GetUserMessage(); u != nil && strings.Contains(u.Text, "from a") && strings.Contains(u.Text, "from b") {
			t.Fatalf("two askers' messages in one turn:\n%s", h.dump(id))
		}
	}
	if n := h.count(id, turnCompleted); n != 3 {
		t.Fatalf("%d turns completed:\n%s", n, h.dump(id))
	}
}
