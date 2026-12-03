package machine

import (
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"connectrpc.com/connect"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	"github.com/samir2015dzh/aide/internal/provider"
	"github.com/samir2015dzh/aide/internal/provider/acp"
	"github.com/samir2015dzh/aide/internal/provider/claude"
	"github.com/samir2015dzh/aide/internal/reason"
)

// loginUntil waits for agent's sign-in from Aide to be as ok says.
func loginUntil(t *testing.T, n *Machine, agent, what string, ok func(*machinev1.AgentLogin) bool) *machinev1.AgentLogin {
	t.Helper()
	for deadline := time.Now().Add(30 * time.Second); ; time.Sleep(50 * time.Millisecond) {
		n.mu.Lock()
		l := n.loginOfLocked(agent)
		n.mu.Unlock()
		if l != nil && ok(l) {
			return l
		}
		if time.Now().After(deadline) {
			t.Fatalf("%s: %+v", what, l)
		}
	}
}

func agentStatus(n *Machine, p *Principal, agent string) *machinev1.AgentStatus {
	for _, a := range n.statusFor(p).Agents {
		if a.Name == agent {
			return a
		}
	}
	return nil
}

var ownerView = &Principal{Kind: PrincipalOwner}

// TestClaudeRelogin (工单 #238): Claude Code's entry says the account it is
// signed in to, as `claude auth status` says it (the owner's devices only);
// a relogin signs it out (`claude auth logout`) and in afresh, and once it
// is, its models are read again and the machine's default model, no longer
// offered, is said gone at once. A sign-out that fails starts no sign-in
// and leaves it as it was, said why.
func TestClaudeRelogin(t *testing.T) {
	dir := t.TempDir()
	t.Setenv(fakeClaudeDir, dir)
	self, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	file := func(name, text string) { os.WriteFile(filepath.Join(dir, name), []byte(text), 0o600) }
	file("signed-in", "")
	file("email", "first@example.com")
	file("mode", "ok")
	h := newHarnessWith(t, DefaultLimits(), map[string]provider.Provider{"claude": &claude.Provider{Binary: self}})
	n := h.n
	<-n.CheckAgentsOnPurpose()
	if a := agentStatus(n, ownerView, "claude"); a.SignedInAs != "first@example.com" || !a.Capabilities.GetRelogin() {
		t.Fatalf("the owner's view: %q, capabilities %+v", a.SignedInAs, a.Capabilities)
	}
	if a := agentStatus(n, &Principal{Kind: PrincipalClient}, "claude"); a.SignedInAs != "" {
		t.Fatalf("a client sees the owner's account: %q", a.SignedInAs)
	}

	// Its sign-out fails: nothing started, still signed in, said why.
	file("logout-fails", "")
	if _, err := n.StartAgentLoginTo("claude", "", false, "", true); reason.Of(err) != "logout_failed" || !strings.Contains(err.Error(), "network unreachable") {
		t.Fatalf("a sign-out that failed: %v", err)
	}
	if _, err := os.Stat(filepath.Join(dir, "signed-in")); err != nil {
		t.Fatal("signed out by a sign-out that failed")
	}
	os.Remove(filepath.Join(dir, "logout-fails"))

	n.mu.Lock()
	n.defaults["claude"] = &identityv1.AgentDefaults{Agent: "claude", Model: "claude-retired-9"}
	n.mu.Unlock()
	file("next-email", "second@example.com")
	st, err := n.StartAgentLoginTo("claude", "", false, "", true)
	if err != nil || st.State != machinev1.AgentLoginState_AGENT_LOGIN_STATE_WAITING || !st.Relogin {
		t.Fatalf("relogin started: %+v %v", st, err)
	}
	l := loginUntil(t, n, "claude", "signed in again", func(l *machinev1.AgentLogin) bool {
		return l.State == machinev1.AgentLoginState_AGENT_LOGIN_STATE_SUCCEEDED
	})
	if !l.Relogin || l.ModelGone != "claude-retired-9" || l.ModelsStale {
		t.Fatalf("after the relogin: %+v", l)
	}
	if b, _ := os.ReadFile(filepath.Join(dir, "log")); string(b) != "auth logout\nauth login\n" {
		t.Fatalf("ran: %q", b)
	}
	if a := agentStatus(n, ownerView, "claude"); a.SignedInAs != "second@example.com" || !a.LoggedIn {
		t.Fatalf("after the relogin: %q signed in %v", a.SignedInAs, a.LoggedIn)
	}

	// A default the new account still offers is not said gone.
	n.mu.Lock()
	n.defaults["claude"] = &identityv1.AgentDefaults{Agent: "claude", Model: "opus"}
	n.mu.Unlock()
	file("next-email", "third@example.com")
	if _, err := n.StartAgentLoginTo("claude", "", false, "", true); err != nil {
		t.Fatal(err)
	}
	loginUntil(t, n, "claude", "signed in a third time", func(l *machinev1.AgentLogin) bool {
		return l.State == machinev1.AgentLoginState_AGENT_LOGIN_STATE_SUCCEEDED && l.ModelGone == "" && !l.ModelsStale
	})
}

