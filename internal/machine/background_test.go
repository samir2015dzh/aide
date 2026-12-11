package machine

import (
	"slices"
	"strings"
	"testing"
	"time"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

// 工单 #276: work the agent left running in the background keeps its idle
// process past IdleProcessTTL and shows on the session; when it ends, the
// turn the agent begins by itself is a turn (running, then idle, its result
// the session's), said to be woken by what ended.
func TestBackgroundWorkWakesTheSession(t *testing.T) {
	lim := DefaultLimits()
	lim.IdleProcessTTL = 50 * time.Millisecond
	h := newHarness(t, lim)
	id := h.start("say set the check up\nbackground 800ms verify at 21:00")
	s := h.wait(id, idle)
	if got := s.BackgroundTasks; !slices.Equal(got, []string{"verify at 21:00"}) {
		t.Fatalf("background tasks: %q", got)
	}
	time.Sleep(300 * time.Millisecond) // past IdleProcessTTL
	if !h.agentRunning(id) {
		t.Fatal("the idle process was let go with work running in the background")
	}

	h.waitFor(id, "the turn it began by itself", func(e *sessionv1.SessionEvent) bool { return e.GetTurnStarted().GetWoken() })
	h.waitFor(id, "the woken turn's end", func(e *sessionv1.SessionEvent) bool { return e.GetTurnCompleted().GetTurn() == 2 })
	tc := h.lastTurn(id)
	if tc.Turn != 2 || tc.Result != "woke: verify at 21:00" || tc.IsError {
		t.Fatalf("woken turn: %v\n%s", tc, h.dump(id))
	}
	var ts *sessionv1.TurnStarted
	var statuses []sessionv1.SessionStatus
	for _, e := range h.events(id) {
		if x := e.GetTurnStarted(); x != nil && x.Woken {
			ts = x
		}
		if x := e.GetStatus(); x != nil {
			statuses = append(statuses, x.Status)
		}
	}
	if ts.Turn != 2 || !strings.Contains(ts.WokenBy, "verify at 21:00 completed") {
		t.Fatalf("woken turn started: %v", ts)
	}
	if n := len(statuses); n < 2 || statuses[n-2] != sessionv1.SessionStatus_SESSION_STATUS_RUNNING || statuses[n-1] != idle {
		t.Fatalf("statuses: %v (the woken turn runs, then the session is idle)", statuses)
	}
	if got := h.wait(id, idle).BackgroundTasks; len(got) != 0 {
		t.Fatalf("background tasks after it ended: %q", got)
	}

	// The next message is the next turn.
	h.send(id, "say next")
	h.wait(id, idle)
	if tc := h.lastTurn(id); tc.Turn != 3 || tc.Result != "next" {
		t.Fatalf("next turn: %v", tc)
	}
}

// Work still running when the idle process is let go at last stops with
// it: the session says so, and lists it no more.
func TestBackgroundWorkStoppedWithTheProcess(t *testing.T) {
	lim := DefaultLimits()
	lim.IdleProcessTTL, lim.BackgroundProcessTTL = 50*time.Millisecond, 300*time.Millisecond
	h := newHarness(t, lim)
	id := h.start("say set the check up\nbackground 1h verify at 21:00")
	h.wait(id, idle)
	h.waitFor(id, "work stopped with the process", func(e *sessionv1.SessionEvent) bool { return e.GetBackgroundStopped() != nil })
	var bs *sessionv1.BackgroundStopped
	for _, e := range h.events(id) {
		if x := e.GetBackgroundStopped(); x != nil {
			bs = x
		}
	}
	if !slices.Equal(bs.Tasks, []string{"verify at 21:00"}) || bs.Reason != "idle" {
		t.Fatalf("stopped: %v", bs)
	}
	if h.agentRunning(id) {
		t.Fatal("kept past BackgroundProcessTTL")
	}
	s, err := h.s.Get(h.p, id)
	if err != nil {
		t.Fatal(err)
	}
	if len(s.BackgroundTasks) != 0 || s.Status != idle {
		t.Fatalf("after: %q, %v", s.BackgroundTasks, s.Status)
	}
}
