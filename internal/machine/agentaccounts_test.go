package machine

import (
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"connectrpc.com/connect"

	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/provider"
	"github.com/samir2015dzh/aide/internal/provider/acp"
	"github.com/samir2015dzh/aide/internal/reason"
)

// accountWorld is a machine with Antigravity's server (the scripted agent)
// keeping its sign-in where GEMINI_HOME says, as the real one does; home
// is its normal folder, where it is signed out.
func accountWorld(t *testing.T) (h *harness, home string) {
	bin := fakeACP(t)
	home = t.TempDir()
	os.MkdirAll(filepath.Join(home, "antigravity-acp"), 0o700)
	os.WriteFile(filepath.Join(home, "antigravity-acp", "settings.json"), []byte(`{"auth":{"type":""}}`), 0o600)
	t.Setenv("GEMINI_HOME", home)
	t.Setenv("FAKE_ACP_STATE", t.TempDir())
	t.Setenv("FAKE_ACP_AUTH", "oauth-personal")
	t.Setenv("FAKE_ACP_AUTH_HOME", "1")
	prov := &acp.Provider{Agent: acp.Agent{Name: "antigravity", Command: "fakeacp", Args: []string{"acp"}}, Binary: bin}
	return newHarnessWith(t, DefaultLimits(), map[string]provider.Provider{"antigravity": prov}), home
}

func (h *harness) change(req *machinev1.ChangeAgentAccountRequest) *machinev1.AgentAccount {
	h.t.Helper()
	res, err := h.n.ChangeAgentAccount(req)
	if err != nil {
		h.t.Fatal(err)
	}
	return res.Account
}

func (h *harness) addAccount(agent, label string) *machinev1.AgentAccount {
	h.t.Helper()
	return h.change(&machinev1.ChangeAgentAccountRequest{Agent: agent, Change: &machinev1.ChangeAgentAccountRequest_Add{Add: label}})
}

func (h *harness) selectAccount(agent, id string) {
	h.t.Helper()
	h.change(&machinev1.ChangeAgentAccountRequest{Agent: agent, Change: &machinev1.ChangeAgentAccountRequest_Select{Select: id}})
}

// agentStatus is agent's status, once its check under way ended.
func (h *harness) agentStatus(agent string) *machinev1.AgentStatus {
	h.t.Helper()
	for deadline := time.Now().Add(20 * time.Second); ; time.Sleep(20 * time.Millisecond) {
		for _, a := range h.n.Status().Agents {
			if a.Name == agent && !a.Checking {
				return a
			}
		}
		if time.Now().After(deadline) {
			h.t.Fatalf("%s is still being checked", agent)
		}
	}
}

