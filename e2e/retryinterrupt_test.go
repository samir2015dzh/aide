package e2e

import (
	"testing"
	"time"

	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
)

// A turn that goes on by itself after a rate limit, interrupted while its
// retry waits queued for a free slot (--max-sessions 1), ends: its
// turn_completed is recorded, and the session shows no turn in progress
// (工单 #239 S-04).
func TestInterruptedRetryEndsItsTurn(t *testing.T) {
	w := newOwnerMac(t, []string{"AIDE_FAKE_PROVIDERS=1"}, &localv1.GrantSpec{}, "--max-sessions", "1", "--retry-delay", "3s")
	retrying, r := w.startSession(time.Minute, "--agent", "codex", "--prompt", "fail-times 1 Selected model is at capacity. Please try a different model.\nsay done")
	if r.code != 0 {
		t.Fatalf("start: %+v", r)
	}
	eventually(t, 30*time.Second, "a retry note", func() bool {
		for _, e := range w.events(retrying.SessionID) {
			if e.Type == "error" {
				return true
			}
		}
		return false
	})
	// Takes the only slot while the retry waits; the retry then waits queued.
	busy, r := w.startSession(time.Minute, "--agent", "codex", "--prompt", "say busy\nsleep 60s")
	if r.code != 0 {
		t.Fatalf("start: %+v", r)
	}
	eventually(t, 30*time.Second, "the retry queued behind the busy session", func() bool {
		return w.get(busy.SessionID).Status == "running" && w.get(retrying.SessionID).Status == "queued"
	})
	if r := w.cli(30*time.Second, "session", "interrupt", retrying.SessionID); r.code != 0 {
		t.Fatalf("interrupt: %+v", r)
	}
	eventually(t, 30*time.Second, "the interrupted session idle", func() bool { return w.get(retrying.SessionID).Status == "idle" })
	completed := 0
	for _, e := range w.events(retrying.SessionID) {
		if e.Type == "turn_completed" {
			completed++
		}
	}
	if completed != 1 {
		t.Fatalf("%d turn_completed events:\n%+v", completed, w.events(retrying.SessionID))
	}
	if s := w.get(retrying.SessionID); s.LastFailure == nil || s.LastFailure.Kind != "interrupted" {
		t.Fatalf("last failure %+v", s.LastFailure)
	}
}
