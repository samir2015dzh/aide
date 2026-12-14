package machine

import (
	"cmp"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"regexp"
	"slices"
	"strings"
	"sync"
	"time"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	"github.com/samir2015dzh/aide/internal/provider"
	"github.com/samir2015dzh/aide/internal/shellenv"
	"google.golang.org/protobuf/types/known/timestamppb"
)

// Automatic quota warm-up (工单 #222, after magpie's daily warm-up): with it
// on for a coding agent, the machine sends the agent one tiny turn ("hi",
// its cheapest model, no tools, no project, nothing kept) to start a usage
// window the moment one may start, so the window counts from then and none
// of it goes unused.
//
// When: a window resets — the agent's own usage reading says when (its
// 5-hour and weekly windows, each told apart; Antigravity's by group of
// models) — and/or at daily times the owner gives. A reset rests on that
// reading only: with none, or one whose last refresh failed, no reset is
// acted on and it says it waits for one, and why (工单 #278). A daily time
// does not wait for it: it goes by the last reading's groups of models (one
// warm-up with none), each held back while a window its own last warm-up
// started may still run. Codex's and Antigravity's readings come only from
// their checks, so while it waits, it asks one again itself (rereads), at
// most every quotaWarmReread, longer after each that fails to bring one.
// A window is warmed once: not when a
// real session of the agent already ran a turn since it reset, nor twice
// for the same reset. A reset passed while the computer slept or aided was
// not running is caught up once when the scheduler next looks, while that
// window would still be running. Failures back off and, three in a row,
// stop it until the owner turns it off and on again; everything it sends
// is recorded and shown with what it cost.
//
// It and the prompt-cache warm-up of Antigravity sessions (工单 #214) never
// run at the same time for the same agent: this one waits while a session
// of the agent runs a turn or warms its cache, and #214's skips while this
// one runs (Sessions.quotaWarming).

const (
	kQuotaWarmup = "agent_quota_warmup"

	// quotaWarmPrompt is the whole turn.
	quotaWarmPrompt = "hi"
	// quotaWarmTimeout bounds one warm-up turn.
	quotaWarmTimeout = 90 * time.Second
	// quotaWarmLate is how late after a reset (or a daily time) a warm-up
	// still counts as on time; later, it is a catch-up.
	quotaWarmLate = 10 * time.Minute
	// quotaWarmRetry is the wait after a failed warm-up before the next try.
	quotaWarmRetry = 10 * time.Minute
	// quotaWarmMaxFailures failures in a row stop it.
	quotaWarmMaxFailures = 3
	// quotaWarmRecords is how many records are kept.
	quotaWarmRecords = 20
	// quotaWarmReread is the least wait between two rereads of a reading it
	// waits for (工单 #278); it doubles after each that brings none, up to
	// quotaWarmRereadMax.
	quotaWarmReread    = 15 * time.Minute
	quotaWarmRereadMax = time.Hour
)

// quotaWarmAgents are the agents it is offered for.
var quotaWarmAgents = []string{"claude", "codex", "antigravity"}

func quotaWarmAgent(agent string) bool { return slices.Contains(quotaWarmAgents, agent) }

var (
	dailyTimeRE  = regexp.MustCompile(`^([01]\d|2[0-3]):([0-5]\d)$`)
	minutesKeyRE = regexp.MustCompile(`^window_(\d+)m$`)
)

// quotaWarmState is one agent's setting and where it stands, kept as JSON.
type quotaWarmState struct {
	Enabled bool     `json:"enabled"`
	OnReset bool     `json:"on_reset"`
	Times   []string `json:"times,omitempty"`
	// Seen: the latest reset time each window was seen with; Handled: the
	// reset each window was last warmed (or found warm) for. Keyed by
	// windowID.
	Seen    map[string]time.Time `json:"seen,omitempty"`
	Handled map[string]time.Time `json:"handled,omitempty"`
	// DailyDone: the day ("2006-01-02") each daily time was last done for.
	DailyDone map[string]string `json:"daily_done,omitempty"`
	// Warmed: when a warm-up of each group of models (its label, "" for an
	// agent with one) last went through: without a fresh reading, its
	// windows count as running for as long as they run (工单 #278).
	Warmed   map[string]time.Time `json:"warmed,omitempty"`
	Failures int                  `json:"failures,omitempty"`
	NextTry  time.Time            `json:"next_try,omitzero"`
	Stopped  bool                 `json:"stopped,omitempty"`
	Detail   string               `json:"detail,omitempty"`
	Records  []quotaWarmRecord    `json:"records,omitempty"`
}

