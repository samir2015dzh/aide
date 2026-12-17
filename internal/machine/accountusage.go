package machine

import (
	"cmp"
	"context"
	"time"

	"google.golang.org/protobuf/proto"

	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	"github.com/samir2015dzh/aide/internal/provider"
	"github.com/samir2015dzh/aide/internal/provider/claude"
)

// Every account of a coding agent with its own name and plan usage, read
// only (工单 #294): the active account's are the agent's own (its check's
// signed_in_as, its usage of claudeusage.go); each of the others is asked
// with its folder, as the active one is, through the same sources — Claude
// Code's cache, its /usage and (the system default's alone) the usage
// endpoint; Codex's and Antigravity's own answers (AccountReader). Nothing
// of one account ever shows for another, nothing changes which account is
// in use, and no credential is read.
//
// Paced so that N accounts are not N asks at once (工单 #86's 429): one
// round at a time reads the accounts due, one after another, accountReadGap
// apart; an account is due usageEvery after it was last read, as the active
// one is; a reading kept from when it was active counts as read then. A read
// that fails keeps the last reading, stale, with when it was read.

// accountReadGap is the pause between two accounts' reads in a round.
var accountReadGap = 10 * time.Second

// accountOutEvery: how soon an account found not signed in is asked again
// (its sign-in alone, no usage asked of anyone): signed in meanwhile, as
// one just added is moments later, it is not left unread for usageEvery.
var accountOutEvery = time.Minute

// accountRead is what was last read of an account: its last reading (nil
// none) and when it was asked (of one not in use); its name as the agent
// said it, and when that was asked (of the one in use, when its check
// names none). active: it was the one in use when last shown, its reading
// the agent's own: what is kept of it is read again once it is not. out:
// its last read found it not signed in.
type accountRead struct {
	usage  *machinev1.ClaudeUsage
	tried  time.Time
	as     string
	named  time.Time
	active bool
	out    bool
}

// accountTarget is an account to read: agent's id, its folder ("" the
// system default's), the agent's program as its last check found it, and
// whether only its name is asked (the one in use).
type accountTarget struct {
	agent, id, home string
	binary, version string
	nameOnly        bool
}

// usageKeyOf is where the last good reading of agent's account key is kept:
// the same place as while it is the active one (swapUsageLocked).
func usageKeyOf(agent, key string) string {
	if agent == "claude" {
		return kClaudeUsage + accountSuffix(key)
	}
	return kAgentUsage + key
}

// usageOnLocked is usageOn; n.mu is held.
func (n *Machine) usageOnLocked() bool {
	return n.usageSrc != nil || n.usageCLI != nil || n.usageCache != nil
}

// accountReadLocked is what is known of agent's account id: at first the
// reading kept from when it was last read, or active. n.mu is held.
func (n *Machine) accountReadLocked(agent, id string) *accountRead {
	key := accountKey(agent, id)
	r := n.acctReads[key]
	if r == nil {
		r = &accountRead{}
		if n.acctReads == nil {
			n.acctReads = map[string]*accountRead{}
		}
		n.acctReads[key] = r
		r.loadKept(n, agent, key)
	}
	return r
}

// loadKept takes the reading kept of the account (stale), and when it was
// read, in place of what is held.
func (r *accountRead) loadKept(n *Machine, agent, key string) {
	r.usage, r.tried = nil, time.Time{}
	if u := n.keptUsage(usageKeyOf(agent, key)); u != nil {
		r.usage = u
		r.tried = u.GetFetchedAt().AsTime()
		if at := u.GetLastAttemptAt(); at != nil {
			r.tried = at.AsTime()
		}
	}
}

