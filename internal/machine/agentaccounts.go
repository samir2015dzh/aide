package machine

import (
	"cmp"
	"crypto/rand"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"regexp"
	"runtime"
	"slices"
	"strings"
	"sync"
	"time"
	"unicode/utf8"

	"connectrpc.com/connect"
	"google.golang.org/protobuf/types/known/timestamppb"

	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/provider"
	"github.com/samir2015dzh/aide/internal/reason"
)

// Several accounts for one coding agent (工单 #191, docs/agent-accounts.md).
// An account is only a folder: Aide makes it under its data folder
// (accounts/<agent>/<id>) and points the agent's process at it with the
// variable the agent reads its home from (Claude Code's CLAUDE_CONFIG_DIR,
// Codex's CODEX_HOME, Antigravity's GEMINI_HOME); the agent writes its own
// sign-in there when the owner signs it in. Aide never reads, copies,
// moves or rewrites a credential: not the agent's normal home's, not an
// account folder's.
//
// One account of each agent is the active one ("" the system default, the
// agent's normal home, as without accounts). New sessions start with it and
// keep it for their life, resumes included; the agent's checks, its
// sign-in from Aide, its models and its plan usage go with it. What a
// check found of the models, the sign-in and the plan usage is kept apart
// for each account (accountKey), so nothing of one shows for another.

const kAgentAccounts = "agent_accounts"

// accountLabelMax is the longest label, in characters.
const accountLabelMax = 40

// accountIDRE: an account's id is Aide's own, 16 hex digits; nothing else
// is taken for one, so an id is never a path.
var accountIDRE = regexp.MustCompile(`^[0-9a-f]{16}$`)

type agentAccount struct {
	ID    string       `json:"id"`
	Label string       `json:"label"`
	Seen  *accountSeen `json:"seen,omitempty"`
}

// accountSeen is what an account's sign-in was when last checked, and
// the account as the agent named it then (工单 #294; "" none named).
type accountSeen struct {
	SignIn machinev1.AgentAccountSignIn `json:"sign_in"`
	At     time.Time                    `json:"at"`
	As     string                       `json:"as,omitempty"`
}

// agentAccounts are one agent's accounts, the active one, and what the
// system default's sign-in was when it was last active.
type agentAccounts struct {
	List    []agentAccount `json:"list,omitempty"`
	Active  string         `json:"active,omitempty"`
	Default *accountSeen   `json:"default,omitempty"`
}

func (a *agentAccounts) find(id string) int {
	if a == nil {
		return -1
	}
	return slices.IndexFunc(a.List, func(x agentAccount) bool { return x.ID == id })
}

// homed is the built-in agent name when it takes an account folder.
func (n *Machine) homed(name string) provider.Homed {
	if h, ok := n.cfg.Providers[name].(provider.Homed); ok && h.HomeVar() != "" {
		return h
	}
	return nil
}

func (n *Machine) accountsRoot() string { return filepath.Join(n.cfg.DataDir, "accounts") }

// accountDir is the folder of agent's account id under root: refused for
// an id that is not Aide's own or an agent name that could leave root.
func accountDir(root, agent, id string) (string, error) {
	if !accountIDRE.MatchString(id) || agent == "" || strings.ContainsAny(agent, `/\.:`) {
		return "", fmt.Errorf("no account %q of %q", id, agent)
	}
	dir := filepath.Join(root, agent, id)
	if rel, err := filepath.Rel(root, dir); err != nil || rel != filepath.Join(agent, id) {
		return "", fmt.Errorf("no account %q of %q", id, agent)
	}
	return dir, nil
}

// removeAccountDir deletes the folder Aide made for agent's account id,
// and nothing else: not a folder outside root, not what a link in it
// points to (a link itself is removed, never followed).
func removeAccountDir(root, agent, id string) error {
	dir, err := accountDir(root, agent, id)
	if err != nil {
		return err
	}
	return os.RemoveAll(dir)
}

func (n *Machine) loadAgentAccounts() {
	n.accounts = map[string]*agentAccounts{}
	if b, err := n.st.Get(kAgentAccounts); err == nil && b != nil {
		json.Unmarshal(b, &n.accounts)
	}
	for agent, a := range n.accounts {
		h := n.homed(agent)
		if h == nil || a.Active == "" {
			continue
		}
		dir, err := accountDir(n.accountsRoot(), agent, a.Active)
		if err != nil || a.find(a.Active) < 0 {
			n.log.Warn("the active account kept for an agent is not one of its accounts; the system default stands", "agent", agent)
			a.Active = ""
			continue
		}
		os.MkdirAll(dir, 0o700) // taken away by hand: the agent signs in again
		h.SetHome(dir)
	}
}

