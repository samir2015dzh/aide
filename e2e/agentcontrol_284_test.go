package e2e

import (
	"context"
	"encoding/json"
	"net/http"
	"path/filepath"
	"slices"
	"strings"
	"testing"
	"time"

	"github.com/modelcontextprotocol/go-sdk/mcp"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

// mcpAgent connects an MCP agent named name through w's gateway.
func mcpAgent(t *testing.T, w *ownerMac, name string) *mcp.ClientSession {
	t.Helper()
	app := newOAuthApp(t, mcpAddress(t, w.app), name)
	token := app.finish(app.connect(app.authorize())).Access
	c := mcp.NewClient(&mcp.Implementation{Name: name, Version: "1"}, nil)
	s, err := c.Connect(context.Background(), &mcp.StreamableClientTransport{Endpoint: app.resource,
		HTTPClient: &http.Client{Transport: &bearer{token: token, next: http.DefaultTransport}}}, nil)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { s.Close() })
	return s
}

// toolSession is the session a tool's result carries.
type toolSession struct {
	Session struct {
		SessionID   string `json:"session_id"`
		Status      string `json:"status"`
		CreatedBy   string `json:"created_by"`
		LastFailure *struct {
			Kind    string `json:"kind"`
			Message string `json:"message"`
		} `json:"last_failure"`
	} `json:"session"`
}

func sessionOf(d cliDoc) toolSession {
	var s toolSession
	json.Unmarshal(d.raw, &s)
	return s
}

