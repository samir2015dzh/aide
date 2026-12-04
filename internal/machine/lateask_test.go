package machine

import (
	"context"
	"testing"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/provider"
)

// A question the agent process of an ended turn asks (its event read
// before the turn ended, handled after) pauses no turn: the session stays
// idle, with no question waiting (工单 #239 S-L05).
func TestSL05LateQuestionOfAnEndedTurnPausesNothing(t *testing.T) {
	h := newHarness(t, DefaultLimits())
	id := h.start("ask Pick|Which one?|a,b")
	h.wait(id, sessionv1.SessionStatus_SESSION_STATUS_WAITING_INPUT)
	h.s.mu.Lock()
	l := h.s.live[id]
	h.s.mu.Unlock()
	l.mu.Lock()
	ps := l.sess
	l.mu.Unlock()
	if _, err := h.s.Interrupt(context.Background(), h.p, id); err != nil {
		t.Fatal(err)
	}
	h.wait(id, idle)
	h.s.ask(l, ps, &provider.Question{ID: "late", Items: []provider.QuestionItem{{ID: "q1", Header: "Again", Text: "Which one?", AllowOther: true}}})
	h.s.w.sync(writeOp{})
	l.mu.Lock()
	st, waiting := l.row.Status, len(l.questions)
	l.mu.Unlock()
	if st != idle || waiting != 0 {
		t.Fatalf("after a late question the session is %v with %d question(s) waiting:\n%s", st, waiting, h.dump(id))
	}
}