// TestAntigravityRelogin (工单 #238): Antigravity's ACP server names no
// account (said so, not left blank: signed_in_as stays ""); a relogin signs
// it out with ACP's logout and in afresh with authenticate, then reads the
// models the new account offers from a session that is never prompted and
// is taken out of the server's records again; the machine's default model
// no longer offered is said gone. A server that offers no logout is not
// claimed to relogin, and one asked to anyway fails, said why, still signed
// in.
func TestAntigravityRelogin(t *testing.T) {
	bin := fakeACP(t)
	gemini := t.TempDir()
	log := filepath.Join(t.TempDir(), "methods.log")
	t.Setenv("FAKE_ACP_STATE", t.TempDir())
	t.Setenv("GEMINI_HOME", gemini)
	t.Setenv("FAKE_ACP_AUTH", "oauth-personal")
	t.Setenv("FAKE_ACP_AUTH_HOME", "1")
	t.Setenv("FAKE_ACP_AUTH_WAIT", "0")
	t.Setenv("FAKE_ACP_CONFIG", "1")
	t.Setenv("FAKE_ACP_AGY_STORE", gemini) // its sessions' records where its server keeps them
	t.Setenv("FAKE_ACP_LOG", log)
	t.Setenv("FAKE_ACP_MODELS", "gemini-neon,gemini-hydrogen")
	t.Setenv("FAKE_ACP_LOGOUT", "1")
	prov := &acp.Provider{Agent: acp.Agent{Name: "antigravity", Command: "fakeacp", Args: []string{"acp"}}, Binary: bin}
	h := newHarnessWith(t, DefaultLimits(), map[string]provider.Provider{"antigravity": prov})
	n := h.n
	if _, err := n.StartAgentLogin("antigravity", false); err != nil {
		t.Fatal(err)
	}
	loginUntil(t, n, "antigravity", "signed in", func(l *machinev1.AgentLogin) bool {
		return l.State == machinev1.AgentLoginState_AGENT_LOGIN_STATE_SUCCEEDED
	})
	a := agentStatus(n, ownerView, "antigravity")
	if !a.LoggedIn || a.SignedInAs != "" || !a.Capabilities.GetRelogin() {
		t.Fatalf("signed in: %v as %q, capabilities %+v", a.LoggedIn, a.SignedInAs, a.Capabilities)
	}

	// Another account, which offers hydrogen alone (neon taken away).
	n.mu.Lock()
	n.defaults["antigravity"] = &identityv1.AgentDefaults{Agent: "antigravity", Model: "gemini-neon"}
	n.mu.Unlock()
	t.Setenv("FAKE_ACP_MODELS", "gemini-hydrogen")
	os.Remove(log)
	st, err := n.StartAgentLoginTo("antigravity", "", false, "", true)
	if err != nil || !st.Relogin || !st.NoCode {
		t.Fatalf("relogin started: %+v %v", st, err)
	}
	l := loginUntil(t, n, "antigravity", "signed in again", func(l *machinev1.AgentLogin) bool {
		return l.State == machinev1.AgentLoginState_AGENT_LOGIN_STATE_SUCCEEDED
	})
	if !l.Relogin || l.ModelGone != "gemini-neon" || l.ModelsStale {
		t.Fatalf("after the relogin: %+v", l)
	}
	b, _ := os.ReadFile(log)
	// Its check follows (initialize again); nothing is ever prompted.
	if got := strings.Join(strings.Fields(string(b)), " "); !strings.HasPrefix(got, "initialize logout authenticate session/new") || strings.Contains(got, "prompt") {
		t.Fatalf("its methods: %q", got)
	}
	var latest []string
	for _, c := range agentStatus(n, ownerView, "antigravity").ModelCatalogs {
		if c.State == "known" {
			latest = latest[:0]
			for _, m := range c.Models {
				latest = append(latest, m.Id)
			}
		}
	}
	if strings.Join(latest, ",") != "gemini-hydrogen" {
		t.Fatalf("the models read again: %v", latest)
	}
	if left, _ := filepath.Glob(filepath.Join(gemini, "antigravity-acp", "conversations", "*")); len(left) > 0 {
		t.Fatalf("the session the models were read from left in its records: %v", left)
	}

	// Its server offers no logout: not claimed, and refused if asked.
	t.Setenv("FAKE_ACP_LOGOUT", "")
	<-n.CheckAgentsOnPurpose()
	if a := agentStatus(n, ownerView, "antigravity"); a.Capabilities.GetRelogin() {
		t.Fatalf("relogin claimed without a logout: %+v", a.Capabilities)
	}
	if _, err := n.StartAgentLoginTo("antigravity", "", false, "", true); err != nil {
		t.Fatal(err)
	}
	loginUntil(t, n, "antigravity", "failed without a logout", func(l *machinev1.AgentLogin) bool {
		return l.State == machinev1.AgentLoginState_AGENT_LOGIN_STATE_FAILED && strings.Contains(l.Detail, acp.ErrNoLogout.Error())
	})
	if a := agentStatus(n, ownerView, "antigravity"); !a.LoggedIn {
		t.Fatal("signed out by a relogin its server could not do")
	}
	// Codex has no relogin from Aide.
	if _, err := n.StartAgentLoginTo("codex", "", false, "", true); connect.CodeOf(err) != connect.CodeUnimplemented {
		t.Fatalf("codex: %v", err)
	}
}