// saveAccountsLocked writes the accounts; n.mu is held.
func (n *Machine) saveAccountsLocked() error {
	b, err := json.Marshal(n.accounts)
	if err != nil {
		return err
	}
	return n.st.Set(kAgentAccounts, b)
}

// activeAccount is the id of agent's active account ("" the system default).
func (n *Machine) activeAccount(agent string) string {
	n.mu.Lock()
	defer n.mu.Unlock()
	return n.accounts[agent].activeID()
}

func (a *agentAccounts) activeID() string {
	if a == nil {
		return ""
	}
	return a.Active
}

// accountKey is what what is kept of agent for account is kept under: the
// agent's name for the system default, "<agent>@<id>" for one Aide added.
func accountKey(agent, account string) string {
	if account == "" {
		return agent
	}
	return agent + "@" + account
}

// activeKey is accountKey for agent's active account.
func (n *Machine) activeKey(agent string) string { return accountKey(agent, n.activeAccount(agent)) }

// accountEnv is what a process of agent for account is given: its
// folder's variable ("" the system default: nothing). An account removed
// since is refused: what its sessions knew went with its folder. The
// account is held (holdAccount) until release, which the caller calls once
// the process is no longer starting: a session's once it is the session's
// (releaseAccount then sees it), anything else's once it ended.
func (n *Machine) accountEnv(agent, account string) (env []string, release func(), err error) {
	if account == "" {
		return nil, func() {}, nil
	}
	h := n.homed(agent)
	dir, err := accountDir(n.accountsRoot(), agent, account)
	if h == nil || err != nil {
		return nil, nil, accountGone()
	}
	release, ok := n.holdAccount(agent, account)
	if !ok {
		return nil, nil, accountGone()
	}
	return []string{h.HomeVar() + "=" + dir}, release, nil
}

func accountGone() error {
	return provider.Fail(sessionv1.FailureKind_FAILURE_KIND_START_FAILED,
		"the account this session started with was removed from Aide, and its folder with it: start a new session")
}

// holdAccount takes agent's account for a process about to start with its
// folder (a session's, a test's, a sign-in's): it is not removed until
// release is called (removeAccount). Taking and removing are decided under
// n.mu, so a process either holds an account still listed or is refused,
// never started with a folder being deleted. The system default ("")
// takes nothing; ok is false for an account no longer listed.
func (n *Machine) holdAccount(agent, account string) (release func(), ok bool) {
	if account == "" {
		return func() {}, true
	}
	key := accountKey(agent, account)
	n.mu.Lock()
	defer n.mu.Unlock()
	if n.accounts[agent].find(account) < 0 {
		return nil, false
	}
	if n.accountHolds == nil {
		n.accountHolds = map[string]int{}
	}
	if n.accountUses == nil {
		n.accountUses = map[string]uint64{}
	}
	n.accountHolds[key]++
	n.accountUses[key]++
	var once sync.Once
	return func() {
		once.Do(func() {
			n.mu.Lock()
			if n.accountHolds[key]--; n.accountHolds[key] <= 0 {
				delete(n.accountHolds, key)
			}
			n.mu.Unlock()
		})
	}, true
}

// accountCheck is the account a check or a plan-usage reading of agent
// began under: its key, and the count of agent's selects then (gen). What
// it found is taken only while that count stands: a select meanwhile, back
// to the same account included, makes it another account's (docs §3).
type accountCheck struct {
	agent, key string
	gen        uint64
}

// accountNow is agent's active account, for a check about to begin.
func (n *Machine) accountNow(agent string) accountCheck {
	n.mu.Lock()
	defer n.mu.Unlock()
	return n.accountNowLocked(agent)
}

// accountNowLocked is accountNow; n.mu is held.
func (n *Machine) accountNowLocked(agent string) accountCheck {
	return accountCheck{agent: agent, key: accountKey(agent, n.accounts[agent].activeID()), gen: n.accountGen[agent]}
}

// stillLocked: no account of c's agent was selected since c began; n.mu
// is held.
func (n *Machine) stillLocked(c accountCheck) bool { return n.accountGen[c.agent] == c.gen }

