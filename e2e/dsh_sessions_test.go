package e2e

import (
	"context"
	"encoding/json"
	"os"
	"path/filepath"
	"runtime"
	"slices"
	"strings"
	"testing"
	"time"

	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

// sidebarRow is a session as the stand-in Host's sidebar shows it.
type sidebarRow struct {
	SessionID, Workspace, WorkspaceTitle, Title, Model, Effort, Permission string
	Running                                                                bool
	Tools                                                                  []string
}

// sidebar waits for a sidebar that says ok, within d, as it changes.
func (h *dshHostIO) sidebar(t *testing.T, what string, d time.Duration, ok func(map[string]sidebarRow) bool) {
	t.Helper()
	h.ask(t, map[string]any{"sidebar": true})
	var rows map[string]sidebarRow
	for timeout := time.After(d); ; {
		select {
		case m, open := <-h.lines:
			if !open {
				t.Fatalf("the Host ended; waiting for %s", what)
			}
			if m["sidebar"] == nil {
				continue
			}
			var all []sidebarRow
			b, _ := json.Marshal(m["sidebar"])
			json.Unmarshal(b, &all)
			rows = map[string]sidebarRow{}
			for _, r := range all {
				rows[r.SessionID] = r
			}
			if ok(rows) {
				return
			}
		case <-timeout:
			t.Fatalf("no %s within %s; the sidebar: %+v", what, d, rows)
		}
	}
}

func (h *dshHostIO) ask(t *testing.T, v any) {
	t.Helper()
	b, _ := json.Marshal(v)
	if _, err := h.stdin.Write(append(b, '\n')); err != nil {
		t.Fatal(err)
	}
}

// Aide's DSH sessions run in DSH Desktop's own Host (工单 #303): two started
// one after the other, in two folders, are in its sidebar within seconds,
// each in its workspace, titled, at work, with the model, effort and
// permissions asked for; one takes a message mid-turn, the other is stopped;
// the owner goes on with one in DSH Desktop and Aide follows. While DSH
// Desktop is closed a message fails and says so, and goes through once it
// is open.
func TestDSHSessionsInDesktopHost(t *testing.T) {
	if testing.Short() {
		t.Skip("e2e")
	}
	home := t.TempDir()
	// DSH Desktop's profile, with the plugin in it: installed, open or not.
	profile := filepath.Join(home, "profiles", "desktop")
	if err := os.MkdirAll(profile, 0o700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(profile, "package.json"), []byte(`{"dependencies":{"@aide/dsh-bridge":"0.8.0"}}`), 0o600); err != nil {
		t.Fatal(err)
	}
	host := startDSHHostScript(t, "dsh-native-host.mjs", home, "")
	// What DSH offers, as Aide finds before a session: from `dsh --profile acp`.
	const model = `["magpie","group/deepseek-v4.1"]`
	w := newOwnerMac(t, []string{"DSH_HOME=" + home, "AIDE_DEEPSEEK_BIN=" + filepath.Join(binaries(t), "fakeacp"+exe), "FAKE_ACP_STATE=" + t.TempDir(),
		"AIDE_DSH_DESKTOP_APP=DSH Desktop e2e none", // not the DSH Desktop this computer may have open
		"FAKE_ACP_CONFIG=1", "FAKE_ACP_PRESETS=", "FAKE_ACP_EFFORTS=" + model + "=low|high",
		"FAKE_ACP_PROVIDERS=" + asJSON([]any{map[string]any{"id": "model", "groups": []any{map[string]any{"name": "Magpie", "models": []any{map[string]string{"value": model, "name": "V4.1"}}}}}})},
		&localv1.GrantSpec{Agents: []string{"deepseek"}})

	const seconds = 10 * time.Second
	start := func(title string) sessionJSON {
		t.Helper()
		s, r := w.startSession(time.Minute, "--agent", "deepseek", "--title", title, "--prompt", "wait",
			"--model", model, "--effort", "high", "--mode", "danger-full-access")
		if r.code != 0 {
			t.Fatalf("start: %+v", r)
		}
		eventually(t, seconds, "its DSH session", func() bool { s = w.get(s.SessionID); return s.Ref != "" })
		return s
	}
	a, b := start("First of two"), start("Second of two")
	host.sidebar(t, "both sessions at work", seconds, func(rows map[string]sidebarRow) bool {
		ra, rb := rows[a.Ref], rows[b.Ref]
		return len(rows) == 2 && ra.Running && rb.Running && ra.Title == "First of two" && rb.Title == "Second of two"
	})
	host.sidebar(t, "each in its workspace, as asked for", seconds, func(rows map[string]sidebarRow) bool {
		for _, s := range []sessionJSON{a, b} {
			r := rows[s.Ref]
			if !same(r.Workspace, w.worktree(s.SessionID)) || !strings.HasSuffix(r.WorkspaceTitle, " · Aide") ||
				r.Model != "magpie/group/deepseek-v4.1" || r.Effort != "high" || r.Permission != "danger-full-access" || strings.Join(r.Tools, ",") != "aide" {
				return false
			}
		}
		return true
	})

	// Into the turn under way; the other one stopped.
	if r := w.cli(time.Minute, "session", "send", a.SessionID, "--message", "over here"); r.code != 0 {
		t.Fatalf("send: %+v", r)
	}
	eventually(t, seconds, "the steered turn done", func() bool {
		s := w.get(a.SessionID)
		return s.Status == "idle" && strings.Contains(s.Result, "steered: over here")
	})
	if r := w.cli(time.Minute, "session", "interrupt", b.SessionID); r.code != 0 {
		t.Fatalf("stop: %+v", r)
	}
	eventually(t, seconds, "the other one stopped", func() bool { return w.get(b.SessionID).Status != "running" })
	host.sidebar(t, "neither at work", seconds, func(rows map[string]sidebarRow) bool {
		return len(rows) == 2 && !rows[a.Ref].Running && !rows[b.Ref].Running
	})

	// The owner's own session says it takes a message mid-turn, and steers one
	// past another that waits for the next turn (工单 #302).
	ctx := context.Background()
	st, err := w.app.client.GetStatus(ctx, &localv1.GetStatusRequest{})
	if err != nil {
		t.Fatal(err)
	}
	res, err := w.app.client.StartSession(ctx, &localv1.StartSessionRequest{MachineId: st.LocalMachineId,
		Session: &sessionv1.StartSessionRequest{ProjectId: "demo", Agent: "deepseek", Title: "The owner's", Prompt: "wait", Model: model, Effort: "high", Mode: "danger-full-access"}})
	if err != nil {
		t.Fatal(err)
	}
	mine := res.Session.SessionId
	own := func() *sessionv1.Session {
		l, err := w.app.client.ListSessions(ctx, &localv1.ListSessionsRequest{})
		if err != nil {
			t.Fatal(err)
		}
		return l.Sessions[slices.IndexFunc(l.Sessions, func(s *sessionv1.Session) bool { return s.SessionId == mine })]
	}
	eventually(t, seconds, "the owner's session at work, taking messages mid-turn", func() bool {
		return own().Steer == sessionv1.SteerSupport_STEER_SUPPORT_YES
	})
	for _, m := range []*localv1.SendMessageRequest{
		{SessionId: mine, Text: "afterwards", Mode: sessionv1.SendMode_SEND_MODE_QUEUE},
		{SessionId: mine, Text: "and here", Mode: sessionv1.SendMode_SEND_MODE_STEER},
	} {
		r, err := w.app.client.SendMessage(ctx, m)
		if err != nil || len(r.Session.QueuedMessages) != 1 || r.Session.QueuedMessages[0].Text != "afterwards" {
			t.Fatalf("send %q: %v, waiting %v", m.Text, err, r.GetSession().GetQueuedMessages())
		}
	}
	eventually(t, seconds, "the steered turn, then the queued one, done", func() bool {
		s := own()
		return s.Status == sessionv1.SessionStatus_SESSION_STATUS_IDLE && s.Progress.TurnCount == 2 && strings.Contains(s.Result, "you said: afterwards")
	})

	// The owner goes on with it in DSH Desktop: at work in Aide too, then done.
	host.ask(t, map[string]any{"type": map[string]string{"sessionId": a.Ref, "text": "wait"}})
	eventually(t, seconds, "Aide showing the turn begun in DSH Desktop", func() bool { return w.get(a.SessionID).Status == "running" })
	host.ask(t, map[string]any{"stop": a.Ref})
	eventually(t, seconds, "its end in Aide", func() bool { return w.get(a.SessionID).Status != "running" })
	host.ask(t, map[string]any{"type": map[string]string{"sessionId": a.Ref, "text": "typed in DSH"}})
	eventually(t, seconds, "what it said there, in Aide", func() bool {
		s := w.get(a.SessionID)
		return s.Status == "idle" && strings.Contains(s.Result, "you said: typed in DSH")
	})

	// DSH Desktop closed: said, not lost, and no DSH of Aide's own instead.
	host.stop()
	_, r := w.startSession(time.Minute, "--agent", "deepseek", "--wait", "--prompt", "cwd")
	why := "DSH Desktop is not running: open it"
	if runtime.GOOS == "linux" {
		why = "the Aide plugin in DSH Desktop does not answer: open DSH Desktop" // whether it runs can't be told there (工单 #307)
	}
	if r.code == 0 || !strings.Contains(r.stdout+r.stderr, why) {
		t.Fatalf("a session with DSH Desktop closed: %+v", r)
	}
	host = startDSHHostScript(t, "dsh-native-host.mjs", home, "")
	s, r := w.startSession(time.Minute, "--agent", "deepseek", "--wait", "--prompt", "cwd")
	if r.code != 0 || !strings.Contains(s.Result, "cwd: ") {
		t.Fatalf("a session once it is open again: %+v", r)
	}
	host.sidebar(t, "the new one", seconds, func(rows map[string]sidebarRow) bool { return rows[s.Ref].SessionID != "" })
}
