package e2e

import (
	"context"
	"errors"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"connectrpc.com/connect"

	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/reason"
)

// TestACPSetSessionModel (工单 #296): an ACP agent's session changes its
// model and reasoning effort mid-session, in place: the next turn runs on
// them in the same session and the same agent conversation (its earlier
// turns still there), through session/set_model (Gemini here) or the
// session's model and thought_level options (Qwen here). Claude Code, which
// takes its model as its process starts, refuses it (model_fixed): its
// next message with others starts a follow-on session, as before.
func TestACPSetSessionModel(t *testing.T) {
	unixOnly(t, "its fake Qwen is a shell script")
	if testing.Short() {
		t.Skip("e2e")
	}
	bin := binaries(t)
	fake := filepath.Join(bin, "fakeacp")
	scripts := t.TempDir()
	qwen := filepath.Join(scripts, "qwen")
	if err := os.WriteFile(qwen, []byte("#!/bin/sh\nFAKE_ACP_CONFIG=1 FAKE_ACP_EFFORTS='beta=low|high' FAKE_ACP_LOG="+filepath.Join(scripts, "qwen.log")+" exec "+fake+" \"$@\"\n"), 0o755); err != nil {
		t.Fatal(err)
	}
	claudeDir := t.TempDir()
	if err := os.WriteFile(filepath.Join(claudeDir, "signed-in"), nil, 0o600); err != nil {
		t.Fatal(err)
	}
	w := newOwnerMac(t, []string{"AIDE_GEMINI_BIN=" + fake, "AIDE_QWEN_BIN=" + qwen, "FAKE_ACP_STATE=" + filepath.Join(scripts, "fakeacp"), "FAKE_ACP_MODELS=alpha,beta",
		"AIDE_CLAUDE_BIN=" + filepath.Join(bin, "fakeclaude"+exe), "FAKE_CLAUDE_DIR=" + claudeDir},
		&localv1.GrantSpec{Agents: []string{"gemini", "qwen", "claude"}})
	ctx := context.Background()
	set := func(id, model, effort string) (*sessionv1.Session, error) {
		mctx, cancel := context.WithTimeout(ctx, 15*time.Second)
		defer cancel()
		res, err := w.app.client.SetSessionModel(mctx, &sessionv1.SetSessionModelRequest{SessionId: id, Model: model, Effort: effort})
		return res.GetSession(), err
	}

	for _, c := range []struct{ agent, effort, runs string }{
		{"gemini", "", "config: beta"},        // session/set_model
		{"qwen", "high", "config: beta high"}, // the model and thought_level options
	} {
		s, r := w.startSession(time.Minute, "--agent", c.agent, "--model", "alpha", "--wait", "--prompt", "config")
		if r.code != 0 || s.Status != "idle" || !strings.HasPrefix(s.Result, "config: alpha") {
			t.Fatalf("%s start: %+v\n%s", c.agent, s, r.stdout+r.stderr)
		}
		got, err := set(s.SessionID, "beta", c.effort)
		if err != nil || got.GetModel() != "beta" || got.GetEffort() != c.effort || got.GetSessionId() != s.SessionID {
			t.Fatalf("%s SetSessionModel: %v %+v", c.agent, err, got)
		}
		// The next turn: the same session and agent conversation, its first
		// turn kept, on the new model.
		s2, r := w.send(time.Minute, s.SessionID, "config\nhistory")
		if r.code != 0 || s2.SessionID != s.SessionID || s2.Ref != s.Ref || !strings.Contains(s2.Result, c.runs) || !strings.Contains(s2.Result, "history: 2 turns") {
			t.Fatalf("%s next turn: %+v (first %+v)\n%s", c.agent, s2, s, r.stdout+r.stderr)
		}
		if c.agent == "qwen" { // changed in the running agent, not a new one started
			log, _ := os.ReadFile(filepath.Join(scripts, "qwen.log"))
			calls := strings.Fields(string(log))
			first := strings.Index(string(log), "session/prompt")
			if first < 0 || !strings.Contains(string(log[first:]), "session/set_config_option") || strings.Count(string(log), "session/new") != 1 ||
				strings.Contains(string(log), "session/load") || strings.Contains(string(log), "session/resume") {
				t.Fatalf("qwen's calls: %v", calls)
			}
		}
		// A model it does not offer is refused, and nothing changes.
		if _, err := set(s.SessionID, "gamma", ""); connect.CodeOf(err) != connect.CodeFailedPrecondition {
			t.Fatalf("%s unknown model: %v", c.agent, err)
		}
		if g := w.get(s.SessionID); g.Status != "idle" {
			t.Fatalf("%s after a refused model: %+v", c.agent, g)
		}
	}

	s, r := w.startSession(2*time.Minute, "--agent", "claude", "--wait", "--prompt", "hello")
	if r.code != 0 || s.Status != "idle" {
		t.Fatalf("claude start: %+v\n%s", s, r.stdout+r.stderr)
	}
	if _, err := set(s.SessionID, "claude-other", ""); connect.CodeOf(err) != connect.CodeFailedPrecondition || reason.Of(err) != "model_fixed" {
		var ce *connect.Error
		errors.As(err, &ce)
		t.Fatalf("claude SetSessionModel: %v (%+v)", err, ce)
	}
}