// TestAccountsAreKept (工单 #191): an account is added with its own empty
// folder under the data folder, renamed, selected, and all of it is kept
// across a restart, the agent pointed at the active one's folder again;
// a label must be one short line, and an agent that takes no folder takes
// no accounts.
func TestAccountsAreKept(t *testing.T) {
	data := t.TempDir()
	prov := func() *acp.Provider {
		return &acp.Provider{Agent: acp.Agent{Name: "antigravity", Command: "fakeacp"}, Binary: filepath.Join(t.TempDir(), "none")}
	}
	p := prov()
	n, err := Open(Config{DataDir: data, Providers: map[string]provider.Provider{"antigravity": p, "gemini": &acp.Provider{Agent: acp.Agent{Name: "gemini"}}}})
	if err != nil {
		t.Fatal(err)
	}
	res, err := n.ChangeAgentAccount(&machinev1.ChangeAgentAccountRequest{Agent: "antigravity", Change: &machinev1.ChangeAgentAccountRequest_Add{Add: " 工作号 "}})
	if err != nil {
		t.Fatal(err)
	}
	a := res.Account
	if a.Label != "工作号" || a.Dir != filepath.Join(data, "accounts", "antigravity", a.Id) || !accountIDRE.MatchString(a.Id) {
		t.Fatalf("added: %+v", a)
	}
	if entries, err := os.ReadDir(a.Dir); err != nil || len(entries) != 0 {
		t.Fatalf("its folder is made, empty: %v %v", entries, err)
	}
	for _, bad := range []string{"", "  ", "a\nb", strings.Repeat("名", accountLabelMax+1)} {
		if _, err := n.ChangeAgentAccount(&machinev1.ChangeAgentAccountRequest{Agent: "antigravity", Change: &machinev1.ChangeAgentAccountRequest_Add{Add: bad}}); reason.Of(err) != "account_label" {
			t.Fatalf("label %q: %v", bad, err)
		}
	}
	if _, err := n.ChangeAgentAccount(&machinev1.ChangeAgentAccountRequest{Agent: "gemini", Change: &machinev1.ChangeAgentAccountRequest_Add{Add: "x"}}); reason.Of(err) != "account_agent" {
		t.Fatalf("an agent without a folder: %v", err)
	}
	if _, err := n.ChangeAgentAccount(&machinev1.ChangeAgentAccountRequest{Agent: "antigravity", Change: &machinev1.ChangeAgentAccountRequest_Rename{Rename: &machinev1.AgentAccountLabel{Id: a.Id, Label: "私人号"}}}); err != nil {
		t.Fatal(err)
	}
	if _, err := n.ChangeAgentAccount(&machinev1.ChangeAgentAccountRequest{Agent: "antigravity", Change: &machinev1.ChangeAgentAccountRequest_Select{Select: a.Id}}); err != nil {
		t.Fatal(err)
	}
	if p.HomeDir() != a.Dir {
		t.Fatalf("the agent's folder: %q", p.HomeDir())
	}
	n.Close()

	p = prov()
	n, err = Open(Config{DataDir: data, Providers: map[string]provider.Provider{"antigravity": p}})
	if err != nil {
		t.Fatal(err)
	}
	defer n.Close()
	if p.HomeDir() != a.Dir {
		t.Fatalf("after a restart, the agent's folder: %q", p.HomeDir())
	}
	n.mu.Lock()
	list, active, variable := n.accountsStatusLocked("antigravity")
	n.mu.Unlock()
	if len(list) != 2 || list[0].Id != "" || list[1].Id != a.Id || list[1].Label != "私人号" || active != a.Id || variable != "GEMINI_HOME" {
		t.Fatalf("after a restart: %v active %q %q", list, active, variable)
	}
}

// TestRemoveDeletesOnlyItsFolder (工单 #191): removing an account deletes
// the folder Aide made for it and nothing else: not another account's,
// not what a link inside it points to; an id that is not Aide's own is
// never taken for a path, and the active account is not removed.
func TestRemoveDeletesOnlyItsFolder(t *testing.T) {
	h, _ := accountWorld(t)
	keep, gone := h.addAccount("antigravity", "留着"), h.addAccount("antigravity", "删掉")
	outside := t.TempDir()
	os.WriteFile(filepath.Join(outside, "precious"), []byte("x"), 0o600)
	os.WriteFile(filepath.Join(gone.Dir, "its-own"), []byte("x"), 0o600)
	if err := os.Symlink(outside, filepath.Join(gone.Dir, "link")); err != nil {
		t.Fatal(err)
	}
	for _, id := range []string{"", "..", "../" + filepath.Base(keep.Dir), "0123456789abcdef/../..", strings.ToUpper(gone.Id)} {
		if _, err := h.n.ChangeAgentAccount(&machinev1.ChangeAgentAccountRequest{Agent: "antigravity", Change: &machinev1.ChangeAgentAccountRequest_Remove{Remove: id}}); connect.CodeOf(err) != connect.CodeNotFound {
			t.Fatalf("remove %q: %v", id, err)
		}
	}
	if err := removeAccountDir(h.n.accountsRoot(), "..", gone.Id); err == nil {
		t.Fatal("an agent name that leaves the accounts' folder")
	}
	h.selectAccount("antigravity", keep.Id)
	if _, err := h.n.ChangeAgentAccount(&machinev1.ChangeAgentAccountRequest{Agent: "antigravity", Change: &machinev1.ChangeAgentAccountRequest_Remove{Remove: keep.Id}}); reason.Of(err) != "account_active" {
		t.Fatalf("removing the active one: %v", err)
	}
	h.change(&machinev1.ChangeAgentAccountRequest{Agent: "antigravity", Change: &machinev1.ChangeAgentAccountRequest_Remove{Remove: gone.Id}})
	if _, err := os.Stat(gone.Dir); !os.IsNotExist(err) {
		t.Fatalf("its folder is still there: %v", err)
	}
	if _, err := os.Stat(filepath.Join(outside, "precious")); err != nil {
		t.Fatalf("what a link in it pointed to was deleted: %v", err)
	}
	if _, err := os.Stat(keep.Dir); err != nil {
		t.Fatalf("another account's folder was deleted: %v", err)
	}
	if a := h.agentStatus("antigravity"); len(a.Accounts) != 2 || a.Accounts[1].Id != keep.Id {
		t.Fatalf("after removing it: %v", a.Accounts)
	}
}

