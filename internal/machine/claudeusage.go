package machine

import (
	"context"
	"strings"
	"time"

	"google.golang.org/protobuf/proto"
	"google.golang.org/protobuf/types/known/timestamppb"

	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	"github.com/samir2015dzh/aide/internal/provider"
	"github.com/samir2015dzh/aide/internal/provider/claude"
)

// Claude plan usage on this machine (docs/claude-usage.md): the scheduler
// paces work by it. The reading is fetched in the background, not while a
// status is served, because it reaches the network and the token store; a
// status only carries the last reading. aided turns it on (Config.ClaudeUsage).
//
// Where it is read (工单 #86, #104), the first source with the plan's
// windows giving the reading:
//
//  1. what this machine's Claude Code last read of it and keeps in its
//     config (claude.CacheUsage), when that is fresher than a reading of
//     our own would be (usageEvery); asks nothing of anyone;
//  2. this machine's own Claude Code, signed in here, as its /usage tells
//     it (claude.CLIUsage). Where its sign-in does not read the plan it
//     writes only that call's own totals (claude.CLISessionOnly): no
//     reading, the next source is asked. A version without /usage outside
//     a terminal is not asked again. Claude Code answering a plan's report
//     without its rows (its own reading failing, rate limited) is not asked
//     past: the endpoint would be asked twice;
//  3. the usage endpoint with the token found here (claude.UsageReader):
//     Claude Code's credentials, else the signed-in Claude desktop app's.
//
// What each source said on the way rides along in the reading's detail and
// aided's log, so a machine without a reading says why at every source.
// Whatever fails, the last reading stays, marked stale, with when it was
// read — kept on disk, so a restart does not blank it either; a cache older
// than that reading, but newer, takes its place.

// usageEvery is how often a fresh reading is fetched: a quarter of an hour,
// well inside the 5-hour window it reports, and far enough apart that the
// usage endpoint (which rate limits) is not pressed.
const usageEvery = 15 * time.Minute

// kClaudeUsage keeps the last good reading (windows and when; no token).
const kClaudeUsage = "claude_usage"

// usageSource reads a plan-usage snapshot from the usage endpoint.
// *claude.UsageReader is the real one; tests inject a fake.
type usageSource interface {
	Read(context.Context) claude.Usage
}

// cacheUsageSource reads what Claude Code here cached of it, for the
// account whose folder is account ("" the system default's).
// claudeCache is the real one; tests inject a fake.
type cacheUsageSource interface {
	Read(account string) claude.Usage
}

// claudeCache is Claude Code's own cache (claude.CacheUsage): an account
// Aide added has its config in its folder, read alone (工单 #191).
type claudeCache struct{}

func (claudeCache) Read(account string) claude.Usage {
	return (&claude.CacheUsage{Account: account}).Read()
}

// cliUsageSource reads it through Claude Code at bin, env added (the
// account's folder). *claude.CLIUsage is the real one; tests inject a fake.
type cliUsageSource interface {
	Read(ctx context.Context, bin string, env ...string) claude.Usage
}

// usageDue reports whether a fresh usage reading is owed and claims the
// fetch so only one runs at a time. The caller must hold n.mu.
func (n *Machine) usageDue() bool {
	if (n.usageSrc == nil && n.usageCLI == nil && n.usageCache == nil) || n.usageFetch {
		return false
	}
	if !n.usageAt.IsZero() && time.Since(n.usageAt) < usageEvery {
		return false
	}
	if _, ok := n.infos["claude"]; !ok && n.pending["claude"] {
		// The account's check is under way (just selected, 工单 #191):
		// read once it says whether Claude Code is signed in to it, not
		// "signed out" now and then nothing for usageEvery.
		return false
	}
	n.usageFetch = true
	return true
}

