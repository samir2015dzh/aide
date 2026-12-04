package machine

import (
	"context"
	"testing"
	"time"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/provider"
)

// A message that comes as a turn paused on a question is being stopped
// answers nothing: the question goes with the turn, and the message is
// not taken as its answer, nor kept spinning once the questions are gone
// (工单 #239 S-L02).
func TestSL02MessageAsAPausedTurnEndsIsNoAnswer(t *testing.T) {
	for _, when := range []string{"stopping", "questions dropped"} {
		t.Run(when, func(t *testing.T) {
			h := newHarness(t, DefaultLimits())
			id := h.start("ask Pick|Which one?|a,b")
			h.wait(id, sessionv1.SessionStatus_SESSION_STATUS_WAITING_INPUT)
			h.s.mu.Lock()
			l := h.s.live[id]
			h.s.mu.Unlock()
			// As stopTurn leaves it, before its finishTurn runs.
			l.mu.Lock()
			l.finishing = true
			l.mu.Unlock()
			if when == "questions dropped" { // finishTurn's first step
				h.s.dropQuestions(l)
			}
			f := &provider.Failure{Kind: sessionv1.FailureKind_FAILURE_KIND_INTERRUPTED, Message: "interrupted"}
			finish := func() {
				h.s.finishTurn(l, provider.Event{Kind: provider.EventTurnCompleted, IsError: true, Text: f.Message, Failure: f}, idle)
			}
			sent := make(chan error, 1)
			ctx, cancel := context.WithTimeout(context.Background(), time.Second)
			defer cancel()
			go func() {
				_, err := h.s.Send(ctx, h.p, id, "a", nil)
				sent <- err
			}()
			select {
			case <-sent:
			case <-time.After(5 * time.Second):
				finish()
				<-sent
				t.Fatal("the message spun on a turn with no question left, past its caller's deadline")
			}
			h.s.w.sync(writeOp{})
			for _, e := range h.events(id) {
				if r := e.GetQuestionResolved(); r != nil && r.Resolution == sessionv1.QuestionResolution_QUESTION_RESOLUTION_ANSWERED {
					t.Fatalf("the message answered the question of a turn being stopped:\n%s", h.dump(id))
				}
			}
			finish()
			h.wait(id, idle)
		})
	}
}
