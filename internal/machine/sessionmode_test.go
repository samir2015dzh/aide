package machine

import (
	"context"
	"os"
	"strings"
	"testing"
	"time"

	"connectrpc.com/connect"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/provider"
	"github.com/samir2015dzh/aide/internal/provider/acp"
	"github.com/samir2015dzh/aide/internal/reason"
)

// 工单 #170: a mode changed while an Antigravity session lives decides its
// next tool call — Aide's own gate enforces it — and the session says it
// runs in it; one of DeepSeek Harness, whose preset is set as its process
// starts, is refused and says why.
func TestSetModeWhileItRuns(t *testing.T) {
	h, _ := antigravityHarness(t, Limits{})
	ctx := context.Background()
	s, err := h.s.Start(ctx, h.p, &sessionv1.StartSessionRequest{ProjectId: "demo", Agent: "antigravity", Mode: "workspace-write", Prompt: "shell echo one"})
	if err != nil {
		t.Fatal(err)
	}
	id := s.SessionId
	t.Cleanup(func() { _, _ = h.s.Archive(context.Background(), h.p, id) })
	h.wait(id, idle)
	// The last tool call's result: refused by the gate, the agent says "rejected".
	shell := func() *sessionv1.ToolResult {
		t.Helper()
		var last *sessionv1.ToolResult
		for _, e := range h.events(id) {
			if r := e.GetToolResult(); r != nil {
				last = r
			}
		}
		if last == nil {
			t.Fatal("no tool call")
		}
		return last
	}
	if r := shell(); !r.IsError {
		t.Fatalf("workspace-write let a shell command run: %v", r)
	}
	if !h.agentRunning(id) {
		t.Fatal("the agent's process went: the mode would only apply at its next start")
	}

	// The owner loosens it while it lives: the next call runs.
	got, err := h.s.SetMode(ctx, h.p, id, "danger-full-access")
	if err != nil || got.Mode != "danger-full-access" {
		t.Fatalf("set mode: %v %v", got.GetMode(), err)
	}
	h.send(id, "shell echo two")
	h.wait(id, idle)
	if r := shell(); r.IsError || !strings.Contains(r.Summary, "two") {
		t.Fatalf("danger-full-access refused the next call: %v", r)
	}
	// And tightens it again: the next one is refused.
	if _, err := h.s.SetMode(ctx, h.p, id, "read-only"); err != nil {
		t.Fatal(err)
	}
	h.send(id, "shell echo three")
	h.wait(id, idle)
	if r := shell(); !r.IsError || strings.Contains(r.Summary, "three") {
		t.Fatalf("read-only let a shell command run: %v", r)
	}
	if g, _ := h.s.Get(h.p, id); g.Mode != "read-only" {
		t.Fatalf("the session says it runs in %q", g.Mode)
	}
	// A mode the agent does not have is refused, naming the ones it has.
	if _, err := h.s.SetMode(ctx, h.p, id, "yolo"); connect.CodeOf(err) != connect.CodeInvalidArgument || !strings.Contains(err.Error(), "danger-full-access") {
		t.Fatalf("an unknown mode: %v", err)
	}
}

func TestSetModeDSHIsFixed(t *testing.T) {
	bin := fakeACP(t)
	t.Setenv("FAKE_ACP_STATE", t.TempDir())
	t.Setenv("FAKE_ACP_PRESETS", "")
	prov := &acp.Provider{Agent: acp.Agent{Name: "deepseek", Command: "fakeacp", Args: []string{"--profile", "acp"}, DSHPresets: true}, Binary: bin}
	h := newHarnessWith(t, Limits{}, map[string]provider.Provider{"deepseek": prov})
	ctx := context.Background()
	s, err := h.s.Start(ctx, h.p, &sessionv1.StartSessionRequest{ProjectId: "demo", Agent: "deepseek", Prompt: "say hi"})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _, _ = h.s.Archive(context.Background(), h.p, s.SessionId) })
	h.wait(s.SessionId, idle)
	_, err = h.s.SetMode(ctx, h.p, s.SessionId, "read-only")
	if connect.CodeOf(err) != connect.CodeFailedPrecondition || reason.Of(err) != "mode_fixed" {
		t.Fatalf("a DSH session's mode changed: %v", err)
	}
	// Archived: read-only, nothing to change.
	if _, err := h.s.Archive(ctx, h.p, s.SessionId); err != nil {
		t.Fatal(err)
	}
	if _, err := h.s.SetMode(ctx, h.p, s.SessionId, "read-only"); connect.CodeOf(err) != connect.CodeFailedPrecondition {
		t.Fatalf("an archived session's mode: %v", err)
	}
}

// Another ACP agent with modes takes the change over ACP while it runs, as
// it took the one it started with (工单 #170).
func TestSetModeOverACP(t *testing.T) {
	bin := fakeACP(t)
	log := t.TempDir() + "/acp.log"
	t.Setenv("FAKE_ACP_STATE", t.TempDir())
	t.Setenv("FAKE_ACP_MODES", "ask,auto")
	t.Setenv("FAKE_ACP_LOG", log)
	prov := &acp.Provider{Agent: acp.Agent{Name: "gemini", Command: "fakeacp", Args: []string{"acp"}}, Binary: bin}
	h := newHarnessWith(t, Limits{}, map[string]provider.Provider{"gemini": prov})
	ctx := context.Background()
	s, err := h.s.Start(ctx, h.p, &sessionv1.StartSessionRequest{ProjectId: "demo", Agent: "gemini", Prompt: "say hi"})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _, _ = h.s.Archive(context.Background(), h.p, s.SessionId) })
	h.wait(s.SessionId, idle)
	if got, err := h.s.SetMode(ctx, h.p, s.SessionId, "auto"); err != nil || got.Mode != "auto" {
		t.Fatalf("set mode: %v %v", got.GetMode(), err)
	}
	if b, _ := os.ReadFile(log); !strings.Contains(string(b), "session/set_mode") {
		t.Fatalf("the agent was not told: %q", b)
	}
}