// refreshUsage fetches a reading and stores it, falling back to the last
// good windows (marked stale) when the endpoint fails, then wakes the
// watchers. It runs in its own goroutine.
func (n *Machine) refreshUsage() {
	ctx, cancel := context.WithTimeout(context.Background(), 90*time.Second)
	defer cancel()
	// The account in use (工单 #191), its folder ("" the system default)
	// and its check, read together: a select sets all three under n.mu.
	n.mu.Lock()
	c := n.accountNowLocked("claude")
	account := ""
	if h := n.homed("claude"); h != nil {
		account = h.HomeDir()
	}
	info := n.infos["claude"]
	n.mu.Unlock()
	key := c.key
	u, older := n.readUsage(ctx, account, info)

	n.mu.Lock()
	if !n.stillLocked(c) {
		// Another account was selected meanwhile (back to this one
		// included): this reading is not its.
		n.usageFetch = false
		n.mu.Unlock()
		return
	}
	prev := n.usage
	kept := prev
	if older != nil && (kept == nil || len(kept.Windows) == 0 || kept.FetchedAt.AsTime().Before(older.FetchedAt)) {
		kept = usageToProto(*older, nil)
	}
	pb := usageToProto(u, kept)
	n.usage = pb
	n.usageAt = time.Now()
	n.usageFetch = false
	n.mu.Unlock()

	if u.Unavailable == "" {
		if b, err := proto.Marshal(pb); err == nil {
			n.st.Set(kClaudeUsage+accountSuffix(key), b)
		}
	}
	n.logUsage(pb, prev)
}

// readUsage reads the usage once, from the first source that has it, for
// the account whose folder is account ("" the system default), i what its
// check found of Claude Code. When none has, older is Claude Code's cache
// when it had windows too old to be the reading.
func (n *Machine) readUsage(ctx context.Context, account string, i provider.Info) (u claude.Usage, older *claude.Usage) {
	var tried []string
	// 1. Claude Code's cache.
	if n.usageCache != nil {
		c := n.usageCache.Read(account)
		c.Source = "claude_code_cache"
		switch {
		case c.Unavailable != "":
			tried = append(tried, c.Detail)
		case time.Since(c.FetchedAt) < usageEvery:
			return c, nil
		default:
			older = &c
			tried = append(tried, "Claude Code cache: read "+time.Since(c.FetchedAt).Round(time.Minute).String()+" ago, too old to be the reading")
		}
	}
	// 2. Claude Code's /usage.
	if n.usageCLI != nil {
		n.mu.Lock()
		key := i.Binary + "@" + i.Version
		noCLI := n.usageNoCLI[key]
		n.mu.Unlock()
		switch {
		case !i.Available || !i.LoggedIn || i.Binary == "":
			tried = append(tried, "claude -p /usage: not asked (no signed-in Claude Code found here)")
		case noCLI:
			tried = append(tried, "claude -p /usage: not asked (this version has no /usage outside a terminal)")
		default:
			var env []string
			if account != "" {
				env = []string{claude.HomeVar + "=" + account}
			}
			u := n.usageCLI.Read(ctx, i.Binary, env...)
			switch u.Unavailable {
			case "":
				u.Source = "claude_code"
				u.Detail = strings.Join(tried, "; ")
				return u, older
			case claude.CLINoReading:
				u.Detail = strings.Join(append(tried, u.Detail), "; ")
				return u, older
			case claude.CLIUnsupported:
				n.mu.Lock()
				n.usageNoCLI[key] = true
				n.mu.Unlock()
				n.log.Info("Claude Code here has no /usage outside a terminal; plan usage from the usage endpoint", "version", i.Version)
			}
			tried = append(tried, u.Detail)
		}
	}
	// 3. The usage endpoint, with the token found here: the system
	// default's alone. An account Aide added keeps its token where only
	// Claude Code reads it (工单 #191): never read by Aide.
	if account != "" {
		tried = append(tried, "usage endpoint: not asked (an account added in Aide is in use; Aide never reads its token)")
		return claude.Usage{Unavailable: "signed_out", FetchedAt: time.Now(), Detail: strings.Join(tried, "; ")}, older
	}
	if n.usageSrc == nil {
		return claude.Usage{Unavailable: "signed_out", FetchedAt: time.Now(), Detail: strings.Join(tried, "; ")}, older
	}
	u = n.usageSrc.Read(ctx)
	if u.Unavailable == "" {
		u.Source = "api"
	} else if !strings.HasPrefix(u.Detail, "usage endpoint") {
		u.Detail = strings.TrimSuffix("usage endpoint: "+u.Unavailable+"; "+u.Detail, "; ")
	}
	if u.Detail != "" {
		tried = append(tried, u.Detail)
	}
	u.Detail = strings.Join(tried, "; ")
	return u, older
}