// TestSessionsKeepTheirAccount (工单 #191): a session started after the
// owner selected an account runs with that account's folder; one started
// before, or after going back to the system default, with the agent's own;
// and a session keeps its account when its process starts again, whatever
// is active then. One whose account was removed since does not start with
// another.
func TestSessionsKeepTheirAccount(t *testing.T) {
	h, home := accountWorld(t)
	said := func(id string) string {
		h.t.Helper()
		h.wait(id, idle)
		all := h.saidAll(id)
		return all[len(all)-1]
	}
	// The scripted server answers only once signed in: each folder is.
	keepSignIn := func(dir string) {
		os.MkdirAll(filepath.Join(dir, "antigravity-acp"), 0o700)
		os.WriteFile(filepath.Join(dir, "antigravity-acp", "settings.json"), []byte(`{"auth":{"type":"oauth-personal"}}`), 0o600)
	}
	keepSignIn(home)
	before := h.startAntigravity("env GEMINI_HOME")
	if got := said(before); got != "env: GEMINI_HOME="+home {
		t.Fatalf("before any account: %q", got)
	}
	work := h.addAccount("antigravity", "工作号")
	keepSignIn(work.Dir)
	h.selectAccount("antigravity", work.Id)
	after := h.startAntigravity("env GEMINI_HOME")
	if got := said(after); got != "env: GEMINI_HOME="+work.Dir {
		t.Fatalf("after selecting the account: %q", got)
	}
	h.selectAccount("antigravity", "")
	back := h.startAntigravity("env GEMINI_HOME")
	if got := said(back); got != "env: GEMINI_HOME="+home {
		t.Fatalf("back on the system default: %q", got)
	}
	// Its process ends (as idle ones do) and starts again for the next turn.
	h.stopProcess(after)
	h.send(after, "env GEMINI_HOME")
	if got := said(after); got != "env: GEMINI_HOME="+work.Dir {
		t.Fatalf("its account, resumed while another is active: %q", got)
	}
	h.stopProcess(after)
	h.change(&machinev1.ChangeAgentAccountRequest{Agent: "antigravity", Change: &machinev1.ChangeAgentAccountRequest_Remove{Remove: work.Id}})
	h.send(after, "env GEMINI_HOME")
	if f := h.wait(after, crashed).Progress.LastFailure; !strings.Contains(f.GetMessage(), "account this session started with was removed") {
		t.Fatalf("its account removed: %v", f)
	}
	if strings.Contains(strings.Join(h.saidAll(after), "\n"), home) {
		t.Fatalf("it ran with another account: %v", h.saidAll(after))
	}
}