type quotaWarmRecord struct {
	At      time.Time `json:"at"`
	Trigger string    `json:"trigger"`
	Windows []string  `json:"windows,omitempty"`
	ResetAt time.Time `json:"reset_at,omitzero"`
	Model   string    `json:"model,omitempty"`
	In      uint64    `json:"in,omitempty"`
	Out     uint64    `json:"out,omitempty"`
	CostUSD float64   `json:"cost_usd,omitempty"`
	OK      bool      `json:"ok"`
	Error   string    `json:"error,omitempty"`
	Millis  uint32    `json:"millis,omitempty"`
}

// quotaWarmResult is what one warm-up turn came to.
type quotaWarmResult struct {
	Model   string
	In, Out uint64
	CostUSD float64
	Err     error
	Millis  uint32
}

// quotaWarmer is the machine's warm-up scheduler.
type quotaWarmer struct {
	mu      sync.Mutex
	states  map[string]*quotaWarmState
	running map[string]bool
	// view is how the last look found each agent ("watching",
	// "waiting_reading"), its detail and the next reset it waits for.
	view map[string]quotaWarmView
	// reread: each agent's rereads of a reading it waits for (工单 #278).
	reread map[string]quotaWarmRereads
	// lastTurn: when a real session of each agent last ended a turn here.
	lastTurn map[string]time.Time
	// now, run, loc: the clock, the turn and the time zone (tests).
	now func() time.Time
	run func(ctx context.Context, agent, model, effort string) quotaWarmResult
	loc func() *time.Location
	// sync: tick runs warm-ups in place, not in goroutines (tests).
	sync bool
	// kick wakes the loop at once (a setting changed: how it stands is
	// said without waiting for the next minute).
	kick     chan struct{}
	kickOnce sync.Once
}

func (q *quotaWarmer) kicker() chan struct{} {
	q.kickOnce.Do(func() { q.kick = make(chan struct{}, 1) })
	return q.kick
}

type quotaWarmView struct {
	state, detail string
	// reason says why it waits for a reading (QuotaWarmup.reason).
	reason string
	next   time.Time
	// reread: when it asks for the reading again, while it waits.
	reread time.Time
}

// quotaWarmRereads is where an agent's rereads stand: when the last began,
// how many in a row brought no reading, whether one runs, and why the last
// brought none when its reading does not say (the agent is not here, not
// signed in, has no plan usage).
type quotaWarmRereads struct {
	at             time.Time
	misses         int
	running        bool
	reason, detail string
}

func (q *quotaWarmer) clock() time.Time {
	if q.now != nil {
		return q.now()
	}
	return time.Now()
}

func (n *Machine) loadQuotaWarmup() {
	m := map[string]*quotaWarmState{}
	if b, _ := n.st.Get(kQuotaWarmup); len(b) > 0 {
		_ = json.Unmarshal(b, &m)
	}
	n.qw.mu.Lock()
	n.qw.states = m
	n.qw.mu.Unlock()
}

// saveQuotaWarmupLocked keeps the states; qw.mu is held.
func (n *Machine) saveQuotaWarmupLocked() {
	b, err := json.Marshal(n.qw.states)
	if err != nil {
		return
	}
	if err := n.st.Set(kQuotaWarmup, b); err != nil {
		n.log.Warn("keeping the quota warm-up state", "err", err)
	}
}

