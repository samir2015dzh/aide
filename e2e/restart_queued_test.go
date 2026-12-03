package e2e

import (
	"strings"
	"testing"
	"time"

	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
)

// A session queued behind another (--max-sessions 1) when aided restarts
// keeps its first prompt: after the restart it starts and runs it, instead
// of ending crashed with the prompt gone (工单 #239 S-02).
func TestRestartKeepsQueuedPrompt(t *testing.T) {
	w := newOwnerMac(t, []string{"AIDE_FAKE_PROVIDERS=1"}, &localv1.GrantSpec{}, "--max-sessions", "1")
	busy, r := w.startSession(time.Minute, "--agent", "codex", "--prompt", "say busy\nsleep 60s")
	if r.code != 0 {
		t.Fatalf("start: %+v", r)
	}
	eventually(t, 30*time.Second, "the first session running", func() bool { return w.get(busy.SessionID).Status == "running" })
	queued, r := w.startSession(time.Minute, "--agent", "codex", "--prompt", "say kept")
	if r.code != 0 || queued.Status != "queued" {
		t.Fatalf("start: %+v %+v", queued, r)
	}
	w.restartOwner(false)
	eventually(t, time.Minute, "the queued session's turn after the restart", func() bool {
		s := w.get(queued.SessionID)
		return s.Status == "idle" && strings.Contains(s.Result, "kept")
	})
	if s := w.get(busy.SessionID); s.Status != "crashed" {
		t.Fatalf("the session running at the restart is %s", s.Status)
	}
}