// TestSwitchingChecksAgain (工单 #191): the owner signs in to an account
// from Aide while another is active, and the agent writes its sign-in in
// that account's folder; selecting it checks the agent again at once, now
// signed in, and going back to the system default checks again, signed
// out there. Each account's row says what its last check found.
func TestSwitchingChecksAgain(t *testing.T) {
	h, home := accountWorld(t)
	if a := h.agentStatus("antigravity"); a.LoggedIn || a.ActiveAccount != "" || len(a.Accounts) != 1 {
		t.Fatalf("at first: %+v", a)
	}
	work := h.addAccount("antigravity", "工作号")
	st, err := h.n.StartAgentLoginTo("antigravity", work.Id, false, "", false)
	if err != nil || st.Account != work.Id {
		t.Fatalf("sign-in: %+v %v", st, err)
	}
	for deadline := time.Now().Add(20 * time.Second); ; time.Sleep(20 * time.Millisecond) {
		h.n.mu.Lock()
		st = h.n.loginOfLocked("antigravity")
		h.n.mu.Unlock()
		if st.State != machinev1.AgentLoginState_AGENT_LOGIN_STATE_WAITING {
			break
		}
		if time.Now().After(deadline) {
			t.Fatal("the sign-in did not end")
		}
	}
	if st.State != machinev1.AgentLoginState_AGENT_LOGIN_STATE_SUCCEEDED || st.Account != work.Id {
		t.Fatalf("sign-in ended: %+v", st)
	}
	if _, err := os.Stat(filepath.Join(work.Dir, "antigravity-acp", "settings.json")); err != nil {
		t.Fatalf("the agent kept no sign-in in the account's folder: %v", err)
	}
	a := h.agentStatus("antigravity")
	if a.LoggedIn || a.Accounts[1].SignIn != machinev1.AgentAccountSignIn_AGENT_ACCOUNT_SIGN_IN_SIGNED_IN {
		t.Fatalf("signed in to the account, the system default still active: %+v", a)
	}

	h.selectAccount("antigravity", work.Id)
	a = h.agentStatus("antigravity")
	if !a.LoggedIn || a.ActiveAccount != work.Id {
		t.Fatalf("after selecting it: %+v", a)
	}
	h.selectAccount("antigravity", "")
	a = h.agentStatus("antigravity")
	if a.LoggedIn || a.ActiveAccount != "" || a.Accounts[0].SignIn != machinev1.AgentAccountSignIn_AGENT_ACCOUNT_SIGN_IN_SIGNED_OUT || a.Accounts[1].SignIn != machinev1.AgentAccountSignIn_AGENT_ACCOUNT_SIGN_IN_SIGNED_IN {
		t.Fatalf("back on the system default: %+v", a)
	}
	if b, _ := os.ReadFile(filepath.Join(home, "antigravity-acp", "settings.json")); string(b) != `{"auth":{"type":""}}` {
		t.Fatalf("the system default's folder changed: %s", b)
	}
}

// TestAccountUsageAndModelsStayApart (工单 #191): what was kept of an
// agent's plan usage and models for one account never shows for another:
// switching shows the new account's own (none yet), and switching back
// the first's again.
func TestAccountUsageAndModelsStayApart(t *testing.T) {
	h, _ := accountWorld(t)
	n := h.n
	n.noteCheckedUsage("antigravity", "antigravity", provider.Info{PlanUsage: &provider.PlanUsage{At: time.Now(), Windows: []provider.UsageWindow{{Key: "weekly", Utilization: 40}}}})
	n.keep("antigravity", keptModels{Version: "1", Models: []provider.Model{{ID: "default-model"}}})
	work := h.addAccount("antigravity", "工作号")
	h.selectAccount("antigravity", work.Id)
	if u := h.agentStatus("antigravity").Usage; u != nil {
		t.Fatalf("the system default's usage shows for the account: %v", u)
	}
	if k, ok := n.keptFor(n.activeKey("antigravity")); ok && len(k.Models) > 0 && k.Models[0].ID == "default-model" {
		t.Fatalf("the system default's models stand for the account: %+v", k)
	}
	n.noteCheckedUsage("antigravity", "antigravity", provider.Info{PlanUsage: &provider.PlanUsage{At: time.Now(), Windows: []provider.UsageWindow{{Key: "weekly", Utilization: 99}}}})
	if u := h.agentStatus("antigravity").Usage; u != nil {
		t.Fatalf("a check for the system default's taken as the account's: %v", u)
	}
	h.selectAccount("antigravity", "")
	if u := h.agentStatus("antigravity").Usage; len(u.GetWindows()) != 1 || u.Windows[0].Utilization != 40 {
		t.Fatalf("back on the system default: %v", u)
	}
}