// setQuotaWarmup sets an agent's warm-up (the owner's command). Turning it
// on again starts afresh after a stop.
func (n *Machine) setQuotaWarmup(c *identityv1.SetAgentQuotaWarmup) error {
	if c == nil || strings.TrimSpace(c.Agent) == "" {
		return errors.New("which coding agent?")
	}
	if !quotaWarmAgent(c.Agent) {
		return fmt.Errorf("%s has no automatic quota warm-up (only Claude Code, Codex and Antigravity do)", c.Agent)
	}
	var times []string
	for _, t := range c.DailyTimes {
		t = strings.TrimSpace(t)
		if !dailyTimeRE.MatchString(t) {
			return fmt.Errorf("%q is not a time of day (HH:MM)", t)
		}
		if !slices.Contains(times, t) {
			times = append(times, t)
		}
	}
	slices.Sort(times)
	if len(times) > 12 {
		return errors.New("at most 12 daily times")
	}
	if c.Enabled && !c.OnReset && len(times) == 0 {
		return errors.New("say when to warm it: at a window's reset, at daily times, or both")
	}
	n.qw.mu.Lock()
	if n.qw.states == nil {
		n.qw.states = map[string]*quotaWarmState{}
	}
	s := n.qw.states[c.Agent]
	if s == nil {
		s = &quotaWarmState{}
		n.qw.states[c.Agent] = s
	}
	wasOn := s.Enabled
	s.Enabled, s.OnReset, s.Times = c.Enabled, c.OnReset, times
	if c.Enabled && !wasOn {
		// On again: what stopped it is forgotten, and resets already past
		// are not warmed for (only those from now on).
		s.Stopped, s.Failures, s.NextTry, s.Detail = false, 0, time.Time{}, ""
		delete(n.qw.view, c.Agent)
		now := n.qw.clock()
		for id, at := range s.Seen {
			if !at.After(now) {
				if s.Handled == nil {
					s.Handled = map[string]time.Time{}
				}
				s.Handled[id] = at
			}
		}
		s.DailyDone = nil
	}
	n.saveQuotaWarmupLocked()
	n.qw.mu.Unlock()
	n.audit.Log(AuditRecord{Kind: "quota_warmup", Subject: c.Agent, Decision: map[bool]string{true: "on", false: "off"}[c.Enabled]})
	select {
	case n.qw.kicker() <- struct{}{}:
	default:
	}
	n.kickStatus()
	return nil
}

// noteRealTurn: a real session of agent ended a turn (it starts a window
// as well as a warm-up would).
func (n *Machine) noteRealTurn(agent string) {
	if !quotaWarmAgent(agent) {
		return
	}
	n.qw.mu.Lock()
	if n.qw.lastTurn == nil {
		n.qw.lastTurn = map[string]time.Time{}
	}
	n.qw.lastTurn[agent] = n.qw.clock()
	n.qw.mu.Unlock()
}

// quotaWarming: a warm-up of agent runs now (for #214 to wait).
func (n *Machine) quotaWarming(agent string) bool {
	n.qw.mu.Lock()
	defer n.qw.mu.Unlock()
	return n.qw.running[agent]
}

// quotaWarmLoop runs the scheduler until ctx ends: at each minute, by the
// wall clock, so that a reset passed while the computer slept is seen the
// minute it wakes.
func (n *Machine) quotaWarmLoop(ctx context.Context) {
	kick := n.qw.kicker()
	kicked := false
	for {
		n.quotaWarmTick(ctx)
		if kicked {
			n.kickStatus() // how it stands now, said at once
			kicked = false
		}
		now := time.Now()
		t := time.NewTimer(max(now.Truncate(time.Minute).Add(time.Minute).Sub(now)+50*time.Millisecond, time.Second))
		select {
		case <-ctx.Done():
			t.Stop()
			return
		case <-t.C:
		case <-kick:
			t.Stop()
			kicked = true
		}
	}
}

// windowID tells a window apart: its key, with its group of models when the
// agent has several (Antigravity's labels).
func windowID(w *machinev1.UsageWindow) string {
	if w.Label != "" {
		return w.Label + " · " + w.Key
	}
	return w.Key
}

// windowLength is how long a window runs: past that after its reset, the
// reset is too old to warm for (the window would be over anyway).
func windowLength(key string) time.Duration {
	switch {
	case key == "five_hour":
		return 5 * time.Hour
	case key == "seven_day" || strings.HasPrefix(key, "seven_day"):
		return 7 * 24 * time.Hour
	case key == "window_1440m":
		return 24 * time.Hour
	}
	if m := minutesKeyRE.FindStringSubmatch(key); m != nil {
		var mins int
		fmt.Sscanf(m[1], "%d", &mins)
		if mins > 0 {
			return time.Duration(mins) * time.Minute
		}
	}
	return 5 * time.Hour
}

// groupLength is how long the shortest window of group g (a label) of
// windows runs: 5 hours when none is known.
func groupLength(windows []*machinev1.UsageWindow, g string) time.Duration {
	var d time.Duration
	for _, w := range windows {
		if l := windowLength(w.Key); w.Label == g && (d == 0 || l < d) {
			d = l
		}
	}
	return cmp.Or(d, 5*time.Hour)
}

