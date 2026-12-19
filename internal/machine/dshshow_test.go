package machine

import (
	"context"
	"fmt"
	"path/filepath"
	"testing"
	"time"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/provider/acp/dshnative"
)

// TestShowDSHSessions (工单 #300): while the plugin answers, a DSH session
// Aide starts is placed and shown at work within seconds, though the outbox
// waits 20 s; DSH not having written it yet costs a second, not a minute;
// its title and its turn's end follow as they change.
func TestShowDSHSessions(t *testing.T) {
	h := newHarness(t, DefaultLimits())
	home := t.TempDir()
	t.Setenv("DSH_HOME", home)
	fb := startFakeBridge(t, home)
	fb.features = []string{"options", "selections", "from", "outbox", "attach", "archive", "show"}
	fb.attachErr = map[string]string{"r1": "not-found"}
	proj := filepath.Join(t.TempDir(), "app")
	if err := h.n.st.PutProject(Project{ID: "app", Path: proj}); err != nil {
		t.Fatal(err)
	}
	ctx, cancel := context.WithCancel(context.Background())
	done := make(chan struct{})
	go func() { defer close(done); h.n.serveDSH(ctx) }()
	t.Cleanup(func() { cancel(); <-done })

	last := func() string {
		fb.mu.Lock()
		defer fb.mu.Unlock()
		if len(fb.shows) == 0 {
			return "none"
		}
		out := ""
		for _, s := range fb.shows[len(fb.shows)-1]["sessions"].([]any) {
			m := s.(map[string]any)
			out += fmt.Sprintf("%v %v %v;", m["sessionId"], m["running"], m["title"])
		}
		return out
	}
	within := func(d time.Duration, want string) {
		t.Helper()
		end := time.Now().Add(d)
		for last() != want {
			if time.Now().After(end) {
				t.Fatalf("shown %q, want %q within %s", last(), want, d)
			}
			time.Sleep(20 * time.Millisecond)
		}
	}
	within(20*time.Second, "") // connected, nothing to show

	row := &sessionRow{ID: "s1", ProjectID: "app", Agent: dshAgent, ProviderRef: "r1", Worktree: proj, Title: "Fix it",
		Status: sessionv1.SessionStatus_SESSION_STATUS_RUNNING, CreatedAt: time.Now(), Progress: &sessionv1.SessionProgress{}}
	write := func() {
		t.Helper()
		r := *row
		if err := h.n.st.WriteBatch([]writeOp{{row: &r}}); err != nil {
			t.Fatal(err)
		}
	}
	write()
	time.Sleep(300 * time.Millisecond)
	fb.mu.Lock()
	delete(fb.attachErr, "r1") // DSH wrote it
	fb.mu.Unlock()
	within(5*time.Second, "r1 true Fix it;")
	row.Status = sessionv1.SessionStatus_SESSION_STATUS_WAITING_INPUT
	row.Title = "Fix it well"
	write()
	within(5*time.Second, "r1 true Fix it well;")
	row.Status = sessionv1.SessionStatus_SESSION_STATUS_IDLE
	write()
	within(5*time.Second, "r1 false Fix it well;")
}

// TestDSHToShow: what is said of which sessions: those placed, at work or
// lately so; not the install's, nor one whose folder is gone.
func TestDSHToShow(t *testing.T) {
	h := newHarness(t, DefaultLimits())
	now := time.Now()
	for _, v := range []struct {
		ref, project, placed string
		status               sessionv1.SessionStatus
		ago                  time.Duration
	}{
		{"r_old", "app", "w1", sessionv1.SessionStatus_SESSION_STATUS_IDLE, 48 * time.Hour},
		{"r_oldrun", "app", "w1", sessionv1.SessionStatus_SESSION_STATUS_RUNNING, 48 * time.Hour},
		{"r_idle", "app", "w1", sessionv1.SessionStatus_SESSION_STATUS_IDLE, time.Minute},
		{"r_gone", "app", "gone", sessionv1.SessionStatus_SESSION_STATUS_IDLE, time.Minute},
		{"r_unplaced", "app", "", sessionv1.SessionStatus_SESSION_STATUS_RUNNING, time.Minute},
		{"r_inst", aideBridgeProject, "w1", sessionv1.SessionStatus_SESSION_STATUS_RUNNING, time.Minute},
	} {
		if err := putSession(h.n.st.db, &sessionRow{ID: "s" + v.ref, ProjectID: v.project, Agent: dshAgent, ProviderRef: v.ref, Status: v.status, CreatedAt: now}); err != nil {
			t.Fatal(err)
		}
		if _, err := h.n.st.db.Exec(`UPDATE sessions SET updated_at=? WHERE session_id=?`, now.Add(-v.ago).Unix(), "s"+v.ref); err != nil {
			t.Fatal(err)
		}
		if v.placed != "" {
			h.n.st.Set(dshAttachedKey(v.ref), []byte(v.placed))
		}
	}
	got, err := h.n.st.dshToShow(now)
	if err != nil {
		t.Fatal(err)
	}
	want := []dshnative.ShowSession{{SessionID: "r_oldrun", Running: true}, {SessionID: "r_idle"}}
	if fmt.Sprint(got) != fmt.Sprint(want) {
		t.Fatalf("to show %v, want %v", got, want)
	}
}
