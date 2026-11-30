package machine

import (
	"context"
	"errors"
	"os"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"connectrpc.com/connect"

	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/provider"
	"github.com/samir2015dzh/aide/internal/provider/claude"
)

// Switching or removing an account while something of the agent is under
// way (工单 #191, docs/agent-accounts.md §3, §4).

// homedFake is Antigravity signed in only in its normal home, each check
// telling whose models it found; while hold is set a check under the
// normal home waits for release, and finds the held check's models.
type homedFake struct {
	provider.Home
	hold    atomic.Bool
	entered chan struct{}
	release chan struct{}
}

func (p *homedFake) Name() string    { return "antigravity" }
func (p *homedFake) HomeVar() string { return "GEMINI_HOME" }
func (p *homedFake) Discover(ctx context.Context) provider.Info {
	home := p.HomeDir()
	model := "model-of-default"
	if home != "" {
		model = "model-of-account"
	}
	if home == "" && p.hold.Load() {
		p.entered <- struct{}{}
		<-p.release
		model = "model-of-held-check"
	}
	return provider.Info{Name: "antigravity", Available: true, Binary: "/x", Version: "1", LoggedIn: home == "",
		Models: []provider.Model{{ID: model}}}
}
func (p *homedFake) Start(ctx context.Context, spec provider.StartSpec) (provider.Session, error) {
	return nil, context.Canceled
}

func newHomedFake() *homedFake {
	return &homedFake{entered: make(chan struct{}), release: make(chan struct{})}
}

func accountRow(a *machinev1.AgentStatus, id string) *machinev1.AgentAccount {
	for _, x := range a.Accounts {
		if x.Id == id {
			return x
		}
	}
	return nil
}

// TestStaleCheckNotTakenForNewAccount: a check that began under the system
// default and ended after the owner selected another account is not taken
// for it: neither its sign-in nor its models, nor kept as that account's.
func TestStaleCheckNotTakenForNewAccount(t *testing.T) {
	p := newHomedFake()
	h := newHarnessWith(t, DefaultLimits(), map[string]provider.Provider{"antigravity": p})
	if a := h.agentStatus("antigravity"); !a.LoggedIn {
		t.Fatalf("the system default should be signed in: %+v", a)
	}
	p.hold.Store(true)
	done := h.n.CheckAgents(true, 0) // under the system default
	<-p.entered
	p.hold.Store(false)
	work := h.addAccount("antigravity", "work")
	h.selectAccount("antigravity", work.Id)
	h.agentStatus("antigravity") // the work account's own check
	close(p.release)
	<-done
	a := h.agentStatus("antigravity")
	if a.ActiveAccount != work.Id {
		t.Fatalf("active %q, want the work account", a.ActiveAccount)
	}
	if a.LoggedIn {
		t.Errorf("the system default's check (signed in) shows for the work account (signed out)")
	}
	if got := modelIDs(a.Models); len(got) != 1 || got[0] != "model-of-account" {
		t.Errorf("models %v, want the work account's", got)
	}
	if row := accountRow(a, work.Id); row.GetSignIn() != machinev1.AgentAccountSignIn_AGENT_ACCOUNT_SIGN_IN_SIGNED_OUT {
		t.Errorf("work account's row %v, want signed out", row.GetSignIn())
	}
	// Leaving it keeps what its own check found, not the stale one.
	h.selectAccount("antigravity", "")
	a = h.agentStatus("antigravity")
	if row := accountRow(a, work.Id); row.GetSignIn() != machinev1.AgentAccountSignIn_AGENT_ACCOUNT_SIGN_IN_SIGNED_OUT {
		t.Errorf("work account's kept sign-in %v, want signed out", row.GetSignIn())
	}
}

// TestStaleCheckNotTakenAfterSwitchingBack: a check of the system default
// that outlived a select away and back (A→B→A) is not taken either: the
// active account's own check, begun after, stands.
func TestStaleCheckNotTakenAfterSwitchingBack(t *testing.T) {
	p := newHomedFake()
	h := newHarnessWith(t, DefaultLimits(), map[string]provider.Provider{"antigravity": p})
	h.agentStatus("antigravity")
	work := h.addAccount("antigravity", "work")
	p.hold.Store(true)
	done := h.n.CheckAgents(true, 0)
	<-p.entered
	p.hold.Store(false)
	h.selectAccount("antigravity", work.Id)
	h.selectAccount("antigravity", "")
	h.agentStatus("antigravity")
	close(p.release)
	<-done
	a := h.agentStatus("antigravity")
	if got := modelIDs(a.Models); len(got) != 1 || got[0] != "model-of-default" {
		t.Errorf("models %v, want those of the check begun after switching back", got)
	}
	if k, ok := h.n.keptFor("antigravity"); !ok || len(k.Models) != 1 || k.Models[0].ID != "model-of-default" {
		t.Errorf("kept models %+v, want those of the check begun after switching back", k.Models)
	}
}

