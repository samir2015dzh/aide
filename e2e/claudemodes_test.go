package e2e

import (
	"encoding/json"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
	"time"

	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
)

// TestClaudeCodeAutoMode (工单 #200): Claude Code's own modes, auto among
// them, are what aide agent list offers for it, beside Aide's presets; a
// session started in auto runs Claude Code with --permission-mode auto,
// which says it runs in auto, and the session reads back auto; a mode
// Claude Code would not start in (auto where the account or model has
// none) reads back as the one it runs in, not the one chosen; none chosen
// is full access, as before.
func TestClaudeCodeAutoMode(t *testing.T) {
	if testing.Short() {
		t.Skip("e2e")
	}
	dir := t.TempDir()
	if err := os.WriteFile(filepath.Join(dir, "signed-in"), nil, 0o600); err != nil {
		t.Fatal(err)
	}
	w := newOwnerMac(t, []string{"AIDE_CLAUDE_BIN=" + filepath.Join(binaries(t), "fakeclaude"+exe), "FAKE_CLAUDE_DIR=" + dir, "FAKE_CLAUDE_NO_MODE=dontAsk"},
		&localv1.GrantSpec{Agents: []string{"claude"}})

	var l struct {
		Agents []struct {
			Modes []struct{ ID string }
		}
	}
	r := w.cli(30*time.Second, "agent", "list", "--agent", "claude", "-o", "json")
	if json.Unmarshal([]byte(r.stdout), &l) != nil || len(l.Agents) != 1 {
		t.Fatalf("agent list: %+v", r)
	}
	var ids []string
	for _, m := range l.Agents[0].Modes {
		ids = append(ids, m.ID)
	}
	if want := []string{"default", "acceptEdits", "plan", "auto", "dontAsk", "bypassPermissions", "read-only", "workspace-write", "danger-full-access"}; !slices.Equal(ids, want) {
		t.Fatalf("Claude Code's modes: %v", ids)
	}

	mode := func(id string) string {
		t.Helper()
		var v struct {
			Mode string `json:"mode"`
		}
		r := w.cli(30*time.Second, "session", "get", id, "-o", "json")
		if err := unmarshalSession(r.stdout, &v); err != nil {
			t.Fatalf("session get: %v %+v", err, r)
		}
		return v.Mode
	}
	s, r := w.startSession(2*time.Minute, "--agent", "claude", "--mode", "auto", "--wait", "--prompt", "hello")
	if r.code != 0 || s.Status != "idle" || s.Result != "mode: auto" {
		t.Fatalf("auto: %+v\n%s", s, r.stdout+r.stderr)
	}
	if a, _ := os.ReadFile(filepath.Join(dir, "args")); !strings.Contains(string(a), "--permission-mode auto") || strings.Contains(string(a), "--dangerously-skip-permissions") {
		t.Fatalf("Claude Code's arguments: %s", a)
	}
	if m := mode(s.SessionID); m != "auto" {
		t.Fatalf("the session reads back %q", m)
	}
	// The next turn goes on in it.
	if s2, r := w.send(time.Minute, s.SessionID, "again"); r.code != 0 || s2.Result != "mode: auto" {
		t.Fatalf("next turn: %+v\n%s", s2, r.stdout+r.stderr)
	}

	// A mode Claude Code does not start in: the session says the one it runs in.
	s, r = w.startSession(2*time.Minute, "--agent", "claude", "--mode", "dontAsk", "--wait", "--prompt", "hello")
	if r.code != 0 || s.Result != "mode: default" {
		t.Fatalf("dontAsk: %+v\n%s", s, r.stdout+r.stderr)
	}
	eventually(t, 10*time.Second, "the mode it runs in", func() bool { return mode(s.SessionID) == "default" })

	// None chosen: full access, Aide's gate deciding, as before ("": the agent's default).
	s, r = w.startSession(2*time.Minute, "--agent", "claude", "--wait", "--prompt", "hello")
	if r.code != 0 || s.Result != "mode: bypassPermissions" {
		t.Fatalf("none chosen: %+v\n%s", s, r.stdout+r.stderr)
	}
	if m := mode(s.SessionID); m != "" {
		t.Fatalf("none chosen reads back %q", m)
	}
}