// warmWindows are the windows of a reading a warm-up starts: Claude Code's
// 5-hour and weekly (its per-model weekly limits are started by those
// models only); every window of the others.
func warmWindows(agent string, r *machinev1.ClaudeUsage) []*machinev1.UsageWindow {
	var out []*machinev1.UsageWindow
	for _, w := range r.GetWindows() {
		if agent == "claude" && w.Key != "five_hour" && w.Key != "seven_day" {
			continue
		}
		out = append(out, w)
	}
	return out
}

// quotaWarmReading is agent's usage reading now.
func (n *Machine) quotaWarmReading(agent string) *machinev1.ClaudeUsage {
	n.mu.Lock()
	defer n.mu.Unlock()
	if agent == "claude" {
		return n.usage
	}
	return n.agentUsage[agent]
}

// quotaWarmWaitingLocked says why agent waits for a reading (r: the one it
// has, if any) and whether to reread it now: Codex's and Antigravity's come
// only from their checks, so one is asked again, at most every
// quotaWarmReread and longer after each that brought none (Claude Code's
// own sources are read again every usageEvery anyway). qw.mu is held.
func (n *Machine) quotaWarmWaitingLocked(agent string, r *machinev1.ClaudeUsage, usageOn bool, now time.Time) (v quotaWarmView, reread bool) {
	v.state = "waiting_reading"
	switch {
	case r == nil || len(r.Windows) == 0 && r.Unavailable == "":
		v.reason = "no_reading"
	case len(r.Windows) == 0:
		v.reason, v.detail = "read_failed", r.Detail
	case r.Detail == "":
		// Kept from before aided started; not read again since.
		v.reason = "not_reread"
	default:
		v.reason, v.detail = "refresh_failed", r.Detail
	}
	if agent == "claude" || !usageOn {
		return v, false
	}
	if n.qw.reread == nil {
		n.qw.reread = map[string]quotaWarmRereads{}
	}
	rr := n.qw.reread[agent]
	if rr.reason != "" {
		v.reason, v.detail = rr.reason, rr.detail
	}
	if rr.running {
		v.reason = "rereading"
		return v, false
	}
	wait := min(quotaWarmReread<<min(rr.misses, 4), quotaWarmRereadMax)
	if !rr.at.IsZero() && now.Sub(rr.at) < wait {
		v.reread = rr.at.Add(wait)
		return v, false
	}
	rr.at, rr.running = now, true
	n.qw.reread[agent] = rr
	v.reason = "rereading"
	return v, true
}

// quotaWarmRereadNow asks agent's check for its plan usage once, as the
// owner's Check Again would (工单 #278), and notes why it brought no reading
// when the reading itself will not say.
func (n *Machine) quotaWarmRereadNow(agent string) {
	reason, detail := "", ""
	got := false
	defer func() {
		n.qw.mu.Lock()
		rr := n.qw.reread[agent]
		rr.running, rr.reason, rr.detail = false, reason, detail
		if got {
			rr.misses = 0
		} else {
			rr.misses++
		}
		n.qw.reread[agent] = rr
		n.qw.mu.Unlock()
		select {
		case n.qw.kicker() <- struct{}{}: // how it stands now, said at once
		default:
		}
	}()
	p := n.provider(agent)
	if p == nil {
		reason = "agent_missing"
		return
	}
	c := n.accountNow(agent)
	ctx, cancel := context.WithTimeout(context.Background(), 2*time.Minute)
	defer cancel()
	info := p.Discover(provider.AskUsage(provider.OnPurpose(ctx)))
	if !n.still(c) {
		return // another account's now: its own check reads it
	}
	n.checkedUsage(c, info)
	u := info.PlanUsage
	switch {
	case !info.Available:
		reason, detail = "agent_missing", info.Detail
	case u == nil && info.LoginUnconfirmed:
		reason = "signin_unknown"
	case u == nil && !info.LoggedIn:
		reason = "signed_out"
	case u == nil:
		reason = "not_asked"
	case u.Unavailable == provider.UsageNone:
		reason, detail = "no_usage", u.Detail
	case u.Unavailable == "":
		got = true
	}
	// A failed ask: the reading says why (checkedUsage).
}

// quotaWarmTick looks at each agent once: what is due is warmed.
func (n *Machine) quotaWarmTick(ctx context.Context) {
	for _, agent := range quotaWarmAgents {
		n.quotaWarmAgentTick(ctx, agent)
	}
}

// warmJob is one warm-up turn to send: for which windows (one group of
// models), why, after which reset.
type warmJob struct {
	trigger string
	ids     []string
	label   string
	resetAt time.Time
	daily   string // the daily time it is for
}

