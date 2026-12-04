package machine

import (
	"runtime"
	"strings"
	"testing"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

// running reports whether a goroutine is in fn.
func running(fn string) bool {
	buf := make([]byte, 1<<20)
	buf = buf[:runtime.Stack(buf, true)]
	for _, g := range strings.Split(string(buf), "\n\n") {
		if strings.Contains(g, fn) {
			return true
		}
	}
	return false
}

// The row a diff stat refresh stores is the session's as it is when
// stored, in order with its events: a copy taken before an event that
// changed the row is not stored after it, putting the stored row back
// (工单 #239 S-L06).
func TestSL06DiffStatStoresNoOlderRow(t *testing.T) {
	h := newHarness(t, DefaultLimits())
	id := h.start("write a.txt one\nsay 1")
	h.wait(id, idle)
	h.s.mu.Lock()
	l := h.s.live[id]
	h.s.refreshDiffStat(l) // held before it stores (it looks for the live session)
	waitFor(t, "the refresh to take its copy", func() bool {
		l.mu.Lock()
		defer l.mu.Unlock()
		return !l.statRunning
	})
	l.mu.Lock()
	l.row.Title = "newer"
	l.mu.Unlock()
	emitted := make(chan struct{})
	go func() {
		h.s.emit(l, &sessionv1.SessionEvent{Kind: &sessionv1.SessionEvent_Error{Error: &sessionv1.ErrorEvent{Message: "a change"}}})
		close(emitted)
	}()
	waitFor(t, "the event, or the refresh holding the event order", func() bool {
		select {
		case <-emitted:
			return true
		default:
			return running("(*Sessions).storeRow")
		}
	})
	h.s.mu.Unlock()
	<-emitted
	waitFor(t, "the refresh to end", func() bool { return !running("(*Sessions).refreshDiffStat") })
	h.s.w.sync(writeOp{})
	if r, err := h.n.st.Session(id); err != nil || r.Title != "newer" {
		t.Fatalf("stored title %q (%v), want the newer one", r.Title, err)
	}
}
