package e2e

import (
	"context"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
)

// TestAgentRelogin (工单 #238): the owner switches the account a coding
// agent runs with from the app, never touching its command line. Claude
// Code's entry says the account it is signed in to; its relogin runs
// `claude auth logout`, then `claude auth login`, and the entry then says
// the new account. Antigravity's server names no account (none said); its
// relogin signs it out with ACP's logout and in afresh, reads the models the
// new account offers, and says the machine's default model is no longer one
// of them, at once, on the sign-in's own state.
func TestAgentRelogin(t *testing.T) {
	unixOnly(t, "its fake Claude Code and Antigravity are shell scripts")
	if testing.Short() {
		t.Skip("e2e")
	}
	env, dir := reloginWorld(t)
	file := func(name, text string) { os.WriteFile(filepath.Join(dir, name), []byte(text), 0o644) }
	methods := filepath.Join(dir, "methods.log")
	file("models", "gemini-neon,gemini-hydrogen") // the first account's
	gemini := strings.TrimPrefix(env[1], "GEMINI_HOME=")
	w := newOwnerMac(t, env, &localv1.GrantSpec{Agents: []string{"claude", "antigravity"}})
	ctx := context.Background()
	ms, err := w.app.client.ListMachines(ctx, &localv1.ListMachinesRequest{})
	if err != nil {
		t.Fatal(err)
	}
	mid := ms.Machines[0].MachineId
	agent := func(name string) *machinev1.AgentStatus {
		ms, err := w.app.client.ListMachines(ctx, &localv1.ListMachinesRequest{})
		if err != nil || len(ms.Machines) == 0 {
			return nil
		}
		for _, a := range ms.Machines[0].Status.GetAgents() {
			if a.Name == name {
				return a
			}
		}
		return nil
	}
	relogin := func(name string) {
		t.Helper()
		r, err := w.app.client.StartMachineAgentLogin(ctx, &localv1.StartMachineAgentLoginRequest{MachineId: mid, Agent: name, Relogin: true})
		if err != nil || r.Login.GetState() != machinev1.AgentLoginState_AGENT_LOGIN_STATE_WAITING || !r.Login.GetRelogin() {
			t.Fatalf("%s's relogin: %v %v", name, r.GetLogin(), err)
		}
	}
	succeeded := func(name string) *machinev1.AgentLogin {
		var l *machinev1.AgentLogin
		eventually(t, time.Minute, name+" signed in again", func() bool {
			l = agent(name).GetLogin()
			return l.GetState() == machinev1.AgentLoginState_AGENT_LOGIN_STATE_SUCCEEDED
		})
		return l
	}

	// Claude Code: the account it says, then another.
	eventually(t, 30*time.Second, "Claude Code's account", func() bool {
		a := agent("claude")
		return a.GetSignedInAs() == "first@example.com" && a.GetCapabilities().GetRelogin()
	})
	relogin("claude")
	if l := succeeded("claude"); !l.Relogin {
		t.Fatalf("its sign-in: %v", l)
	}
	if a := agent("claude"); a.SignedInAs != "second@example.com" || !a.LoggedIn {
		t.Fatalf("after the relogin: %q, signed in %v", a.SignedInAs, a.LoggedIn)
	}
	if b, _ := os.ReadFile(filepath.Join(dir, "log")); string(b) != "auth logout\nauth login\n" {
		t.Fatalf("ran: %q", b)
	}

	// Antigravity: no account said; another account, without gemini-neon.
	eventually(t, 30*time.Second, "Antigravity signed in, relogin offered", func() bool {
		a := agent("antigravity")
		return a.GetLoggedIn() && a.GetCapabilities().GetRelogin() && a.GetSignedInAs() == ""
	})
	if _, err := w.app.client.SetAgentDefaults(ctx, &localv1.SetAgentDefaultsRequest{MachineId: mid,
		Defaults: &identityv1.AgentDefaults{Agent: "antigravity", Model: "gemini-neon"}}); err != nil {
		t.Fatal(err)
	}
	file("models", "gemini-hydrogen")
	os.Remove(methods)
	relogin("antigravity")
	if l := succeeded("antigravity"); !l.Relogin || l.ModelGone != "gemini-neon" || l.ModelsStale {
		t.Fatalf("its sign-in: %v", l)
	}
	b, _ := os.ReadFile(methods)
	if got := strings.Join(strings.Fields(string(b)), " "); !strings.Contains(got, "logout authenticate session/new") || strings.Contains(got, "prompt") {
		t.Fatalf("its methods: %q", got)
	}
	var latest *machinev1.AgentModelCatalog
	for _, c := range agent("antigravity").ModelCatalogs {
		if c.State == "known" && (latest == nil || c.ObservedAtUnixMs > latest.ObservedAtUnixMs) {
			latest = c
		}
	}
	if latest == nil || len(latest.Models) != 1 || latest.Models[0].Id != "gemini-hydrogen" {
		t.Fatalf("the models it offers now: %v", latest)
	}
	if left, _ := filepath.Glob(filepath.Join(gemini, "antigravity-acp", "conversations", "*")); len(left) > 0 {
		t.Fatalf("the session its models were read from left in its records: %v", left)
	}
}