func (n *Machine) quotaWarmAgentTick(ctx context.Context, agent string) {
	n.qw.mu.Lock()
	s := n.qw.states[agent]
	if s == nil || !s.Enabled || n.qw.running[agent] {
		n.qw.mu.Unlock()
		return
	}
	n.qw.mu.Unlock()
	reading := n.quotaWarmReading(agent)
	busy := n.sessions.agentBusy(agent)
	paused, _ := n.sessions.agentPausedUntil(agent)
	machinePaused := n.isPaused()
	usageOn := n.usageOn()

	n.qw.mu.Lock()
	defer n.qw.mu.Unlock()
	s = n.qw.states[agent]
	if s == nil || !s.Enabled || n.qw.running[agent] {
		return
	}
	now := n.qw.clock()
	if n.qw.view == nil {
		n.qw.view = map[string]quotaWarmView{}
	}
	if s.Stopped {
		n.qw.view[agent] = quotaWarmView{state: "stopped", detail: s.Detail}
		return
	}
	// Without a fresh reading no reset is acted on: it says why it waits,
	// asks for one again, and only its daily times go (工单 #278).
	fresh := reading != nil && len(reading.Windows) > 0 && !reading.Stale
	if !fresh {
		v, reread := n.quotaWarmWaitingLocked(agent, reading, usageOn, now)
		n.qw.view[agent] = v
		if reread {
			if n.qw.sync {
				n.qw.mu.Unlock()
				n.quotaWarmRereadNow(agent)
				n.qw.mu.Lock()
			} else {
				go n.quotaWarmRereadNow(agent)
			}
		}
		if len(s.Times) == 0 {
			return
		}
	} else if !n.qw.reread[agent].running {
		delete(n.qw.reread, agent) // read again: the next wait starts afresh
	}
	// What the reading says, kept for when a refresh drops a window's
	// reset (a window not started yet reads with none).
	changed := false
	if s.Seen == nil {
		s.Seen = map[string]time.Time{}
	}
	if s.Handled == nil {
		s.Handled = map[string]time.Time{}
	}
	windows := warmWindows(agent, reading)
	labels := map[string]string{}
	for _, w := range windows {
		id := windowID(w)
		labels[id] = w.Label
		if w.ResetsAt != nil {
			if at := w.ResetsAt.AsTime(); at.After(s.Seen[id]) {
				s.Seen[id] = at
				changed = true
			}
		}
	}
	lastTurn := n.qw.lastTurn[agent]
	var next time.Time
	known := false
	due := map[string]*warmJob{} // by group of models
	for _, w := range windows {
		id := windowID(w)
		at := s.Seen[id]
		if at.IsZero() || !fresh {
			continue
		}
		known = true
		if now.Before(at) {
			if next.IsZero() || at.Before(next) {
				next = at
			}
			continue
		}
		if !s.Handled[id].Before(at) {
			continue // warmed (or found warm) for this reset
		}
		// Too old to act on, or a real turn started it: nothing to send.
		if now.Sub(at) >= windowLength(w.Key) || lastTurn.After(at) {
			s.Handled[id] = at
			changed = true
			continue
		}
		if !s.OnReset {
			continue
		}
		j := due[w.Label]
		if j == nil {
			j = &warmJob{trigger: "reset", label: w.Label, resetAt: at}
			due[w.Label] = j
		}
		j.ids = append(j.ids, id)
		if at.After(j.resetAt) {
			j.resetAt = at
		}
	}
	// Daily times: once a day each, on time (a time passed while asleep is
	// not caught up: the next reset or the next day's time is), and not
	// when its windows are already running.
	var dailyDue []string
	var dailyDay string
	if len(s.Times) > 0 {
		loc := time.Local
		if n.qw.loc != nil {
			loc = n.qw.loc()
		}
		local := now.In(loc)
		day := local.Format("2006-01-02")
		dailyDay = day
		for _, t := range s.Times {
			var hh, mm int
			fmt.Sscanf(t, "%d:%d", &hh, &mm)
			at := time.Date(local.Year(), local.Month(), local.Day(), hh, mm, 0, 0, loc)
			if s.DailyDone[t] == day || now.Before(at) {
				continue
			}
			if now.Sub(at) > quotaWarmLate {
				if s.DailyDone == nil {
					s.DailyDone = map[string]string{}
				}
				s.DailyDone[t] = day
				changed = true
				continue
			}
			// The groups whose windows are not running now. Without a
			// fresh reading: the last reading's groups (one, with none),
			// each running while what its last warm-up started may run.
			groups := map[string]bool{}
			running := map[string]bool{}
			for _, w := range windows {
				groups[w.Label] = true
				if s.Seen[windowID(w)].After(now) {
					running[w.Label] = true
				}
			}
			if !fresh {
				if len(groups) == 0 {
					groups[""] = true
				}
				for g := range groups {
					if at := s.Warmed[g]; !at.IsZero() && now.Sub(at) < groupLength(windows, g) {
						running[g] = true
					}
				}
			}
			added := false
			for g := range groups {
				if running[g] || due[g] != nil {
					continue
				}
				due[g] = &warmJob{trigger: "daily", label: g, daily: t}
				added = true
			}
			if added {
				dailyDue = append(dailyDue, t)
			} else if len(groups) > 0 {
				if s.DailyDone == nil {
					s.DailyDone = map[string]string{}
				}
				s.DailyDone[t] = day
				changed = true
			}
		}
	}
	defer func() {
		if changed {
			n.saveQuotaWarmupLocked()
		}
	}()
	switch {
	case !fresh: // said above
	case !known && len(due) == 0:
		n.qw.view[agent] = quotaWarmView{state: "waiting_reading", reason: "no_resets", detail: "its usage reading does not say when its windows reset"}
		return
	default:
		n.qw.view[agent] = quotaWarmView{state: "watching", next: next}
	}
	if len(due) == 0 {
		return
	}
	// Not now: a session of it is at work (it starts the window itself, or
	// warms its cache, #214), it or the machine is paused, or the last
	// failure's wait is not over. The next minute looks again.
	if busy || paused || machinePaused || now.Before(s.NextTry) {
		return
	}
	if len(dailyDue) > 0 {
		if s.DailyDone == nil {
			s.DailyDone = map[string]string{}
		}
		for _, t := range dailyDue {
			s.DailyDone[t] = dailyDay
		}
		changed = true
	}
	jobs := make([]*warmJob, 0, len(due))
	for _, j := range due {
		// Late for a reset it had not tried yet: the machine slept (a retry
		// after a failure is still the reset's).
		if j.trigger == "reset" && now.Sub(j.resetAt) > quotaWarmLate && s.Failures == 0 {
			j.trigger = "catch_up"
		}
		jobs = append(jobs, j)
	}
	slices.SortFunc(jobs, func(a, b *warmJob) int { return strings.Compare(a.label, b.label) })
	if n.qw.running == nil {
		n.qw.running = map[string]bool{}
	}
	n.qw.running[agent] = true
	work := func() { n.runQuotaWarmJobs(ctx, agent, jobs) }
	if n.qw.sync {
		n.qw.mu.Unlock()
		work()
		n.qw.mu.Lock()
		return
	}
	go work()
}