// startBlocker is homedFake whose sessions' processes wait for release to
// start, saying first with which GEMINI_HOME.
type startBlocker struct {
	homedFake
	starting chan string
	started  chan struct{}
}

func (p *startBlocker) Start(ctx context.Context, spec provider.StartSpec) (provider.Session, error) {
	home := ""
	for _, e := range spec.Env {
		if v, ok := strings.CutPrefix(e, "GEMINI_HOME="); ok {
			home = v
		}
	}
	p.starting <- home
	<-p.started
	return nil, errors.New("fake start done")
}

// waitNoHolds waits until no account is held (holdAccount).
func waitNoHolds(t *testing.T, n *Machine) {
	t.Helper()
	for deadline := time.Now().Add(5 * time.Second); ; time.Sleep(10 * time.Millisecond) {
		n.mu.Lock()
		held := len(n.accountHolds)
		n.mu.Unlock()
		if held == 0 {
			return
		}
		if time.Now().After(deadline) {
			t.Fatal("an account is still held")
		}
	}
}

// TestRemoveRefusedWhileSessionStarts: an account is not removed while a
// session's agent is starting with its folder (no session process yet for
// releaseAccount to see); once that start ended it can be.
func TestRemoveRefusedWhileSessionStarts(t *testing.T) {
	p := &startBlocker{homedFake: homedFake{entered: make(chan struct{}), release: make(chan struct{})}, starting: make(chan string, 1), started: make(chan struct{})}
	h := newHarnessWith(t, DefaultLimits(), map[string]provider.Provider{"antigravity": p})
	work := h.addAccount("antigravity", "work")
	h.selectAccount("antigravity", work.Id)
	h.agentStatus("antigravity")
	if _, err := h.s.Start(context.Background(), h.p, &sessionv1.StartSessionRequest{ProjectId: "demo", Agent: "antigravity", Prompt: "hi"}); err != nil {
		t.Fatal(err)
	}
	home := <-p.starting
	if home == "" {
		t.Fatal("the session's agent was not given the account's folder")
	}
	h.selectAccount("antigravity", "")
	remove := func() error {
		_, err := h.n.ChangeAgentAccount(&machinev1.ChangeAgentAccountRequest{Agent: "antigravity", Change: &machinev1.ChangeAgentAccountRequest_Remove{Remove: work.Id}})
		return err
	}
	err := remove()
	if connect.CodeOf(err) != connect.CodeFailedPrecondition {
		t.Errorf("removed while a session's agent was starting with it: %v", err)
	}
	if _, serr := os.Stat(home); serr != nil {
		t.Errorf("the account's folder went under the starting agent: %v", serr)
	}
	close(p.started)
	waitNoHolds(t, h.n)
	if err := remove(); err != nil {
		t.Fatalf("once the start ended the account should go: %v", err)
	}
	if _, serr := os.Stat(home); !os.IsNotExist(serr) {
		t.Errorf("the removed account's folder is still there: %v", serr)
	}
}

// TestRemoveRefusedWhileSignInSetsUp: an account a sign-in from Aide is
// setting up for (loginTarget, before it shows in n.logins) is not removed
// under it; one removed first is refused to the sign-in.
func TestRemoveRefusedWhileSignInSetsUp(t *testing.T) {
	h := newHarnessWith(t, DefaultLimits(), map[string]provider.Provider{"antigravity": newHomedFake()})
	h.agentStatus("antigravity")
	work := h.addAccount("antigravity", "work")
	id, dir, release, err := h.n.loginTarget("antigravity", work.Id)
	if err != nil || id != work.Id || dir == "" {
		t.Fatalf("loginTarget: %q %q %v", id, dir, err)
	}
	remove := func() error {
		_, err := h.n.ChangeAgentAccount(&machinev1.ChangeAgentAccountRequest{Agent: "antigravity", Change: &machinev1.ChangeAgentAccountRequest_Remove{Remove: work.Id}})
		return err
	}
	if err := remove(); connect.CodeOf(err) != connect.CodeFailedPrecondition {
		t.Errorf("removed while a sign-in to it was setting up: %v", err)
	}
	release()
	release() // once is enough; twice changes nothing
	if err := remove(); err != nil {
		t.Fatal(err)
	}
	if _, serr := os.Stat(dir); !os.IsNotExist(serr) {
		t.Errorf("the removed account's folder is still there: %v", serr)
	}
	if _, _, _, err := h.n.loginTarget("antigravity", work.Id); connect.CodeOf(err) != connect.CodeNotFound {
		t.Errorf("a sign-in to a removed account: %v", err)
	}
	if _, serr := os.Stat(dir); !os.IsNotExist(serr) {
		t.Errorf("a refused sign-in made the removed account's folder again: %v", serr)
	}
}

