package machine

import (
	"context"
	"os"
	"path/filepath"
	"strings"
	"testing"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

// 工单 #201 (新样本补记): Antigravity's backend that loses the conversation mid-turn has its agent give the error as
// its reply and end the turn as done. Aide fails such a turn, as a provider error (one-click retry), with the
// backend's words and how far the turn had got; a turn that said and did nothing fails too. A reply is a reply, and
// the conversation goes on after a failed turn.
func TestAntigravityBackendErrorFailsTheTurn(t *testing.T) {
	h, home := accountWorld(t)
	os.MkdirAll(filepath.Join(home, "antigravity-acp"), 0o700)
	os.WriteFile(filepath.Join(home, "antigravity-acp", "settings.json"), []byte(`{"auth":{"type":"oauth-personal"}}`), 0o600)
	failure := func(id string) *sessionv1.Failure {
		t.Helper()
		var f *sessionv1.Failure
		waitFor(t, "the turn ended", func() bool {
			s, err := h.s.Get(h.p, id)
			if err != nil || (s.Status != sessionv1.SessionStatus_SESSION_STATUS_IDLE && s.Status != sessionv1.SessionStatus_SESSION_STATUS_CRASHED) ||
				s.GetProgress().GetTurnCount() == 0 {
				return false
			}
			f = s.GetProgress().GetLastFailure()
			return true
		})
		return f
	}

	broke := h.startAntigravity("write one.txt hello\nwrite two.txt hello\nsay Requested entity was not found.")
	f := failure(broke)
	if f.GetKind() != sessionv1.FailureKind_FAILURE_KIND_PROVIDER_ERROR || !strings.Contains(f.GetMessage(), `"Requested entity was not found."`) ||
		!strings.Contains(f.GetMessage(), "after 2 tool call(s), the last: Write two.txt") {
		t.Fatalf("a turn its backend broke off: %+v", f)
	}
	// Retried with a message, it goes on in the same conversation and answers.
	if _, err := h.s.Send(context.Background(), h.p, broke, "say back again", nil); err != nil {
		t.Fatal(err)
	}
	// Its reply comes before the turn ends, which is when the failure goes: both, in one wait.
	waitFor(t, "the retried turn answered and ended without a failure", func() bool {
		all := h.saidAll(broke)
		s, err := h.s.Get(h.p, broke)
		return len(all) > 0 && all[len(all)-1] == "back again" && err == nil &&
			s.Status == sessionv1.SessionStatus_SESSION_STATUS_IDLE && s.GetProgress().GetLastFailure() == nil
	})

	if f := failure(h.startAntigravity("nothing here")); f.GetKind() != sessionv1.FailureKind_FAILURE_KIND_PROVIDER_ERROR ||
		!strings.Contains(f.GetMessage(), "without a reply or any action") {
		t.Fatalf("a turn that said and did nothing: %+v", f)
	}
	if f := failure(h.startAntigravity("say The entity you asked about was not found in the docs.")); f != nil {
		t.Fatalf("a reply that only mentions it: %+v", f)
	}
}