// still is stillLocked, taking n.mu.
func (n *Machine) still(c accountCheck) bool {
	n.mu.Lock()
	defer n.mu.Unlock()
	return n.stillLocked(c)
}

// ChangeAgentAccount adds, renames, selects or removes an account of a
// coding agent here, on the owner's word.
func (n *Machine) ChangeAgentAccount(req *machinev1.ChangeAgentAccountRequest) (*machinev1.ChangeAgentAccountResponse, error) {
	agent := req.GetAgent()
	h := n.homed(agent)
	if h == nil {
		return nil, reason.New(connect.CodeInvalidArgument, "account_agent", "this coding agent takes no accounts in Aide: only Claude Code, Codex and Antigravity do")
	}
	switch c := req.Change.(type) {
	case *machinev1.ChangeAgentAccountRequest_Add:
		return n.addAccount(agent, c.Add)
	case *machinev1.ChangeAgentAccountRequest_Rename:
		return n.renameAccount(agent, c.Rename.GetId(), c.Rename.GetLabel())
	case *machinev1.ChangeAgentAccountRequest_Select:
		return n.selectAccount(agent, h, c.Select)
	case *machinev1.ChangeAgentAccountRequest_Remove:
		return &machinev1.ChangeAgentAccountResponse{}, n.removeAccount(agent, c.Remove)
	}
	return nil, connect.NewError(connect.CodeInvalidArgument, errors.New("no change asked"))
}

func accountLabel(label string) (string, error) {
	label = strings.TrimSpace(label)
	if label == "" || utf8.RuneCountInString(label) > accountLabelMax || strings.ContainsAny(label, "\r\n\t") {
		return "", reason.New(connect.CodeInvalidArgument, "account_label", fmt.Sprintf("an account's name is one line of 1 to %d characters", accountLabelMax))
	}
	return label, nil
}

func (n *Machine) addAccount(agent, label string) (*machinev1.ChangeAgentAccountResponse, error) {
	label, err := accountLabel(label)
	if err != nil {
		return nil, err
	}
	b := make([]byte, 8)
	rand.Read(b)
	id := hex.EncodeToString(b)
	dir, err := accountDir(n.accountsRoot(), agent, id)
	if err != nil {
		return nil, err
	}
	if err := os.MkdirAll(dir, 0o700); err != nil {
		return nil, connect.NewError(connect.CodeFailedPrecondition, fmt.Errorf("could not make the account's folder: %w", err))
	}
	n.mu.Lock()
	a := n.accounts[agent]
	if a == nil {
		a = &agentAccounts{}
		n.accounts[agent] = a
	}
	a.List = append(a.List, agentAccount{ID: id, Label: label})
	err = n.saveAccountsLocked()
	out := n.accountProtoLocked(agent, a.List[len(a.List)-1])
	n.mu.Unlock()
	if err != nil {
		os.RemoveAll(dir)
		return nil, err
	}
	n.audit.Log(AuditRecord{Kind: "agent.account", Subject: "owner", Decision: "allow", Detail: agent + " add " + id})
	return &machinev1.ChangeAgentAccountResponse{Account: out}, nil
}

func (n *Machine) renameAccount(agent, id, label string) (*machinev1.ChangeAgentAccountResponse, error) {
	label, err := accountLabel(label)
	if err != nil {
		return nil, err
	}
	n.mu.Lock()
	defer n.mu.Unlock()
	a := n.accounts[agent]
	i := a.find(id)
	if i < 0 {
		return nil, reason.New(connect.CodeNotFound, "account_missing", "no such account of this agent here")
	}
	a.List[i].Label = label
	if err := n.saveAccountsLocked(); err != nil {
		return nil, err
	}
	return &machinev1.ChangeAgentAccountResponse{Account: n.accountProtoLocked(agent, a.List[i])}, nil
}