// loadUsage reads the last good reading kept for the account in use, as
// stale until a fresh one.
func (n *Machine) loadUsage() {
	if u := n.keptUsage(kClaudeUsage + accountSuffix(n.activeKey("claude"))); u != nil {
		n.usage = u
	}
}

// keptUsage is the last good reading kept under key, as stale; nil for
// none.
func (n *Machine) keptUsage(key string) *machinev1.ClaudeUsage {
	b, err := n.st.Get(key)
	if err != nil || len(b) == 0 {
		return nil
	}
	u := &machinev1.ClaudeUsage{}
	if proto.Unmarshal(b, u) == nil && len(u.Windows) > 0 {
		u.Stale = true
		return u
	}
	return nil
}

// usageToProto turns a reading into the status message. When no reading
// came (whatever the reason) but there is a last good one, its windows are
// kept, with when they were read, and marked stale, so a failure never
// blanks the figures (工单 #86); why the refresh failed and any renew
// outcome still show. With no last reading, the unavailability is reported
// as it is.
func usageToProto(u claude.Usage, prev *machinev1.ClaudeUsage) *machinev1.ClaudeUsage {
	now := timestamppb.Now()
	if u.Unavailable != "" && prev != nil && len(prev.Windows) > 0 {
		out := proto.Clone(prev).(*machinev1.ClaudeUsage)
		out.Stale = true
		out.Renew = u.Renew
		out.Detail = u.Detail
		out.LastAttemptAt = now
		return out
	}
	pb := &machinev1.ClaudeUsage{
		FetchedAt:     timestamppb.New(u.FetchedAt),
		Unavailable:   u.Unavailable,
		Renew:         u.Renew,
		Detail:        u.Detail,
		Source:        u.Source,
		Plan:          u.Plan,
		LastAttemptAt: now,
	}
	for _, w := range u.Windows {
		uw := &machinev1.UsageWindow{Key: w.Key, Utilization: w.Utilization, Label: w.Label}
		if !w.ResetsAt.IsZero() {
			uw.ResetsAt = timestamppb.New(w.ResetsAt)
		}
		pb.Windows = append(pb.Windows, uw)
	}
	return pb
}

// logUsage notes a change worth the owner seeing: usage became unreadable,
// came back, or a renew happened or failed. The token never appears.
func (n *Machine) logUsage(now, prev *machinev1.ClaudeUsage) {
	if now == nil {
		return
	}
	prevUnavail, prevRenew, prevDetail := "", "", ""
	if prev != nil {
		prevUnavail, prevRenew, prevDetail = prev.Unavailable, prev.Renew, prev.Detail
	}
	if now.Unavailable != prevUnavail || (now.Unavailable != "" && now.Detail != prevDetail) {
		if now.Unavailable == "" {
			n.log.Info("Claude plan usage readable again", "source", now.Source, "detail", now.Detail)
		} else {
			n.log.Info("Claude plan usage not readable", "why", now.Unavailable, "detail", now.Detail)
		}
	}
	if now.Renew != "" && now.Renew != prevRenew {
		n.log.Info("Claude plan usage token auto-renew", "outcome", now.Renew)
	}
}

// Asked when the agents are checked (工单 #143, after upstream 1c862bde):
// a check on purpose starts Claude Code and Codex anyway, for their models,
// and while the machine reads plan usage the same processes are asked it
// too (provider.AskUsage): Claude Code's get_usage, Codex's
// account/rateLimits/read. What they answer is no second source beside
// the one above but enters it:
//
//   - Claude Code's is the same reading as the chain's (the usage endpoint,
//     through Claude Code's own sign-in, read into the same windows), so it
//     is taken as the reading when it is newer than the one held, and the
//     chain's next refresh waits its usageEvery from it: the owner's Check
//     Again freshens the reading at no extra process. An answer without
//     windows changes nothing; the chain still asks its sources in turn.
//   - Codex has no chain: its reading is only what its checks answered, in
//     the same message and the same window names, kept the same way (on
//     disk, a failed ask keeping the last one as stale). An answer that it
//     has no window (an API key) clears it; until one with windows came it
//     says nothing, so no "not read yet" for an agent that may have none.