// 工单 #284, end to end with real binaries (所有者 2026-12-16): the owner
// starts a session in the app (created_by owner) and asks Muse, their
// personal agent connected through the MCP gateway, to stop it. Muse
// interrupts it, then archives it, each read back; the session's record
// says Muse did, for the app to show. A coding agent on a machine of the
// same account is still refused, and a personal agent of another account
// (another owner, relay and gateway) cannot touch the session.
func TestAgentControl284(t *testing.T) {
	if testing.Short() {
		t.Skip("e2e")
	}
	ctx := context.Background()
	w := newOwnerMac(t, []string{"AIDE_FAKE_PROVIDERS=1"}, &localv1.GrantSpec{})
	w.relay.stop()
	w.relayArgs = append(w.relayArgs, "--mcp")
	w.startRelay()
	muse := mcpAgent(t, w, "Muse")
	var auth struct {
		Auth struct {
			Grant struct {
				PersonalAgent bool `json:"personal_agent"`
			} `json:"grant"`
		} `json:"auth"`
	}
	json.Unmarshal(callTool(t, muse, "auth_status", nil).raw, &auth)
	if !auth.Auth.Grant.PersonalAgent {
		t.Fatalf("auth_status of Muse: %s", callTool(t, muse, "auth_status", nil).raw)
	}

	// The owner's session, started in the app, its turn running.
	st, err := w.app.client.GetStatus(ctx, &localv1.GetStatusRequest{})
	if err != nil {
		t.Fatal(err)
	}
	started, err := w.app.client.StartSession(ctx, &localv1.StartSessionRequest{MachineId: st.LocalMachineId,
		Session: &sessionv1.StartSessionRequest{ProjectId: "demo", Agent: "claude", Prompt: "hang"}})
	if err != nil || started.GetSession().GetCreatedBy() != "owner" {
		t.Fatalf("the owner's session: %v %v", started, err)
	}
	id := started.Session.SessionId
	slowly(t, 30*time.Second, "the owner's session running, seen by Muse", func() bool {
		d := callTool(t, muse, "session_get", map[string]any{"session_id": id})
		return d.OK && sessionOf(d).Session.Status == "running"
	})

	// A coding agent on the owner's machine, of the same account: refused.
	codexEnv := []string{"AIDE_HOME=" + filepath.Join(w.tmp, "codex")}
	w.loginAgent(codexEnv, "Codex on owner-mac", &localv1.GrantSpec{TaskVisibility: identityv1.TaskVisibility_TASK_VISIBILITY_ALL})
	r := run(t, codexEnv, 30*time.Second, filepath.Join(w.bin, "aide"), "session", "interrupt", id, "-o", "json")
	if r.code == 0 || !strings.Contains(r.stdout, `"kind": "denied"`) {
		t.Fatalf("a coding agent on the machine interrupting the owner's session: %+v", r)
	}

	// A personal agent of another account: its gateway reaches only its own
	// owner's machines, and the session is no one it can find.
	other := newOwnerMac(t, []string{"AIDE_FAKE_PROVIDERS=1"}, &localv1.GrantSpec{})
	other.relay.stop()
	other.relayArgs = append(other.relayArgs, "--mcp")
	other.startRelay()
	theirs := mcpAgent(t, other, "Muse")
	for _, tool := range []string{"session_interrupt", "session_archive"} {
		if d := callTool(t, theirs, tool, map[string]any{"session_id": id}); d.OK || !slices.Contains([]string{"not_found", "denied"}, d.Error.Kind) {
			t.Fatalf("another account's Muse, %s on the owner's session: %s", tool, d.raw)
		}
	}
	if d := callTool(t, muse, "session_get", map[string]any{"session_id": id}); sessionOf(d).Session.Status != "running" {
		t.Fatalf("after the refused stops, the owner's session: %s", d.raw)
	}

	// Muse stops it for the owner, then archives it.
	began := time.Now()
	d := callTool(t, muse, "session_interrupt", map[string]any{"session_id": id})
	if !d.OK {
		t.Fatalf("Muse interrupting the owner's session: %s", d.raw)
	}
	slowly(t, 20*time.Second, "the owner's session idle, its turn stopped by Muse", func() bool {
		s := sessionOf(callTool(t, muse, "session_get", map[string]any{"session_id": id})).Session
		return s.Status == "idle" && s.LastFailure != nil && s.LastFailure.Kind == "interrupted"
	})
	t.Logf("interrupt: read back idle %v after the call", time.Since(began).Round(time.Millisecond))
	began = time.Now()
	if d = callTool(t, muse, "session_archive", map[string]any{"session_id": id}); !d.OK {
		t.Fatalf("Muse archiving the owner's session: %s", d.raw)
	}
	if s := sessionOf(callTool(t, muse, "session_get", map[string]any{"session_id": id})).Session; s.Status != "archived" || s.CreatedBy != "owner" {
		t.Fatalf("read back after the archive: %+v", s)
	}
	t.Logf("archive: read back archived %v after the call", time.Since(began).Round(time.Millisecond))
	// No more than that: it does not bring the owner's session back.
	if d = callTool(t, muse, "session_unarchive", map[string]any{"session_id": id}); d.OK || d.Error.Kind != "denied" {
		t.Fatalf("Muse unarchiving the owner's session: %s", d.raw)
	}

	// The session's record says Muse did it, and when: what the owner's
	// apps show (read here by the agent that sees every session).
	ev := run(t, codexEnv, 20*time.Second, filepath.Join(w.bin, "aide"), "session", "events", id, "-o", "json").stdout
	var events struct {
		Events []struct {
			Type   string `json:"type"`
			Ts     string `json:"ts"`
			Action string `json:"action"`
			ByName string `json:"by_name"`
		} `json:"events"`
	}
	json.Unmarshal([]byte(ev), &events)
	var did []string
	for _, e := range events.Events {
		if e.Type == "agent_control" {
			if e.Ts == "" {
				t.Fatalf("an agent_control event without its time: %s", ev)
			}
			did = append(did, e.ByName+" "+e.Action)
		}
	}
	if !slices.Equal(did, []string{"Muse interrupt", "Muse archive"}) {
		t.Fatalf("the session's record of what Muse did: %v\n%s", did, ev)
	}
}