// claudeHomedFake is Claude Code signed in in every home; while hold is
// set a check under an added account's folder waits for release.
type claudeHomedFake struct {
	provider.Home
	hold    atomic.Bool
	entered chan struct{}
	release chan struct{}
}

func (p *claudeHomedFake) Name() string    { return "claude" }
func (p *claudeHomedFake) HomeVar() string { return "CLAUDE_CONFIG_DIR" }
func (p *claudeHomedFake) Discover(ctx context.Context) provider.Info {
	if p.HomeDir() != "" && p.hold.Load() {
		p.entered <- struct{}{}
		<-p.release
	}
	return provider.Info{Name: "claude", Available: true, Binary: "/x", Version: "1", LoggedIn: true, Models: []provider.Model{{ID: "m"}}}
}
func (p *claudeHomedFake) Start(ctx context.Context, spec provider.StartSpec) (provider.Session, error) {
	return nil, context.Canceled
}

// TestUsageReadOnceSwitchedAccountChecked: right after switching to an
// added Claude Code account its plan usage is not concluded "signed out"
// while its check is under way (and then left so for usageEvery): it is
// read through Claude Code's /usage once the check found it signed in.
func TestUsageReadOnceSwitchedAccountChecked(t *testing.T) {
	p := &claudeHomedFake{entered: make(chan struct{}, 1), release: make(chan struct{})}
	h := newHarnessWith(t, DefaultLimits(), map[string]provider.Provider{"claude": p})
	n := h.n
	cli := &fakeCLI{}
	cli.set(claude.Usage{FetchedAt: time.Now(), Windows: []claude.Window{{Key: "five_hour", Utilization: 12}}})
	cache := &fakeCache{}
	cache.set(claude.Usage{Unavailable: "no_cache", Detail: "no cache"})
	n.mu.Lock()
	n.usageCLI, n.usageCache = cli, cache
	n.mu.Unlock()
	work := h.addAccount("claude", "work")
	p.hold.Store(true)
	h.selectAccount("claude", work.Id)
	<-p.entered // the account's check is under way
	n.Status()  // the app's watch asks, as it does every second
	for deadline := time.Now().Add(5 * time.Second); ; time.Sleep(10 * time.Millisecond) {
		n.mu.Lock()
		busy := n.usageFetch
		n.mu.Unlock()
		if !busy || time.Now().After(deadline) {
			break
		}
	}
	p.hold.Store(false)
	close(p.release)
	var a *machinev1.AgentStatus
	for deadline := time.Now().Add(5 * time.Second); ; time.Sleep(20 * time.Millisecond) {
		a = h.agentStatus("claude")
		if len(a.Usage.GetWindows()) > 0 || time.Now().After(deadline) {
			break
		}
	}
	if !a.LoggedIn || a.Usage.GetUnavailable() != "" || len(a.Usage.GetWindows()) == 0 || cli.count() == 0 {
		t.Errorf("after switching, plan usage %v (Claude Code's /usage asked %d times), want the account's reading", a.Usage, cli.count())
	}
}

// authFailer is homedFake whose test turn waits for release, then fails
// not signed in.
type authFailer struct {
	homedFake
	starting chan struct{}
	started  chan struct{}
}

func (p *authFailer) Start(ctx context.Context, spec provider.StartSpec) (provider.Session, error) {
	p.starting <- struct{}{}
	<-p.started
	return nil, provider.Fail(sessionv1.FailureKind_FAILURE_KIND_AUTH, "Not logged in")
}

// TestTestAgentSignInKeptForItsAccount: Run Test ran with the account
// active when it began; what it showed of the sign-in is that account's,
// not the one selected while it ran.
func TestTestAgentSignInKeptForItsAccount(t *testing.T) {
	p := &authFailer{homedFake: homedFake{entered: make(chan struct{}), release: make(chan struct{})}, starting: make(chan struct{}), started: make(chan struct{})}
	h := newHarnessWith(t, DefaultLimits(), map[string]provider.Provider{"antigravity": p})
	work := h.addAccount("antigravity", "work")
	done := make(chan struct{})
	go func() { h.n.TestAgent(context.Background(), "antigravity"); close(done) }()
	<-p.starting // a test of the system default
	h.selectAccount("antigravity", work.Id)
	h.agentStatus("antigravity")
	close(p.started)
	<-done
	if seen, ok := h.n.signInKept(accountKey("antigravity", work.Id)); ok {
		t.Errorf("the system default's failed test is kept as the work account's sign-in: %+v", seen)
	}
	if seen, ok := h.n.signInKept("antigravity"); !ok || seen.In {
		t.Errorf("the system default's failed test: kept %+v %v, want signed out", seen, ok)
	}
}