// selectAccount makes id agent's active account: its next processes run
// with its folder (sessions running keep theirs), and the agent is checked
// again at once, its models and plan usage those of this account.
func (n *Machine) selectAccount(agent string, h provider.Homed, id string) (*machinev1.ChangeAgentAccountResponse, error) {
	dir := ""
	if id != "" {
		d, err := accountDir(n.accountsRoot(), agent, id)
		if err != nil {
			return nil, reason.New(connect.CodeNotFound, "account_missing", "no such account of this agent here")
		}
		dir = d
	}
	n.mu.Lock()
	a := n.accounts[agent]
	if a == nil {
		a = &agentAccounts{}
		n.accounts[agent] = a
	}
	if id != "" && a.find(id) < 0 {
		n.mu.Unlock()
		return nil, reason.New(connect.CodeNotFound, "account_missing", "no such account of this agent here")
	}
	if a.Active == id {
		out := n.accountProtoLocked(agent, a.byID(id))
		n.mu.Unlock()
		return &machinev1.ChangeAgentAccountResponse{Account: out}, nil
	}
	if l := n.logins[agent]; l != nil && l.st.State == machinev1.AgentLoginState_AGENT_LOGIN_STATE_WAITING {
		n.mu.Unlock()
		return nil, reason.New(connect.CodeFailedPrecondition, "account_login_waiting", "a sign-in of this agent is under way: finish or cancel it first")
	}
	// What the account it leaves showed last, for its row while another is
	// active.
	if i, ok := n.infos[agent]; ok && i.Available {
		a.setSeen(a.Active, accountSeenOf(i))
	}
	prev := a.Active
	a.Active = id
	if err := n.saveAccountsLocked(); err != nil {
		a.Active = prev
		n.mu.Unlock()
		return nil, err
	}
	if dir != "" {
		os.MkdirAll(dir, 0o700)
	}
	h.SetHome(dir)
	// A check under way is the last account's: not taken for this one
	// (accountCheck). Nothing it found shows meanwhile; this one's own
	// check is due.
	if n.accountGen == nil {
		n.accountGen = map[string]uint64{}
	}
	n.accountGen[agent]++
	delete(n.infos, agent)
	if n.pending == nil {
		n.pending = map[string]bool{}
	}
	n.pending[agent] = true
	n.swapUsageLocked(agent)
	out := n.accountProtoLocked(agent, a.byID(id))
	n.mu.Unlock()
	n.audit.Log(AuditRecord{Kind: "agent.account", Subject: "owner", Decision: "allow", Detail: agent + " select " + cmp.Or(id, "default")})
	n.recheck(agent, n.cfg.Providers[agent])
	n.kickStatus()
	return &machinev1.ChangeAgentAccountResponse{Account: out}, nil
}

// removeAccount forgets agent's account id and deletes the folder Aide
// made for it, and only that. Not the active one (select another first),
// not one a sign-in or a session at work uses, nor one a process is
// starting with (holdAccount); its sessions' idle processes are let go
// first.
func (n *Machine) removeAccount(agent, id string) error {
	if _, err := accountDir(n.accountsRoot(), agent, id); err != nil {
		return reason.New(connect.CodeNotFound, "account_missing", "no such account of this agent here")
	}
	key := accountKey(agent, id)
	inUse := reason.New(connect.CodeFailedPrecondition, "account_in_use", "a session, a test or a sign-in is starting with this account: wait for it, or stop it, first")
	// refused says why it can't go now; n.mu is held.
	refused := func() error {
		a := n.accounts[agent]
		switch {
		case a.find(id) < 0:
			return reason.New(connect.CodeNotFound, "account_missing", "no such account of this agent here")
		case a.Active == id:
			return reason.New(connect.CodeFailedPrecondition, "account_active", "this is the account in use: select another first")
		}
		if l := n.logins[agent]; l != nil && l.st.State == machinev1.AgentLoginState_AGENT_LOGIN_STATE_WAITING && l.st.Account == id {
			return reason.New(connect.CodeFailedPrecondition, "account_login_waiting", "a sign-in to this account is under way: finish or cancel it first")
		}
		if n.accountHolds[key] > 0 {
			return inUse
		}
		return nil
	}
	n.mu.Lock()
	err := refused()
	uses := n.accountUses[key]
	n.mu.Unlock()
	if err != nil {
		return err
	}
	if n.sessions.releaseAccount(agent, id) {
		return reason.New(connect.CodeFailedPrecondition, "account_in_use", "a session is at work with this account: wait for it, or stop it, first")
	}
	n.mu.Lock()
	if err := refused(); err != nil {
		n.mu.Unlock()
		return err
	}
	if n.accountUses[key] != uses {
		// Taken since releaseAccount looked (and maybe let go already, its
		// process now a session's it did not see): not removed under it.
		n.mu.Unlock()
		return inUse
	}
	a := n.accounts[agent]
	i := a.find(id)
	removed := a.List[i]
	a.List = slices.Delete(a.List, i, i+1)
	if err := n.saveAccountsLocked(); err != nil {
		a.List = slices.Insert(a.List, i, removed)
		n.mu.Unlock()
		return err
	}
	delete(n.accountUses, key) // no longer listed: never taken again
	n.mu.Unlock()
	n.audit.Log(AuditRecord{Kind: "agent.account", Subject: "owner", Decision: "allow", Detail: agent + " remove " + id})
	if err := removeAccountDir(n.accountsRoot(), agent, id); err != nil {
		n.log.Warn("deleting a removed account's folder", "agent", agent, "err", err)
		return connect.NewError(connect.CodeInternal, fmt.Errorf("the account is forgotten, but its folder could not be deleted: %w", err))
	}
	n.kickStatus()
	return nil
}