// accountUsageLocked fills in account x's name and plan usage, for its
// row in agent's status (accountProtoLocked); as is its name as its last
// check or read said it. n.mu is held.
func (n *Machine) accountUsageLocked(agent string, x agentAccount, as string, out *machinev1.AgentAccount) {
	if !n.usageOnLocked() {
		return
	}
	key := accountKey(agent, x.ID)
	r := n.accountReadLocked(agent, x.ID)
	if x.ID == n.accounts[agent].activeID() {
		// The agent's own, read by its usage source (claudeusage.go); its
		// name its check's, else as last asked.
		r.active = true
		u := n.agentUsage[agent]
		if agent == "claude" {
			u = n.usage
		}
		if u != nil {
			out.Usage = proto.Clone(u).(*machinev1.ClaudeUsage)
		}
		as = cmp.Or(as, r.as)
	} else {
		if r.active { // in use until now: its last reading is where it was kept
			r.active = false
			r.loadKept(n, agent, key)
		}
		if r.usage != nil {
			out.Usage = proto.Clone(r.usage).(*machinev1.ClaudeUsage)
		}
	}
	if out.SignIn == machinev1.AgentAccountSignIn_AGENT_ACCOUNT_SIGN_IN_SIGNED_IN {
		out.SignedInAs = as
	}
	out.NoUsage = out.Usage == nil && n.acctNoUsage[key]
}

// accountsDueLocked: an account is due a read and no round is under way;
// the round is claimed. n.mu is held.
func (n *Machine) accountsDueLocked() bool {
	if n.acctRound || n.usageClosed || !n.usageOnLocked() {
		return false
	}
	if _, ok := n.nextAccountLocked(time.Now()); !ok {
		return false
	}
	n.acctRound = true
	return true
}

// nextAccountLocked is the account read longest ago, when it is due: of an
// agent that took accounts beside the system default and can be asked of
// one (provider.AccountReader), found here, not being signed in to now.
// One not in use is due usageEvery after it was last asked (accountOutEvery,
// found not signed in); the one in use
// only for its name, when its check named none. n.mu is held.
func (n *Machine) nextAccountLocked(now time.Time) (t accountTarget, ok bool) {
	var oldest time.Time
	for _, src := range usageSources {
		agent := src.agent
		i, checked := n.infos[agent]
		a := n.accounts[agent]
		if _, reads := n.cfg.Providers[agent].(provider.AccountReader); !reads || n.homed(agent) == nil || !checked || !i.Available || a == nil || len(a.List) == 0 {
			continue
		}
		ids := []string{""}
		for _, x := range a.List {
			ids = append(ids, x.ID)
		}
		for _, id := range ids {
			if l := n.logins[agent]; l != nil && l.st.State == machinev1.AgentLoginState_AGENT_LOGIN_STATE_WAITING && l.st.Account == id {
				continue
			}
			r := n.accountReadLocked(agent, id)
			last, nameOnly, every := r.tried, id == a.activeID(), usageEvery
			if nameOnly {
				if i.SignedInAs != "" || !i.LoggedIn || n.pending[agent] {
					continue
				}
				last = r.named
			} else if r.out {
				every = accountOutEvery
			}
			if !last.IsZero() && now.Sub(last) < every {
				continue
			}
			if !ok || last.Before(oldest) {
				t, ok, oldest = accountTarget{agent: agent, id: id, home: n.accountHome(agent, id), binary: i.Binary, version: i.Version, nameOnly: nameOnly}, true, last
			}
		}
	}
	return t, ok
}

// readAccounts is a round: the accounts due, one at a time, accountReadGap
// apart. It runs in its own goroutine, claimed by accountsDueLocked.
func (n *Machine) readAccounts() {
	defer func() {
		n.mu.Lock()
		n.acctRound = false
		n.mu.Unlock()
	}()
	for first := true; ; first = false {
		if !first {
			select {
			case <-time.After(accountReadGap):
			case <-n.stopCh:
				return
			}
		}
		n.mu.Lock()
		t, ok := n.nextAccountLocked(time.Now())
		if ok { // taken: not picked again meanwhile
			if r := n.accountReadLocked(t.agent, t.id); t.nameOnly {
				r.named = time.Now()
			} else {
				r.tried = time.Now()
			}
		}
		closed := n.usageClosed
		n.mu.Unlock()
		if !ok || closed {
			return
		}
		n.readAccount(t)
		n.kickStatus()
	}
}