// TestCodexAccountSignsInByCommand (工单 #191): Codex is not signed in from
// Aide; an account of it says the command the owner runs on the machine,
// with its folder.
func TestCodexAccountSignsInByCommand(t *testing.T) {
	if got := loginCommand("codex", "/data/accounts/codex/0123456789abcdef", "linux"); got != "CODEX_HOME='/data/accounts/codex/0123456789abcdef' codex login" {
		t.Fatal(got)
	}
	if got := loginCommand("codex", `C:\Aide's\accounts\codex\0123456789abcdef`, "windows"); got != `$env:CODEX_HOME='C:\Aide''s\accounts\codex\0123456789abcdef'; codex login` {
		t.Fatal(got)
	}
	if loginCommand("claude", "/x", "linux") != "" || loginCommand("codex", "", "linux") != "" {
		t.Fatal("only Codex's accounts")
	}
	if _, err := (&Machine{}).StartAgentLoginTo("codex", "", false, "", false); connect.CodeOf(err) != connect.CodeUnimplemented {
		t.Fatalf("Codex's sign-in from Aide: %v", err)
	}
}

// TestRemoveWaitsForWork (工单 #191): an account a session is at work with
// is not removed; once its sessions are idle, removing it lets go of their
// kept processes, which ran in its folder, and deletes the folder.
func TestRemoveWaitsForWork(t *testing.T) {
	h, home := accountWorld(t)
	os.WriteFile(filepath.Join(home, "antigravity-acp", "settings.json"), []byte(`{"auth":{"type":"oauth-personal"}}`), 0o600)
	work := h.addAccount("antigravity", "工作号")
	os.MkdirAll(filepath.Join(work.Dir, "antigravity-acp"), 0o700)
	os.WriteFile(filepath.Join(work.Dir, "antigravity-acp", "settings.json"), []byte(`{"auth":{"type":"oauth-personal"}}`), 0o600)
	h.selectAccount("antigravity", work.Id)
	idleOne := h.startAntigravity("say 好")
	h.wait(idleOne, idle)
	busy := h.startAntigravity("tool-sleep 4s")
	for deadline := time.Now().Add(15 * time.Second); h.lastStatus(busy) != sessionv1.SessionStatus_SESSION_STATUS_RUNNING; time.Sleep(20 * time.Millisecond) {
		if time.Now().After(deadline) {
			t.Fatalf("it never ran:\n%s", h.dump(busy))
		}
	}
	h.selectAccount("antigravity", "")
	remove := &machinev1.ChangeAgentAccountRequest{Agent: "antigravity", Change: &machinev1.ChangeAgentAccountRequest_Remove{Remove: work.Id}}
	if _, err := h.n.ChangeAgentAccount(remove); reason.Of(err) != "account_in_use" {
		t.Fatalf("while a session is at work with it: %v", err)
	}
	if !h.agentRunning(idleOne) {
		t.Fatal("an idle session's process was let go though nothing was removed")
	}
	h.wait(busy, idle)
	h.change(remove)
	if h.agentRunning(idleOne) || h.agentRunning(busy) {
		t.Fatal("its sessions' processes are still kept")
	}
	if _, err := os.Stat(work.Dir); !os.IsNotExist(err) {
		t.Fatalf("its folder: %v", err)
	}
}