func (a *agentAccounts) byID(id string) agentAccount {
	if i := a.find(id); i >= 0 {
		return a.List[i]
	}
	return agentAccount{}
}

// setSeen keeps what account id's sign-in was ("" the system default's).
func (a *agentAccounts) setSeen(id string, s *accountSeen) {
	if s == nil {
		return
	}
	if id == "" {
		a.Default = s
	} else if i := a.find(id); i >= 0 {
		a.List[i].Seen = s
	}
}

func accountSeenOf(i provider.Info) *accountSeen {
	s := &accountSeen{At: i.CheckedAt, As: i.SignedInAs}
	if s.At.IsZero() {
		s.At = time.Now()
	}
	switch {
	case !i.Available:
		return nil
	case i.LoggedIn:
		s.SignIn = machinev1.AgentAccountSignIn_AGENT_ACCOUNT_SIGN_IN_SIGNED_IN
	case i.LoginUnconfirmed:
		s.SignIn = machinev1.AgentAccountSignIn_AGENT_ACCOUNT_SIGN_IN_UNCONFIRMED
	default:
		s.SignIn = machinev1.AgentAccountSignIn_AGENT_ACCOUNT_SIGN_IN_SIGNED_OUT
	}
	return s
}

// noteAccountSignIn keeps what a sign-in from Aide to account showed, for
// an account not the active one (the active one's is its check's).
func (n *Machine) noteAccountSignIn(agent, account string, in bool) {
	n.mu.Lock()
	defer n.mu.Unlock()
	a := n.accounts[agent]
	if a == nil {
		return
	}
	s := &accountSeen{SignIn: machinev1.AgentAccountSignIn_AGENT_ACCOUNT_SIGN_IN_SIGNED_OUT, At: time.Now()}
	if in {
		s.SignIn = machinev1.AgentAccountSignIn_AGENT_ACCOUNT_SIGN_IN_SIGNED_IN
	}
	a.setSeen(account, s)
	if err := n.saveAccountsLocked(); err != nil {
		n.log.Warn("keeping an account's sign-in", "agent", agent, "err", err)
	}
}

// accountProtoLocked is account x of agent as the status shows it; n.mu is
// held.
func (n *Machine) accountProtoLocked(agent string, x agentAccount) *machinev1.AgentAccount {
	a := n.accounts[agent]
	out := &machinev1.AgentAccount{Id: x.ID, Label: x.Label}
	seen := x.Seen
	if x.ID == "" && a != nil {
		seen = a.Default
	}
	if x.ID != "" {
		out.Dir, _ = accountDir(n.accountsRoot(), agent, x.ID)
		out.LoginCommand = loginCommand(agent, out.Dir, runtime.GOOS)
	}
	if x.ID == a.activeID() {
		// The active one's is what its last check found.
		if i, ok := n.infos[agent]; ok && !n.pending[agent] {
			if s := accountSeenOf(i); s != nil {
				seen = s
			}
		}
	}
	as := ""
	if seen != nil {
		out.SignIn = seen.SignIn
		if !seen.At.IsZero() {
			out.CheckedAt = timestamppb.New(seen.At)
		}
		as = seen.As
	}
	n.accountUsageLocked(agent, x, as, out) // its name and usage (工单 #294)
	return out
}

// accountsStatusLocked are agent's accounts for its status (the system
// default first), the active one and its folder's variable; none for an
// agent that takes no accounts. n.mu is held.
func (n *Machine) accountsStatusLocked(agent string) ([]*machinev1.AgentAccount, string, string) {
	h := n.homed(agent)
	if h == nil {
		return nil, "", ""
	}
	out := []*machinev1.AgentAccount{n.accountProtoLocked(agent, agentAccount{})}
	a := n.accounts[agent]
	if a != nil {
		for _, x := range a.List {
			out = append(out, n.accountProtoLocked(agent, x))
		}
	}
	return out, a.activeID(), h.HomeVar()
}