// 工单 #296: an ACP agent's session changes its model and reasoning effort
// in place — the running agent is told (session/set_config_option), or one
// whose process has gone starts again with them — and its next turn runs
// on them in the same conversation. One the agent does not offer is
// refused and changes nothing; an agent outside ACP, which takes them as
// its process starts, refuses it (model_fixed).
func TestSetModelOverACP(t *testing.T) {
	for _, c := range []struct {
		name   string
		limits Limits
	}{{"running", Limits{}}, {"gone", Limits{IdleProcessTTL: 100 * time.Millisecond}}} {
		t.Run(c.name, func(t *testing.T) {
			bin := fakeACP(t)
			log := t.TempDir() + "/acp.log"
			t.Setenv("FAKE_ACP_STATE", t.TempDir())
			t.Setenv("FAKE_ACP_MODELS", "alpha,beta")
			t.Setenv("FAKE_ACP_CONFIG", "1")
			t.Setenv("FAKE_ACP_EFFORTS", "beta=low|high")
			t.Setenv("FAKE_ACP_LOG", log)
			prov := &acp.Provider{Agent: acp.Agent{Name: "gemini", Command: "fakeacp", Args: []string{"acp"}}, Binary: bin}
			h := newHarnessWith(t, c.limits, map[string]provider.Provider{"gemini": prov})
			ctx := context.Background()
			s, err := h.s.Start(ctx, h.p, &sessionv1.StartSessionRequest{ProjectId: "demo", Agent: "gemini", Model: "alpha", Prompt: "config"})
			if err != nil {
				t.Fatal(err)
			}
			id := s.SessionId
			t.Cleanup(func() { _, _ = h.s.Archive(context.Background(), h.p, id) })
			h.wait(id, idle)
			if c.name == "gone" {
				waitFor(t, "the idle agent to stop", func() bool { return !h.agentRunning(id) })
			} else if !h.agentRunning(id) {
				t.Fatal("the agent's process went")
			}
			var told []string
			h.s.offeredEfforts = func(agent, model string, efforts []string) {
				told = append(told, agent+" "+model+" "+strings.Join(efforts, "|"))
			}
			got, err := h.s.SetModel(ctx, h.p, id, "beta", "high")
			if err != nil || got.Model != "beta" || got.Effort != "high" {
				t.Fatalf("set model: %v %v %v", got.GetModel(), got.GetEffort(), err)
			}
			// The running agent told the new model's efforts, for the apps to offer.
			if want := map[string]string{"running": "gemini beta low|high"}[c.name]; strings.Join(told, ";") != want {
				t.Fatalf("efforts told: %q", told)
			}
			b, _ := os.ReadFile(log)
			if told := strings.Count(string(b), "session/set_config_option"); c.name == "running" && told != 3 || c.name == "gone" && told != 1 {
				t.Fatalf("the agent was told %d times: %q", told, b)
			}
			h.send(id, "config")
			h.wait(id, idle)
			var last string
			for _, e := range h.events(id) {
				if m := e.GetAgentMessage(); m != nil {
					last = m.Text
				}
			}
			if !strings.HasPrefix(last, "config: beta high") {
				t.Fatalf("the next turn ran with %q", last)
			}
			if b, _ := os.ReadFile(log); strings.Count(string(b), "session/new") != 1 {
				t.Fatalf("a new conversation: %q", b)
			}
			if _, err := h.s.SetModel(ctx, h.p, id, "gamma", ""); c.name == "running" && connect.CodeOf(err) != connect.CodeFailedPrecondition {
				t.Fatalf("a model it does not offer: %v", err)
			}
			if g, _ := h.s.Get(h.p, id); c.name == "running" && (g.Model != "beta" || g.Effort != "high") {
				t.Fatalf("after a refused model: %v %v", g.Model, g.Effort)
			}
			if _, err := h.s.SetModel(ctx, h.p, id, "", ""); connect.CodeOf(err) != connect.CodeInvalidArgument {
				t.Fatalf("nothing named: %v", err)
			}
		})
	}
	h := newHarness(t, Limits{})
	ctx := context.Background()
	s, err := h.s.Start(ctx, h.p, &sessionv1.StartSessionRequest{ProjectId: "demo", Agent: "fake", Prompt: "hi"})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _, _ = h.s.Archive(context.Background(), h.p, s.SessionId) })
	h.wait(s.SessionId, idle)
	if _, err := h.s.SetModel(ctx, h.p, s.SessionId, "other", ""); connect.CodeOf(err) != connect.CodeFailedPrecondition || reason.Of(err) != "model_fixed" {
		t.Fatalf("an agent outside ACP: %v", err)
	}
}