// runQuotaWarmJobs sends the warm-ups of one look, one after another, and
// records each.
func (n *Machine) runQuotaWarmJobs(ctx context.Context, agent string, jobs []*warmJob) {
	defer func() {
		n.qw.mu.Lock()
		delete(n.qw.running, agent)
		n.qw.mu.Unlock()
		n.kickStatus()
	}()
	anyOK := false
	for _, j := range jobs {
		model, effort := n.quotaWarmModel(agent, j.label)
		run := n.qw.run
		if run == nil {
			run = n.quotaWarmTurn
		}
		res := run(ctx, agent, model, effort)
		now := n.qw.clock()
		rec := quotaWarmRecord{At: now, Trigger: j.trigger, Windows: j.ids, ResetAt: j.resetAt, Model: cmp.Or(res.Model, model),
			In: res.In, Out: res.Out, CostUSD: res.CostUSD, OK: res.Err == nil, Millis: res.Millis}
		if res.Err != nil {
			rec.Error = res.Err.Error()
		}
		n.qw.mu.Lock()
		s := n.qw.states[agent]
		if s == nil || !s.Enabled {
			n.qw.mu.Unlock()
			return
		}
		s.Records = append([]quotaWarmRecord{rec}, s.Records...)
		if len(s.Records) > quotaWarmRecords {
			s.Records = s.Records[:quotaWarmRecords]
		}
		if res.Err == nil {
			anyOK = true
			s.Failures, s.NextTry, s.Detail = 0, time.Time{}, ""
			if s.Warmed == nil {
				s.Warmed = map[string]time.Time{}
			}
			s.Warmed[j.label] = now
			for _, id := range j.ids {
				if s.Handled == nil {
					s.Handled = map[string]time.Time{}
				}
				s.Handled[id] = s.Seen[id]
			}
		} else {
			s.Failures++
			s.NextTry = now.Add(quotaWarmRetry)
			s.Detail = rec.Error
			if s.Failures >= quotaWarmMaxFailures {
				s.Stopped = true
				s.Detail = fmt.Sprintf("stopped after %d failed warm-ups in a row: %s", s.Failures, rec.Error)
				n.log.Warn("quota warm-up stopped", "agent", agent, "err", rec.Error)
			}
		}
		n.saveQuotaWarmupLocked()
		stopped := s.Stopped
		n.qw.mu.Unlock()
		n.audit.Log(AuditRecord{Kind: "quota_warmup", Subject: agent, Decision: map[bool]string{true: "sent", false: "failed"}[res.Err == nil], Reason: j.trigger + " " + rec.Model + " " + rec.Error})
		if res.Err != nil || stopped {
			break // the next look tries again, after its wait
		}
	}
	if anyOK {
		// The window it started, read back: its reset is then the next one.
		go n.runEventUsageRefresh(agent)
	}
}