// readAccount asks agent of account t, with its folder, and keeps what
// came: its sign-in and name, and its plan usage (the last reading kept,
// stale, when none came); of the one in use, its name alone. Held
// meanwhile (holdAccount): not removed under it. What came for an account
// made active meanwhile, or no longer, or removed, is not kept.
func (n *Machine) readAccount(t accountTarget) {
	release, ok := n.holdAccount(t.agent, t.id)
	if !ok {
		return
	}
	defer release()
	p, _ := n.cfg.Providers[t.agent].(provider.AccountReader)
	if p == nil {
		return
	}
	ctx, cancel := context.WithTimeout(context.Background(), 90*time.Second)
	defer cancel()
	key := accountKey(t.agent, t.id)
	if t.nameOnly {
		r := p.ReadAccount(ctx, t.home, t.version, false)
		n.mu.Lock()
		if n.accounts[t.agent].activeID() == t.id {
			n.accountReadLocked(t.agent, t.id).as = r.As
		}
		n.mu.Unlock()
		return
	}

	var r provider.AccountReading
	var u *machinev1.ClaudeUsage
	good, none := false, false
	n.mu.Lock()
	prev := n.accountReadLocked(t.agent, t.id).usage
	n.mu.Unlock()
	if t.agent == "claude" {
		// Its name from Claude Code; its usage through the sources of the
		// active one's (claudeusage.go), with its folder: the usage
		// endpoint for the system default's alone.
		r = p.ReadAccount(ctx, t.home, t.version, false)
		cu, older := n.readUsage(ctx, t.home, provider.Info{Available: true, LoggedIn: r.In, Binary: t.binary, Version: t.version})
		kept := prev
		if older != nil && (kept == nil || len(kept.Windows) == 0 || kept.FetchedAt.AsTime().Before(older.FetchedAt)) {
			kept = usageToProto(*older, nil)
		}
		u, good = usageToProto(cu, kept), cu.Unavailable == ""
		if !good && r.Told && !r.In {
			u = prev // signed out, said so: no reading, its last one stands
		}
	} else {
		r = p.ReadAccount(ctx, t.home, t.version, true)
		switch pu := r.Usage; {
		case pu == nil: // not signed in: not asked; its last reading stands
			u = prev
		case pu.Unavailable == "":
			u, good = usageToProto(claude.Usage{Windows: pu.Windows, FetchedAt: pu.At, Source: t.agent + "_account", Plan: pu.Plan}, nil), true
		case pu.Unavailable == provider.UsageNone:
			none = true
		default:
			u = usageToProto(claude.Usage{Unavailable: "failed", Detail: pu.Detail, FetchedAt: pu.At}, prev)
		}
	}

	n.mu.Lock()
	a := n.accounts[t.agent]
	if a == nil || a.activeID() == t.id || (t.id != "" && a.find(t.id) < 0) {
		n.mu.Unlock()
		return
	}
	ar := n.accountReadLocked(t.agent, t.id)
	ar.usage, ar.as, ar.out = u, r.As, r.Told && !r.In
	if n.acctNoUsage == nil {
		n.acctNoUsage = map[string]bool{}
	}
	n.acctNoUsage[key] = none
	seen := &accountSeen{At: time.Now(), As: r.As, SignIn: machinev1.AgentAccountSignIn_AGENT_ACCOUNT_SIGN_IN_UNCONFIRMED}
	switch {
	case r.Told && r.In:
		seen.SignIn = machinev1.AgentAccountSignIn_AGENT_ACCOUNT_SIGN_IN_SIGNED_IN
	case r.Told:
		seen.SignIn = machinev1.AgentAccountSignIn_AGENT_ACCOUNT_SIGN_IN_SIGNED_OUT
	}
	a.setSeen(t.id, seen)
	err := n.saveAccountsLocked()
	n.mu.Unlock()
	if err != nil {
		n.log.Warn("keeping an account's sign-in", "agent", t.agent, "err", err)
	}
	if good {
		if b, err := proto.Marshal(u); err == nil {
			n.st.Set(usageKeyOf(t.agent, key), b)
		}
	}
}
