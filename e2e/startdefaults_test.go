package e2e

import (
	"context"
	"encoding/json"
	"path/filepath"
	"slices"
	"strings"
	"testing"
	"time"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
)

// TestSessionStartDefaults (工单 #280): an agent dispatching through the
// MCP gateway starts a DeepSeek Harness session naming no mode, model or
// effort, meaning the defaults agent_list shows. The scripted DSH, like
// the one in the field, ends a new session's process that was started with
// no permission preset named; started with agent_list's default_mode named
// for it, the session runs a turn, and session_start, session_get and
// session_list show what it runs with, each agent_list's default_*, and
// that none was asked for. Named ones run and show as asked. A default mode
// the agent no longer offers (the machine's, set while it did) is refused
// before a session or the agent starts, naming it.
func TestSessionStartDefaults(t *testing.T) {
	if testing.Short() {
		t.Skip("e2e")
	}
	dsh := []string{"FAKE_ACP_PRESETS=danger-full-access", "FAKE_ACP_PRESET_REQUIRED=1"}
	w := newOwnerMac(t, append([]string{"AIDE_DEEPSEEK_BIN=" + filepath.Join(binaries(t), "fakeacp"+exe), "FAKE_ACP_STATE=" + t.TempDir(),
		"FAKE_ACP_CONFIG=1", "FAKE_ACP_MODELS=v4-pro,v4-flash", "FAKE_ACP_EFFORTS=v4-pro=high|max"}, dsh...), &localv1.GrantSpec{Agents: []string{"deepseek"}})
	ctx := context.Background()
	w.relay.stop()
	w.relayArgs = append(w.relayArgs, "--mcp")
	w.startRelay()
	online := func() bool {
		res, err := w.app.client.ListMachines(ctx, &localv1.ListMachinesRequest{})
		return err == nil && len(res.Machines) == 1 && res.Machines[0].Online && res.Machines[0].Status != nil
	}
	eventually(t, 30*time.Second, "machine online again", online)
	app := newOAuthApp(t, mcpAddress(t, w.app), "Defaults test")
	client := app.mcpSession(app.finish(app.connect(app.authorize())).Access)

	type listed struct {
		Modes         []struct{ ID string }
		DefaultModel  string `json:"default_model"`
		DefaultEffort string `json:"default_effort"`
		DefaultMode   string `json:"default_mode"`
	}
	agent := func() (a listed) {
		var l struct{ Agents []listed }
		if d := callTool(t, client, "agent_list", map[string]any{"agent": "deepseek"}); d.OK && json.Unmarshal(d.raw, &l) == nil && len(l.Agents) == 1 {
			a = l.Agents[0]
		}
		return a
	}
	type session struct {
		SessionID                           string `json:"session_id"`
		Status, Result, Mode, Model, Effort string
		Requested                           struct{ Model, Effort, Mode string }
	}
	sessionOf := func(raw []byte) (s session) {
		var doc struct{ Session session }
		json.Unmarshal(raw, &doc)
		return doc.Session
	}
	setDefaults := func(d *identityv1.AgentDefaults) {
		t.Helper()
		ms, err := w.app.client.ListMachines(ctx, &localv1.ListMachinesRequest{})
		if err != nil || len(ms.Machines) == 0 {
			t.Fatal(ms, err)
		}
		if _, err := w.app.client.SetAgentDefaults(ctx, &localv1.SetAgentDefaultsRequest{MachineId: ms.Machines[0].MachineId, Defaults: d}); err != nil {
			t.Fatal(err)
		}
	}
	restart := func(env []string) {
		t.Helper()
		w.daemonEnv = slices.DeleteFunc(w.daemonEnv, func(e string) bool { return slices.Contains(dsh, e) })
		w.daemonEnv = append(w.daemonEnv, env...)
		w.restartOwner(false)
		eventually(t, 30*time.Second, "machine online again", online)
	}
	eventually(t, time.Minute, "deepseek's presets and models listed", func() bool {
		a := agent()
		return len(a.Modes) == 3 && a.DefaultMode == "danger-full-access" && a.DefaultModel == "v4-pro"
	})

	// The machine's default mode, set while DSH offered it; then its
	// configuration has no permission presets.
	setDefaults(&identityv1.AgentDefaults{Agent: "deepseek", Mode: "read-only"})
	restart(nil)
	eventually(t, time.Minute, "deepseek listed without presets", func() bool { a := agent(); return len(a.Modes) == 0 && a.DefaultMode == "read-only" })
	d := callTool(t, client, "session_start", map[string]any{"project": "demo", "agent": "deepseek", "prompt": "config", "wait": true, "timeout": "30s"})
	if d.OK || d.Error == nil || d.Error.Kind != "invalid_state" ||
		!strings.Contains(d.Error.Message, `no mode named, and deepseek's default mode on this machine, "read-only", is not one it offers (it offers none here)`) {
		t.Fatalf("a default mode it does not offer: %s", d.raw)
	}
	if d := callTool(t, client, "session_list", map[string]any{}); !d.OK || strings.Contains(string(d.raw), `"session_id"`) {
		t.Fatalf("a session was started: %s", d.raw)
	}

	// Its presets again, the owner's default effort, no default mode set.
	restart(dsh)
	setDefaults(&identityv1.AgentDefaults{Agent: "deepseek", Effort: "high"})
	var def listed
	eventually(t, time.Minute, "deepseek's defaults listed", func() bool {
		def = agent()
		return len(def.Modes) == 3 && def.DefaultMode == "danger-full-access" && def.DefaultModel == "v4-pro" && def.DefaultEffort == "high"
	})

	// None named: agent_list's defaults, which run and show.
	d = callTool(t, client, "session_start", map[string]any{"project": "demo", "agent": "deepseek", "prompt": "config", "wait": true, "timeout": "30s"})
	s := sessionOf(d.raw)
	if !d.OK || s.Status != "idle" || s.Result != "config: v4-pro high danger-full-access" {
		t.Fatalf("none named: %s", d.raw)
	}
	unnamed := func(what string, s session) {
		t.Helper()
		if s.Mode != def.DefaultMode || s.Model != def.DefaultModel || s.Effort != def.DefaultEffort || s.Requested.Model != "" || s.Requested.Effort != "" || s.Requested.Mode != "" {
			t.Fatalf("%s: %+v, agent_list's defaults %+v", what, s, def)
		}
	}
	unnamed("session_start", s)
	unnamed("session_get", sessionOf(callTool(t, client, "session_get", map[string]any{"session_id": s.SessionID}).raw))
	var l struct{ Sessions []session }
	if d := callTool(t, client, "session_list", map[string]any{}); !d.OK || json.Unmarshal(d.raw, &l) != nil || len(l.Sessions) != 1 {
		t.Fatalf("session_list: %s", d.raw)
	}
	unnamed("session_list", l.Sessions[0])

	// Named: they run, and show as asked.
	d = callTool(t, client, "session_start", map[string]any{"project": "demo", "agent": "deepseek", "prompt": "config", "model": "v4-pro", "effort": "max", "mode": "workspace-write",
		"wait": true, "timeout": "30s"})
	if s := sessionOf(d.raw); !d.OK || s.Result != "config: v4-pro max workspace-write" || s.Mode != "workspace-write" || s.Model != "v4-pro" || s.Effort != "max" ||
		s.Requested.Model != "v4-pro" || s.Requested.Effort != "max" || s.Requested.Mode != "workspace-write" {
		t.Fatalf("named: %s", d.raw)
	}
}
