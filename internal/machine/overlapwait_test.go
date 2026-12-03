package machine

import (
	"context"
	"testing"
	"time"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/provider"
)

// Questions waiting at the same time take the turn's time once: the turn
// counts the time no question waited, not each question's wait added up
// (工单 #239 S-L11).
func TestSL11OverlappingQuestionsShiftTheTurnOnce(t *testing.T) {
	h := newHarness(t, DefaultLimits())
	id := h.start("ask Pick|Which one?|a,b")
	h.wait(id, sessionv1.SessionStatus_SESSION_STATUS_WAITING_INPUT)
	h.s.mu.Lock()
	l := h.s.live[id]
	h.s.mu.Unlock()
	l.mu.Lock()
	ps := l.sess
	l.mu.Unlock()
	h.s.ask(l, ps, &provider.Question{ID: "second", Items: []provider.QuestionItem{{ID: "q2", Header: "Also", Text: "And?", AllowOther: true}}})
	now := time.Now()
	l.mu.Lock()
	if len(l.questions) != 2 {
		l.mu.Unlock()
		t.Fatalf("%d questions waiting", len(l.questions))
	}
	// The first has waited ten seconds, the second (asked meanwhile) five.
	l.questions[0].since = now.Add(-10 * time.Second)
	l.questions[1].since = now.Add(-5 * time.Second)
	started := l.turnStarted
	ids := []string{l.questions[1].q.QuestionId, l.questions[0].q.QuestionId}
	l.mu.Unlock()
	for _, q := range ids {
		if _, err := h.s.AnswerQuestion(context.Background(), &Principal{Kind: PrincipalOwner}, &sessionv1.AnswerQuestionRequest{SessionId: id, QuestionId: q, Decline: true}); err != nil {
			t.Fatal(err)
		}
	}
	l.mu.Lock()
	shift := l.turnStarted.Sub(started)
	l.mu.Unlock()
	if shift < 10*time.Second || shift > 12*time.Second {
		t.Fatalf("the turn's start moved %v for ten seconds of questions", shift)
	}
}