// quotaWarmModel picks the model (and the least effort it takes) a warm-up
// of agent's group of models is sent with: the cheapest, as magpie warms
// Claude Code with Haiku.
func (n *Machine) quotaWarmModel(agent, label string) (model, effort string) {
	if agent == "claude" {
		return "haiku", ""
	}
	n.mu.Lock()
	a := &machinev1.AgentStatus{Name: agent}
	n.agentModels(a, n.infos[agent])
	n.mu.Unlock()
	models := slices.Clone(a.Models)
	for _, c := range a.ModelCatalogs {
		for _, m := range c.Models {
			if !slices.ContainsFunc(models, func(x *machinev1.AgentModel) bool { return x.Id == m.Id }) {
				models = append(models, m)
			}
		}
	}
	m := cheapestModel(models, label)
	if m == nil {
		return "", ""
	}
	return m.Id, leastEffort(m.Efforts)
}

// cheapestModel is the cheapest of models in label's group of models (its
// name's makers: "Gemini Models" → gemini; "Claude and GPT models" → claude,
// gpt): by its input price when known, else one named as a small one.
func cheapestModel(models []*machinev1.AgentModel, label string) *machinev1.AgentModel {
	var makers []string
	for _, w := range []string{"gemini", "claude", "gpt"} {
		if strings.Contains(strings.ToLower(label), w) {
			makers = append(makers, w)
		}
	}
	var in []*machinev1.AgentModel
	for _, m := range models {
		id := strings.ToLower(m.Id + " " + m.Name)
		if len(makers) == 0 || slices.ContainsFunc(makers, func(w string) bool { return strings.Contains(id, w) }) {
			in = append(in, m)
		}
	}
	small := func(m *machinev1.AgentModel) int {
		id := strings.ToLower(m.Id + " " + m.Name)
		for i, w := range []string{"haiku", "flash-lite", "nano", "mini", "flash", "low"} {
			if strings.Contains(id, w) {
				return i
			}
		}
		return 99
	}
	slices.SortStableFunc(in, func(a, b *machinev1.AgentModel) int {
		pa, pb := a.InputCostPerMillion, b.InputCostPerMillion
		switch {
		case pa > 0 && pb > 0 && pa != pb:
			return cmp.Compare(pa, pb)
		case pa > 0 && pb == 0:
			return -1
		case pb > 0 && pa == 0:
			return 1
		}
		return cmp.Compare(small(a), small(b))
	})
	if len(in) == 0 {
		return nil
	}
	return in[0]
}

// leastEffort is the least reasoning effort of efforts ("" when it takes
// none).
func leastEffort(efforts []string) string {
	for _, e := range []string{"minimal", "none", "low"} {
		if slices.Contains(efforts, e) {
			return e
		}
	}
	return ""
}

