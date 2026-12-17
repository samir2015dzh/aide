package e2e

import (
	"path/filepath"
	"testing"
	"time"

	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
)

// TestACPQuotaExceededResetTime (工单 #292, for #293): an ACP agent that
// refuses a turn with ACP's -32003 (Quota exceeded), as claude-agent-acp
// and codex-acp do, fails it as a used-up quota, and the reset time its
// error data names reaches the session's failure as retry_after_seconds;
// one that names none is a quota failure still, without it.
func TestACPQuotaExceededResetTime(t *testing.T) {
	if testing.Short() {
		t.Skip("e2e")
	}
	fake := filepath.Join(binaries(t), "fakeacp"+exe)
	w := newOwnerMac(t, []string{"AIDE_GEMINI_BIN=" + fake, "FAKE_ACP_STATE=" + t.TempDir()}, &localv1.GrantSpec{Agents: []string{"gemini"}})
	s, r := w.startSession(time.Minute, "--agent", "gemini", "--wait", "--prompt", "quota 2h You have used up the 5-hour limit")
	if s.LastFailure == nil || s.LastFailure.Kind != "quota" || s.LastFailure.RetryAfter < 7140 || s.LastFailure.RetryAfter > 7201 {
		t.Fatalf("quota with a reset time: %+v %+v\n%s", s, s.LastFailure, r.stdout+r.stderr)
	}
	s, r = w.startSession(time.Minute, "--agent", "gemini", "--wait", "--prompt", "quota - Quota exceeded")
	if s.LastFailure == nil || s.LastFailure.Kind != "quota" || s.LastFailure.RetryAfter != 0 {
		t.Fatalf("quota without one: %+v %+v\n%s", s, s.LastFailure, r.stdout+r.stderr)
	}
}
