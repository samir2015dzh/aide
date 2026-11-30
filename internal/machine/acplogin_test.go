package machine

import (
	"testing"
	"time"

	"connectrpc.com/connect"

	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	"github.com/samir2015dzh/aide/internal/provider"
	"github.com/samir2015dzh/aide/internal/provider/acp"
	"github.com/samir2015dzh/aide/internal/reason"
)

// TestAntigravityLoginFromAide (工单 #183): Antigravity's ACP server signs
// in from Aide, as `aide agent login antigravity` does: the address it
// prints goes to the owner's devices, it takes no code (it finishes in the
// browser), it can be cancelled, and once its server took the sign-in the
// agent is signed in.
func TestAntigravityLoginFromAide(t *testing.T) {
	bin := fakeACP(t)
	t.Setenv("FAKE_ACP_STATE", t.TempDir())
	t.Setenv("GEMINI_HOME", t.TempDir()) // no ACP sign-in on file: unconfirmed
	t.Setenv("FAKE_ACP_AUTH", "oauth-personal")
	t.Setenv("FAKE_ACP_AUTH_WAIT", "1") // prints its address, then waits for the owner
	prov := &acp.Provider{Agent: acp.Agent{Name: "antigravity", Command: "fakeacp", Args: []string{"acp"}}, Binary: bin}
	h := newHarnessWith(t, DefaultLimits(), map[string]provider.Provider{"antigravity": prov})
	n := h.n
	state := func() *machinev1.AgentLogin {
		n.mu.Lock()
		defer n.mu.Unlock()
		return n.loginOfLocked("antigravity")
	}
	until := func(what string, ok func(*machinev1.AgentLogin) bool) *machinev1.AgentLogin {
		t.Helper()
		for deadline := time.Now().Add(20 * time.Second); ; time.Sleep(50 * time.Millisecond) {
			if s := state(); s != nil && ok(s) {
				return s
			}
			if time.Now().After(deadline) {
				t.Fatalf("%s: %+v", what, state())
			}
		}
	}

	st, err := n.StartAgentLogin("antigravity", false)
	if err != nil || st.State != machinev1.AgentLoginState_AGENT_LOGIN_STATE_WAITING || !st.NoCode {
		t.Fatalf("start: %+v %v", st, err)
	}
	until("its address", func(s *machinev1.AgentLogin) bool { return s.Url == "https://example.test/login" })
	if _, err := n.StartAgentLogin("antigravity", false, "a-code"); reason.Of(err) != "login_no_code" || connect.CodeOf(err) != connect.CodeFailedPrecondition {
		t.Fatalf("a code: %v", err)
	}
	if _, err := n.StartAgentLogin("antigravity", true); err != nil {
		t.Fatal(err)
	}
	until("cancelled", func(s *machinev1.AgentLogin) bool {
		return s.State == machinev1.AgentLoginState_AGENT_LOGIN_STATE_CANCELLED
	})

	t.Setenv("FAKE_ACP_AUTH_WAIT", "0") // the owner signs in at once
	if _, err := n.StartAgentLogin("antigravity", false); err != nil {
		t.Fatal(err)
	}
	until("signed in", func(s *machinev1.AgentLogin) bool {
		return s.State == machinev1.AgentLoginState_AGENT_LOGIN_STATE_SUCCEEDED
	})
	n.mu.Lock()
	i := n.infos["antigravity"]
	n.mu.Unlock()
	if !i.LoggedIn || i.LoginUnconfirmed {
		t.Fatalf("after signing in: %+v", i)
	}
	for _, a := range n.Status().Agents {
		if a.Name == "antigravity" && (a.Login.GetState() != machinev1.AgentLoginState_AGENT_LOGIN_STATE_SUCCEEDED || !a.Capabilities.GetLoginInAide()) {
			t.Fatalf("its status: login %+v, capabilities %+v", a.Login, a.Capabilities)
		}
	}
}