// agentUsages are the agents' readings but Claude Code's, by name.
type agentUsages = map[string]*machinev1.ClaudeUsage

// kAgentUsage keeps an agent's last good reading but Claude Code's.
const kAgentUsage = "agent_usage/"

// agentUsageSource is where one agent's plan usage comes from (工单 #86, after
// paseo's usage-source plugins, Apache License 2.0): one registration per
// agent whose plan usage this machine reads. Adding an agent is adding one
// to usageSources.
type agentUsageSource struct {
	agent string
	// checked takes what the agent's check under account c answered of it
	// (工单 #143, #191).
	checked func(n *Machine, c accountCheck, u provider.PlanUsage)
	// load reads its last good reading kept, as stale until a new one.
	load func(n *Machine)
}

// usageSources: Claude Code's reading has its sources in turn, read in the
// background every usageEvery (refreshUsage), its check's answer taken
// into the same reading; Codex's and Antigravity's are what their checks
// answer.
var usageSources = []agentUsageSource{
	{agent: "claude", checked: (*Machine).noteClaudeChecked, load: (*Machine).loadUsage},
	{agent: "codex", checked: checkedOnly("codex"), load: loadChecked("codex")},
	{agent: "antigravity", checked: checkedOnly("antigravity"), load: loadChecked("antigravity")}, // 工单 #185
}

func checkedOnly(name string) func(*Machine, accountCheck, provider.PlanUsage) {
	return func(n *Machine, c accountCheck, u provider.PlanUsage) { n.noteAgentChecked(name, c, u) }
}

func loadChecked(name string) func(*Machine) {
	return func(n *Machine) { n.loadAgentUsage(name) }
}

// loadUsageSources reads every agent's last good reading kept.
func (n *Machine) loadUsageSources() {
	for _, src := range usageSources {
		src.load(n)
	}
}

// usageOn: this machine reads plan usage (Config.ClaudeUsage).
func (n *Machine) usageOn() bool {
	n.mu.Lock()
	defer n.mu.Unlock()
	return n.usageSrc != nil || n.usageCLI != nil || n.usageCache != nil
}

// noteCheckedUsage takes what an agent's check of the account key answered
// of its plan usage, when that account is the active one.
func (n *Machine) noteCheckedUsage(name, key string, i provider.Info) {
	if c := n.accountNow(name); c.key == key {
		n.checkedUsage(c, i)
	}
}

// checkedUsage takes what an agent's check under account c answered of its
// plan usage, into the reading of its usage source: a check that ran for
// another account than the one now active (工单 #191) is not taken.
func (n *Machine) checkedUsage(c accountCheck, i provider.Info) {
	if i.PlanUsage == nil {
		return
	}
	for _, src := range usageSources {
		if src.agent == c.agent {
			src.checked(n, c, *i.PlanUsage)
		}
	}
}