// reloginWorld is a machine's environment with Claude Code signed in as
// first@example.com, whose `auth login` signs it in as second@example.com
// (`auth logout` and `auth login` noted in <dir>/log), and Antigravity's
// server (the scripted agent) taking ACP's logout, keeping its sign-in where
// GEMINI_HOME says and offering the models <dir>/models names (none:
// gemini-hydrogen), its methods noted in <dir>/methods.log (工单 #238).
func reloginWorld(t *testing.T) (env []string, dir string) {
	t.Helper()
	dir = t.TempDir()
	os.WriteFile(filepath.Join(dir, "signed-in"), nil, 0o644)
	os.WriteFile(filepath.Join(dir, "email"), []byte("first@example.com"), 0o644)
	os.WriteFile(filepath.Join(dir, "next-email"), []byte("second@example.com"), 0o644)
	claude := filepath.Join(dir, "claude")
	os.WriteFile(claude, []byte(`#!/bin/sh
cd '`+dir+`'
case "$1 $2" in
"--version ") echo "2.1.330 (Claude Code)";;
"auth status") if [ -f signed-in ]; then echo "{\"loggedIn\":true,\"authMethod\":\"claude.ai\",\"email\":\"$(cat email)\"}"; else echo '{"loggedIn":false}'; fi;;
"auth logout") rm -f signed-in; echo "auth logout" >> log;;
"auth login") echo "auth login" >> log; sleep 1; [ -f next-email ] && mv next-email email; touch signed-in;;
esac
`), 0o755)
	gemini := t.TempDir()
	os.Mkdir(filepath.Join(gemini, "antigravity-acp"), 0o700)
	os.WriteFile(filepath.Join(gemini, "antigravity-acp", "settings.json"), []byte(`{"auth":{"type":"oauth-personal"}}`), 0o600)
	agy := filepath.Join(dir, "antigravity")
	os.WriteFile(agy, []byte("#!/bin/sh\n"+
		"export FAKE_ACP_AUTH=oauth-personal FAKE_ACP_AUTH_HOME=1 FAKE_ACP_LOGOUT=1 FAKE_ACP_CONFIG=1\n"+
		"export FAKE_ACP_AGY_STORE=\"$GEMINI_HOME\" FAKE_ACP_LOG='"+filepath.Join(dir, "methods.log")+"'\n"+
		"export FAKE_ACP_MODELS=\"$(cat '"+filepath.Join(dir, "models")+"' 2>/dev/null || echo gemini-hydrogen)\"\n"+
		"exec '"+filepath.Join(binaries(t), "fakeacp")+"' \"$@\"\n"), 0o755)
	return []string{"AIDE_CLAUDE_BIN=" + claude, "GEMINI_HOME=" + gemini, "AIDE_ANTIGRAVITY_BIN=" + agy, "FAKE_ACP_STATE=" + t.TempDir()}, dir
}