// quotaWarmTurn sends the warm-up turn: the agent's own sign-in on this
// machine, in a folder of its own that goes after, no tools, nothing kept.
func (n *Machine) quotaWarmTurn(ctx context.Context, agent, model, effort string) quotaWarmResult {
	start := time.Now()
	res := quotaWarmResult{Model: model}
	done := func(err error) quotaWarmResult {
		res.Err, res.Millis = err, uint32(time.Since(start).Milliseconds())
		return res
	}
	p := n.provider(agent)
	if p == nil {
		return done(fmt.Errorf("no %s here", agent))
	}
	dir, err := os.MkdirTemp("", "aide-warm-")
	if err != nil {
		return done(err)
	}
	defer os.RemoveAll(dir)
	tmp := filepath.Join(dir, "tmp")
	os.Mkdir(tmp, 0o700)
	ctx, cancel := context.WithTimeout(ctx, quotaWarmTimeout)
	defer cancel()
	acct, release, err := n.accountEnv(agent, n.activeAccount(agent))
	if err != nil {
		return done(err)
	}
	defer release()
	env := append(shellenv.Env(tmp), acct...)
	sess, err := p.Start(ctx, provider.StartSpec{WorkDir: dir, TempDir: tmp, Prompt: quotaWarmPrompt, Model: model, Effort: effort, Env: env,
		Ephemeral: true, Title: "Aide quota warm-up",
		Gate: func(context.Context, provider.ToolAction) provider.Decision {
			return provider.Decision{Reason: "a quota warm-up uses no tools"}
		}})
	if err != nil {
		return done(err)
	}
	ref := ""
	defer func() {
		sess.Close()
		// Codex lists every thread in its apps: this one is archived.
		if a, ok := p.(provider.Archiver); ok && ref != "" && agent == "codex" {
			actx, acancel := context.WithTimeout(context.Background(), 20*time.Second)
			_ = a.Archive(actx, ref, true, env)
			acancel()
		}
	}()
	for {
		select {
		case <-ctx.Done():
			return done(errors.New("no answer in time"))
		case <-sess.Done():
			why := errors.New("it stopped before answering")
			if err := sess.Err(); err != nil && !errors.Is(err, fs.ErrClosed) {
				why = err
			}
			return done(why)
		case e := <-sess.Events():
			switch e.Kind {
			case provider.EventRef:
				if e.Ref != "" {
					ref = e.Ref
				}
				if e.Model != "" {
					res.Model = e.Model
				}
			case provider.EventError:
				return done(errors.New(cmp.Or(strings.TrimSpace(e.Text), "it failed")))
			case provider.EventTurnCompleted:
				res.In, res.Out = e.Usage.InputTokens, e.Usage.OutputTokens
				res.CostUSD = e.Usage.CostUSD
				if res.CostUSD == 0 {
					res.CostUSD, _ = n.estimateTurnCost(agent, res.Model, res.In, res.Out)
				}
				if e.IsError || notSignedInReply.MatchString(e.Text) {
					return done(errors.New(cmp.Or(strings.TrimSpace(e.Text), "its turn failed")))
				}
				return done(nil)
			}
		}
	}
}

// quotaWarmInStatus fills each agent's warm-up into the machine's status.
func (n *Machine) quotaWarmInStatus(agents []*machinev1.AgentStatus) {
	n.qw.mu.Lock()
	defer n.qw.mu.Unlock()
	for _, a := range agents {
		if !quotaWarmAgent(a.Name) {
			continue
		}
		w := &machinev1.QuotaWarmup{}
		s := n.qw.states[a.Name]
		if s != nil {
			w.Enabled, w.OnReset, w.DailyTimes = s.Enabled, s.OnReset, s.Times
			for _, r := range s.Records {
				pr := &machinev1.QuotaWarmupRecord{At: timestamppb.New(r.At), Trigger: r.Trigger, Windows: r.Windows, Model: r.Model,
					InputTokens: int64(r.In), OutputTokens: int64(r.Out), CostUsd: r.CostUSD, Ok: r.OK, Error: r.Error, Millis: r.Millis}
				if !r.ResetAt.IsZero() {
					pr.WindowResetAt = timestamppb.New(r.ResetAt)
				}
				w.Records = append(w.Records, pr)
			}
		}
		if s != nil && s.Enabled {
			v := n.qw.view[a.Name]
			w.State, w.Detail, w.Reason = v.state, v.detail, v.reason
			if !v.reread.IsZero() {
				w.RereadAt = timestamppb.New(v.reread)
			}
			switch {
			case s.Stopped:
				w.State, w.Detail = "stopped", s.Detail
			case n.qw.running[a.Name]:
				w.State = "running"
			case w.State == "":
				w.State = "watching"
			}
			if !v.next.IsZero() {
				w.NextResetAt = timestamppb.New(v.next)
			}
		}
		a.QuotaWarmup = w
	}
}