func (n *Machine) noteClaudeChecked(c accountCheck, u provider.PlanUsage) {
	if u.Unavailable == provider.UsageNone {
		n.log.Debug("Claude Code's check gave no plan usage; the usage sources stand", "detail", u.Detail)
		return
	}
	if u.Unavailable != "" {
		n.mu.Lock()
		if !n.stillLocked(c) {
			n.mu.Unlock()
			return
		}
		prev := n.usage
		if prev != nil && len(prev.Windows) > 0 {
			n.usage = usageToProto(claude.Usage{Unavailable: u.Unavailable, Detail: u.Detail}, prev)
		} else {
			n.usage = &machinev1.ClaudeUsage{
				Unavailable:   "failed",
				Detail:        u.Detail,
				LastAttemptAt: timestamppb.Now(),
			}
		}
		n.mu.Unlock()
		n.kickStatus()
		return
	}
	n.mu.Lock()
	if !n.stillLocked(c) {
		n.mu.Unlock()
		return // another account's now
	}
	prev := n.usage
	if prev != nil && len(prev.Windows) > 0 && !prev.Stale && prev.FetchedAt.AsTime().After(u.At) {
		n.mu.Unlock()
		return // a newer reading is held
	}
	pb := usageToProto(claude.Usage{Windows: u.Windows, FetchedAt: u.At, Source: "claude_code_check", Plan: u.Plan}, nil)
	n.usage = pb
	n.usageAt = time.Now()
	n.mu.Unlock()
	if b, err := proto.Marshal(pb); err == nil {
		n.st.Set(kClaudeUsage+accountSuffix(c.key), b) // the account it is of, whichever is active by now
	}
	n.logUsage(pb, prev)
	n.kickStatus()
}

func (n *Machine) noteAgentChecked(name string, c accountCheck, u provider.PlanUsage) {
	n.mu.Lock()
	if !n.stillLocked(c) {
		n.mu.Unlock()
		return // another account's now
	}
	prev := n.agentUsage[name]
	if u.Unavailable == "" || u.Unavailable == provider.UsageNone { // its account's row says it gives none (工单 #294)
		if n.acctNoUsage == nil {
			n.acctNoUsage = map[string]bool{}
		}
		n.acctNoUsage[c.key] = u.Unavailable == provider.UsageNone
	}
	var pb *machinev1.ClaudeUsage
	switch {
	case u.Unavailable == "":
		pb = usageToProto(claude.Usage{Windows: u.Windows, FetchedAt: u.At, Source: name + "_check", Plan: u.Plan}, nil)
	case u.Unavailable == provider.UsageFailed && prev != nil && len(prev.Windows) > 0:
		pb = usageToProto(claude.Usage{Unavailable: u.Unavailable, Detail: u.Detail}, prev)
	case u.Unavailable == provider.UsageFailed:
		pb = &machinev1.ClaudeUsage{
			Unavailable:   "failed",
			Detail:        u.Detail,
			LastAttemptAt: timestamppb.Now(),
		}
	}
	if pb == nil && prev == nil {
		n.mu.Unlock()
		return
	}
	if pb == nil {
		delete(n.agentUsage, name)
	} else {
		n.agentUsage[name] = pb
	}
	n.mu.Unlock()
	key := kAgentUsage + c.key // the account it is of, whichever is active by now
	switch {
	case pb == nil:
		n.st.Set(key, []byte{}) // cleared
	case u.Unavailable == "":
		if b, err := proto.Marshal(pb); err == nil {
			n.st.Set(key, b)
		}
	}
	n.kickStatus()
}

// loadAgentUsage reads an agent's last good reading kept, as stale until
// a check asks again.
func (n *Machine) loadAgentUsage(name string) {
	if u := n.keptUsage(kAgentUsage + n.activeKey(name)); u != nil {
		n.agentUsage[name] = u
	}
}

// Event-triggered usage refresh (工单 #217): refreshes plan usage after a
// turn completes or >= 25,000 cumulative session tokens are consumed,
// rate-limited per agent with a 60s cooldown and short settle delay.
var (
	eventUsageCooldown    = 60 * time.Second
	eventUsageSettleDelay = 2 * time.Second
)

const eventUsageTokenDelta uint64 = 25_000

func hasUsageSource(agent string) bool {
	for _, s := range usageSources {
		if s.agent == agent {
			return true
		}
	}
	return false
}

