package machine

import (
	"strings"
	"testing"
	"time"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/memguard"
)

// An agent the memory guard stopped (工单 #249) is no unexplained crash: its
// turn ends with FAILURE_KIND_MEMORY_LIMIT and the guard's words, whether the
// process went first (Claude Code) or its request said so first (ACP agents,
// Codex), told once; stopped between turns, the session says so all the
// same; the next message goes on in a new process; and a room says it in
// words.
func TestMemoryGuardStop(t *testing.T) {
	h := newHarness(t, DefaultLimits())
	guardErrors := func(id string) int {
		n := 0
		for _, e := range h.events(id) {
			if e.GetError().GetFailure().GetKind() == sessionv1.FailureKind_FAILURE_KIND_MEMORY_LIMIT {
				n++
			}
		}
		return n
	}
	stoppedTurn := func(id string, status sessionv1.SessionStatus) {
		t.Helper()
		h.wait(id, status)
		f := h.lastTurn(id).Failure
		if f.GetKind() != sessionv1.FailureKind_FAILURE_KIND_MEMORY_LIMIT || !strings.Contains(f.Message, memguard.Stopped) || f.Retryable ||
			!strings.Contains(f.Hint, "memory guard") {
			t.Fatalf("the stopped turn's failure: %v", f)
		}
		time.Sleep(100 * time.Millisecond) // the process's end, after the turn's
		if n := guardErrors(id); n != 0 {
			t.Fatalf("said %d more times besides the turn:\n%s", n, h.dump(id))
		}
	}

	id := h.start("say one\noom")
	stoppedTurn(id, crashed)
	told := h.start("say one\noom-told")
	stoppedTurn(told, idle) // as any turn that ended on an error

	h.send(id, "say two\noom-idle 100ms")
	h.wait(id, idle)
	h.waitFor(id, "the guard's stop between turns", func(e *sessionv1.SessionEvent) bool {
		return e.GetError().GetFailure().GetKind() == sessionv1.FailureKind_FAILURE_KIND_MEMORY_LIMIT
	})
	h.send(id, "say three")
	h.wait(id, idle)
	if r := h.lastTurn(id); r.Failure != nil || !strings.Contains(r.Result, "three") {
		t.Fatalf("the turn after: %v", r)
	}
	if n := guardErrors(id); n != 1 {
		t.Fatalf("the stop between turns said %d times", n)
	}

	if w := turnFailureWords(&sessionv1.Failure{Kind: sessionv1.FailureKind_FAILURE_KIND_MEMORY_LIMIT}); !strings.Contains(w, "内存护栏") {
		t.Fatalf("in a room: %q", w)
	}
}