// loginCommand is what the owner runs in a terminal on the machine to sign
// agent in to the account at dir, for an agent Aide does not sign in
// itself (Codex); "" for the others.
func loginCommand(agent, dir, goos string) string {
	if agent != "codex" || dir == "" {
		return ""
	}
	if goos == "windows" { // PowerShell, a Windows terminal's own
		return "$env:CODEX_HOME='" + strings.ReplaceAll(dir, "'", "''") + "'; codex login"
	}
	return "CODEX_HOME='" + strings.ReplaceAll(dir, "'", `'\''`) + "' codex login"
}

// loginTarget is the account a sign-in from Aide is for: account, or the
// active one when "", and the folder to give the agent when it is not the
// active one ("" when it is: its own home is set). The account is held
// (holdAccount) until release, which the caller calls once the sign-in
// ended: not removed before the sign-in shows in n.logins, nor after.
func (n *Machine) loginTarget(agent, account string) (id, dir string, release func(), err error) {
	missing := reason.New(connect.CodeNotFound, "account_missing", "no such account of this agent here")
	active := n.activeAccount(agent)
	if account == "" || account == active {
		release, ok := n.holdAccount(agent, active)
		if !ok {
			return "", "", nil, missing
		}
		return active, "", release, nil
	}
	dir, derr := accountDir(n.accountsRoot(), agent, account)
	if derr != nil || n.homed(agent) == nil {
		return "", "", nil, missing
	}
	release, ok := n.holdAccount(agent, account)
	if !ok {
		return "", "", nil, missing
	}
	os.MkdirAll(dir, 0o700) // held: not removed meanwhile
	return account, dir, release, nil
}

// swapUsageLocked puts in place the plan usage kept for agent's account now
// active: none read for it yet shows none, not the last account's. n.mu is
// held.
func (n *Machine) swapUsageLocked(agent string) {
	key := accountKey(agent, n.accounts[agent].activeID())
	if agent == "claude" {
		n.usage, n.usageAt = nil, time.Time{} // a fresh reading is due
		if u := n.keptUsage(kClaudeUsage + accountSuffix(key)); u != nil {
			n.usage = u
		}
		return
	}
	delete(n.agentUsage, agent)
	if u := n.keptUsage(kAgentUsage + key); u != nil {
		n.agentUsage[agent] = u
	}
}

// accountSuffix is what a key for the system default gets added for
// another account: "" or "@<id>".
func accountSuffix(key string) string {
	if _, id, ok := strings.Cut(key, "@"); ok {
		return "@" + id
	}
	return ""
}

// releaseAccount lets go of the idle agent processes of agent's sessions
// with account, as the idle limit would (their next message is refused:
// the account is gone); busy when one is at work (a turn, a question,
// work left running in the background), and then none is let go.
func (s *Sessions) releaseAccount(agent, account string) (busy bool) {
	s.mu.Lock()
	ls := make([]*live, 0, len(s.live))
	for _, l := range s.live {
		ls = append(ls, l)
	}
	s.mu.Unlock()
	var idle []*live
	for _, l := range ls {
		l.mu.Lock()
		mine, ps, st := l.row.Agent == agent && l.row.Account == account && l.sess != nil, l.sess, l.row.Status
		l.mu.Unlock()
		if !mine {
			continue
		}
		bg, _ := ps.(provider.Backgrounder)
		if (st != sessionv1.SessionStatus_SESSION_STATUS_IDLE && st != sessionv1.SessionStatus_SESSION_STATUS_CRASHED) || (bg != nil && bg.Background()) {
			return true
		}
		idle = append(idle, l)
	}
	for _, l := range idle {
		l.mu.Lock()
		ps := l.sess
		if ps != nil && (l.row.Status == sessionv1.SessionStatus_SESSION_STATUS_IDLE || l.row.Status == sessionv1.SessionStatus_SESSION_STATUS_CRASHED) {
			l.sess, l.row.Pgid = nil, 0
		} else {
			ps = nil
		}
		l.mu.Unlock()
		if ps != nil {
			s.storeQuietly(l) // its group forgotten (工单 #239 S-01)
			ps.Close()
		}
	}
	return false
}

// accountHome is the folder of agent's account ("" the system default's).
func (n *Machine) accountHome(agent, account string) string {
	if account == "" {
		return ""
	}
	dir, _ := accountDir(n.accountsRoot(), agent, account)
	return dir
}