func (n *Machine) noteSessionUsageActivity(sessionID, agent string, totalTokens uint64, turnCompleted bool) {
	if !hasUsageSource(agent) || !n.usageOn() {
		return
	}
	n.mu.Lock()
	defer n.mu.Unlock()
	if n.usageClosed {
		return
	}
	if n.sessionUsageTokens == nil {
		n.sessionUsageTokens = map[string]uint64{}
	}
	prevTok := n.sessionUsageTokens[sessionID]
	deltaTriggered := totalTokens >= prevTok+eventUsageTokenDelta
	if !turnCompleted && !deltaTriggered {
		return
	}
	if totalTokens > prevTok {
		n.sessionUsageTokens[sessionID] = totalTokens
	}
	if n.eventUsageAt == nil {
		n.eventUsageAt = map[string]time.Time{}
	}
	if last := n.eventUsageAt[agent]; !last.IsZero() && time.Since(last) < eventUsageCooldown {
		return
	}
	if n.eventUsageTimers == nil {
		n.eventUsageTimers = map[string]*time.Timer{}
	}
	if n.eventUsageTimers[agent] != nil {
		return // already armed to fire shortly
	}
	delay := eventUsageSettleDelay
	n.eventUsageTimers[agent] = time.AfterFunc(delay, func() {
		n.runEventUsageRefresh(agent)
	})
}

func (n *Machine) runEventUsageRefresh(agent string) {
	n.mu.Lock()
	delete(n.eventUsageTimers, agent)
	if n.usageClosed {
		n.mu.Unlock()
		return
	}
	if last := n.eventUsageAt[agent]; !last.IsZero() && time.Since(last) < eventUsageCooldown {
		n.mu.Unlock()
		return
	}
	n.eventUsageAt[agent] = time.Now()
	n.mu.Unlock()

	ctx, cancel := context.WithTimeout(context.Background(), 45*time.Second)
	defer cancel()

	if agent == "claude" {
		n.refreshClaudeUsageLocal(ctx)
		return
	}
	p := n.provider(agent)
	if p == nil {
		return
	}
	c := n.accountNow(agent)
	info := p.Discover(provider.AskUsage(provider.OnPurpose(ctx)))
	if !n.still(c) {
		return
	}
	n.checkedUsage(c, info)
}

// refreshClaudeUsageLocal reads Claude usage strictly from local cache or
// local CLI without ever calling the remote HTTP usage endpoint (工单 #217).
func (n *Machine) refreshClaudeUsageLocal(ctx context.Context) {
	n.mu.Lock()
	c := n.accountNowLocked("claude")
	account := ""
	if h := n.homed("claude"); h != nil {
		account = h.HomeDir()
	}
	info := n.infos["claude"]
	cache := n.usageCache
	cli := n.usageCLI
	n.mu.Unlock()

	var u claude.Usage
	found := false
	if cache != nil {
		cu := cache.Read(account)
		cu.Source = "claude_code_cache"
		if cu.Unavailable == "" && time.Since(cu.FetchedAt) < eventUsageCooldown {
			u = cu
			found = true
		}
	}
	if !found && cli != nil && info.Available && info.LoggedIn && info.Binary != "" {
		n.mu.Lock()
		key := info.Binary + "@" + info.Version
		noCLI := n.usageNoCLI[key]
		n.mu.Unlock()
		if !noCLI {
			var env []string
			if account != "" {
				env = []string{claude.HomeVar + "=" + account}
			}
			cu := cli.Read(ctx, info.Binary, env...)
			switch cu.Unavailable {
			case "":
				cu.Source = "claude_code"
				u = cu
				found = true
			case claude.CLIUnsupported:
				n.mu.Lock()
				n.usageNoCLI[key] = true
				n.mu.Unlock()
			}
		}
	}
	if !found {
		return
	}
	n.mu.Lock()
	if !n.stillLocked(c) || n.usageClosed {
		n.mu.Unlock()
		return
	}
	prev := n.usage
	pb := usageToProto(u, prev)
	n.usage = pb
	n.usageAt = time.Now()
	n.mu.Unlock()
	if b, err := proto.Marshal(pb); err == nil {
		n.st.Set(kClaudeUsage+accountSuffix(c.key), b)
	}
	n.logUsage(pb, prev)
	n.kickStatus()
}

func (n *Machine) stopEventUsageTimers() {
	n.mu.Lock()
	n.usageClosed = true
	for k, t := range n.eventUsageTimers {
		t.Stop()
		delete(n.eventUsageTimers, k)
	}
	n.mu.Unlock()
}
