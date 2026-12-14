package machine

import (
	"context"
	"errors"
	"slices"
	"strings"
	"sync"
	"testing"
	"time"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	"github.com/samir2015dzh/aide/internal/provider"
	"google.golang.org/protobuf/types/known/timestamppb"
)

// warmCall is one warm-up turn the scheduler asked for.
type warmCall struct{ agent, model, effort string }

// warmHarness is a machine whose quota warm-up runs on a clock the test
// sets, its turns recorded (and failing while fail says so).
type warmHarness struct {
	*harness
	now   time.Time
	mu    sync.Mutex
	calls []warmCall
	fail  error
}

func newWarmHarness(t *testing.T) *warmHarness {
	w := &warmHarness{harness: newHarness(t, DefaultLimits()), now: time.Date(2026, 12, 1, 9, 0, 0, 0, time.UTC)}
	w.n.qw.now = func() time.Time { return w.now }
	w.n.qw.loc = func() *time.Location { return time.UTC }
	w.n.qw.sync = true
	w.n.qw.run = func(_ context.Context, agent, model, effort string) quotaWarmResult {
		w.mu.Lock()
		defer w.mu.Unlock()
		w.calls = append(w.calls, warmCall{agent, model, effort})
		if w.fail != nil {
			return quotaWarmResult{Model: model, Err: w.fail}
		}
		return quotaWarmResult{Model: model, In: 12, Out: 3, CostUSD: 0.0001}
	}
	return w
}

func (w *warmHarness) set(agent string, on, onReset bool, times ...string) {
	w.t.Helper()
	if err := w.n.setQuotaWarmup(&identityv1.SetAgentQuotaWarmup{Agent: agent, Enabled: on, OnReset: onReset, DailyTimes: times}); err != nil {
		w.t.Fatal(err)
	}
}

// reading sets agent's usage reading: windows by key → when they reset (zero: not said).
func (w *warmHarness) reading(agent string, stale bool, windows ...*machinev1.UsageWindow) {
	u := &machinev1.ClaudeUsage{Windows: windows, Stale: stale, FetchedAt: timestamppb.New(w.now)}
	w.n.mu.Lock()
	defer w.n.mu.Unlock()
	if agent == "claude" {
		w.n.usage = u
		return
	}
	if w.n.agentUsage == nil {
		w.n.agentUsage = agentUsages{}
	}
	w.n.agentUsage[agent] = u
}

func win(key, label string, resets time.Time) *machinev1.UsageWindow {
	u := &machinev1.UsageWindow{Key: key, Label: label, Utilization: 10}
	if !resets.IsZero() {
		u.ResetsAt = timestamppb.New(resets)
	}
	return u
}

func (w *warmHarness) tick(at time.Time) {
	w.now = at
	w.n.quotaWarmTick(context.Background())
}

func (w *warmHarness) count() int {
	w.mu.Lock()
	defer w.mu.Unlock()
	return len(w.calls)
}

func (w *warmHarness) status(agent string) *machinev1.QuotaWarmup {
	w.t.Helper()
	a := []*machinev1.AgentStatus{{Name: agent}}
	w.n.quotaWarmInStatus(a)
	return a[0].QuotaWarmup
}

func TestQuotaWarmupSetting(t *testing.T) {
	w := newWarmHarness(t)
	for _, c := range []struct {
		name string
		cmd  *identityv1.SetAgentQuotaWarmup
		want string
	}{
		{"an agent without it", &identityv1.SetAgentQuotaWarmup{Agent: "deepseek", Enabled: true, OnReset: true}, "only Claude Code, Codex and Antigravity"},
		{"not a time", &identityv1.SetAgentQuotaWarmup{Agent: "claude", Enabled: true, DailyTimes: []string{"9am"}}, "not a time of day"},
		{"no time and no reset", &identityv1.SetAgentQuotaWarmup{Agent: "claude", Enabled: true}, "say when"},
	} {
		if err := w.n.setQuotaWarmup(c.cmd); err == nil || !strings.Contains(err.Error(), c.want) {
			t.Errorf("%s: %v, want %q", c.name, err, c.want)
		}
	}
	w.set("codex", true, false, "18:30", "08:05", "08:05")
	s := w.status("codex")
	if !s.Enabled || s.OnReset || !slices.Equal(s.DailyTimes, []string{"08:05", "18:30"}) {
		t.Fatalf("kept as %+v", s)
	}
	// Kept across a restart of aided.
	w.n.loadQuotaWarmup()
	if got := w.status("codex").DailyTimes; !slices.Equal(got, []string{"08:05", "18:30"}) {
		t.Fatalf("after a reload: %v", got)
	}
	// Off: nothing in status but what is set.
	w.set("claude", false, true)
	if s := w.status("claude"); s.Enabled || s.State != "" {
		t.Fatalf("off: %+v", s)
	}
}

func TestQuotaWarmupWaitsForAReading(t *testing.T) {
	w := newWarmHarness(t)
	w.set("claude", true, true)
	w.tick(w.now)
	if s := w.status("claude"); s.State != "waiting_reading" || w.count() != 0 {
		t.Fatalf("no reading: %+v, %d sent", s, w.count())
	}
	// A reading whose last refresh failed: its reset is not acted on.
	reset := w.now.Add(-time.Minute)
	w.reading("claude", true, win("five_hour", "", reset))
	w.tick(w.now)
	if s := w.status("claude"); s.State != "waiting_reading" || w.count() != 0 {
		t.Fatalf("stale reading: %+v, %d sent", s, w.count())
	}
	// One that does not say when its windows reset.
	w.reading("claude", false, win("five_hour", "", time.Time{}))
	w.tick(w.now)
	if s := w.status("claude"); s.State != "waiting_reading" || w.count() != 0 {
		t.Fatalf("no reset time: %+v, %d sent", s, w.count())
	}
}

func TestQuotaWarmupAtAReset(t *testing.T) {
	w := newWarmHarness(t)
	w.set("claude", true, true)
	reset := w.now.Add(30 * time.Minute)
	week := w.now.Add(3 * 24 * time.Hour)
	w.reading("claude", false, win("five_hour", "", reset), win("seven_day", "", week), win("seven_day_opus", "", w.now.Add(-time.Hour)))
	w.tick(w.now)
	s := w.status("claude")
	if w.count() != 0 || s.State != "watching" || !s.NextResetAt.AsTime().Equal(reset) {
		t.Fatalf("before its reset: %d sent, %+v", w.count(), s)
	}
	// The minute it resets: one turn, Claude Code's cheapest model, recorded.
	w.tick(reset.Add(time.Minute))
	if w.count() != 1 || w.calls[0] != (warmCall{"claude", "haiku", ""}) {
		t.Fatalf("at its reset: %+v", w.calls)
	}
	r := w.status("claude").Records
	if len(r) != 1 || r[0].Trigger != "reset" || !slices.Equal(r[0].Windows, []string{"five_hour"}) || !r[0].WindowResetAt.AsTime().Equal(reset) ||
		!r[0].Ok || r[0].InputTokens != 12 || r[0].OutputTokens != 3 || r[0].CostUsd == 0 || r[0].Model != "haiku" {
		t.Fatalf("its record: %+v", r)
	}
	// Once: the next minutes send nothing more for that reset, even if the
	// reading is not refreshed.
	w.tick(reset.Add(2 * time.Minute))
	w.tick(reset.Add(time.Hour))
	if w.count() != 1 {
		t.Fatalf("sent %d times for one reset", w.count())
	}
	// Its refresh reads the new window (and no reset time for one not
	// started): the next reset is warmed for in turn.
	next := reset.Add(5 * time.Hour)
	w.reading("claude", false, win("five_hour", "", next), win("seven_day", "", week))
	w.tick(next.Add(30 * time.Second))
	if w.count() != 2 {
		t.Fatalf("the next reset: %d sent", w.count())
	}
	// A refresh after a reset that drops the window's reset time (one not
	// started yet) still has it warmed, by the reset seen before.
	after := next.Add(5 * time.Hour)
	w.reading("claude", false, win("five_hour", "", after), win("seven_day", "", week))
	w.tick(after.Add(-time.Minute))
	w.reading("claude", false, win("five_hour", "", time.Time{}), win("seven_day", "", week))
	w.tick(after.Add(2 * time.Minute))
	if w.count() != 3 {
		t.Fatalf("a window read with no reset after it reset: %d sent", w.count())
	}
}

func TestQuotaWarmupCatchesUpOnceAfterSleep(t *testing.T) {
	w := newWarmHarness(t)
	w.set("codex", true, true)
	w.n.mu.Lock()
	w.n.infos["codex"] = provider.Info{Models: []provider.Model{
		{ID: "gpt-6", Efforts: []string{"low", "medium", "high"}, InputCostPerMillion: 5},
		{ID: "gpt-6-mini", Efforts: []string{"minimal", "low"}, InputCostPerMillion: 0.5},
	}}
	w.n.mu.Unlock()
	reset := w.now.Add(10 * time.Minute)
	w.reading("codex", false, win("five_hour", "", reset))
	w.tick(w.now)
	// The computer sleeps past the reset; it wakes two hours on: one
	// catch-up, with the cheapest model at its least effort.
	w.tick(reset.Add(2 * time.Hour))
	w.tick(reset.Add(2*time.Hour + time.Minute))
	if w.count() != 1 || w.calls[0] != (warmCall{"codex", "gpt-6-mini", "minimal"}) {
		t.Fatalf("after sleep: %+v", w.calls)
	}
	if r := w.status("codex").Records; r[0].Trigger != "catch_up" {
		t.Fatalf("its record: %+v", r[0])
	}
	// Asleep past the whole window: too old to warm for.
	reset2 := reset.Add(5 * time.Hour)
	w.reading("codex", false, win("five_hour", "", reset2))
	w.tick(reset2.Add(6 * time.Hour))
	if w.count() != 1 {
		t.Fatalf("a window over before it woke was warmed: %d", w.count())
	}
}

func TestQuotaWarmupNotWhenARealTurnStartedIt(t *testing.T) {
	w := newWarmHarness(t)
	w.set("claude", true, true)
	reset := w.now.Add(10 * time.Minute)
	w.reading("claude", false, win("five_hour", "", reset))
	w.tick(w.now)
	w.now = reset.Add(time.Minute)
	w.n.noteRealTurn("claude")
	w.tick(reset.Add(2 * time.Minute))
	if w.count() != 0 {
		t.Fatalf("warmed a window a session started: %d", w.count())
	}
	// Nor while a warm-up of #214 (or a turn) runs: it is told apart by the
	// interlock both ways.
	w.n.qw.mu.Lock()
	w.n.qw.running = map[string]bool{"antigravity": true}
	w.n.qw.mu.Unlock()
	if !w.n.quotaWarming("antigravity") || w.n.quotaWarming("claude") {
		t.Fatal("the interlock with #214 does not say which agent warms")
	}
}

func TestQuotaWarmupStopsAfterFailures(t *testing.T) {
	w := newWarmHarness(t)
	w.set("claude", true, true)
	w.fail = errors.New("Not logged in")
	reset := w.now.Add(time.Minute)
	w.reading("claude", false, win("five_hour", "", reset))
	at := reset.Add(time.Minute)
	w.tick(at)
	w.tick(at.Add(5 * time.Minute)) // inside its wait: nothing
	if w.count() != 1 {
		t.Fatalf("retried at once: %d", w.count())
	}
	w.tick(at.Add(quotaWarmRetry + time.Minute))
	w.tick(at.Add(2*quotaWarmRetry + 2*time.Minute))
	w.tick(at.Add(3*quotaWarmRetry + 3*time.Minute))
	if w.count() != quotaWarmMaxFailures {
		t.Fatalf("sent %d times, want %d then stop", w.count(), quotaWarmMaxFailures)
	}
	s := w.status("claude")
	if s.State != "stopped" || !strings.Contains(s.Detail, "Not logged in") || len(s.Records) != 3 || s.Records[0].Ok {
		t.Fatalf("stopped: %+v", s)
	}
	for _, r := range s.Records {
		if r.Trigger != "reset" { // retries of the reset, not catch-ups
			t.Fatalf("a retry recorded as %q", r.Trigger)
		}
	}
	// Turned off and on again: it starts afresh, from the next reset.
	w.fail = nil
	w.set("claude", false, true)
	w.set("claude", true, true)
	if s := w.status("claude"); s.State == "stopped" {
		t.Fatalf("still stopped: %+v", s)
	}
	w.tick(at.Add(4 * quotaWarmRetry))
	if w.count() != 3 {
		t.Fatal("warmed for a reset from before it was turned on again")
	}
	next := at.Add(5 * time.Hour)
	w.reading("claude", false, win("five_hour", "", next))
	w.tick(next.Add(time.Minute))
	if w.count() != 4 {
		t.Fatalf("the next reset: %d", w.count())
	}
}

func TestQuotaWarmupDailyTimes(t *testing.T) {
	w := newWarmHarness(t)
	w.set("claude", true, false, "09:00")
	// Its window ran out an hour ago: at 09:00, a daily warm-up.
	w.reading("claude", false, win("five_hour", "", w.now.Add(-time.Hour)))
	w.tick(time.Date(2026, 12, 1, 8, 59, 0, 0, time.UTC))
	w.tick(time.Date(2026, 12, 1, 9, 0, 30, 0, time.UTC))
	w.tick(time.Date(2026, 12, 1, 9, 5, 0, 0, time.UTC))
	if w.count() != 1 || w.status("claude").Records[0].Trigger != "daily" {
		t.Fatalf("at its time: %d, %+v", w.count(), w.status("claude").Records)
	}
	// Not with resets off: the reset an hour ago was not warmed for.
	if w.calls[0].model != "haiku" {
		t.Fatalf("model %q", w.calls[0].model)
	}
	// The next day, its window running at 09:00: nothing.
	w.reading("claude", false, win("five_hour", "", time.Date(2026, 12, 2, 11, 0, 0, 0, time.UTC)))
	w.tick(time.Date(2026, 12, 2, 9, 1, 0, 0, time.UTC))
	if w.count() != 1 {
		t.Fatalf("warmed a running window: %d", w.count())
	}
	// The day after, asleep at 09:00 and waking at 09:30: the time is past.
	w.reading("claude", false, win("five_hour", "", time.Date(2026, 12, 3, 1, 0, 0, 0, time.UTC)))
	w.tick(time.Date(2026, 12, 3, 9, 30, 0, 0, time.UTC))
	if w.count() != 1 {
		t.Fatalf("a missed daily time was caught up: %d", w.count())
	}
}

func TestQuotaWarmupAntigravityGroups(t *testing.T) {
	w := newWarmHarness(t)
	w.set("antigravity", true, true)
	w.n.mu.Lock()
	w.n.infos["antigravity"] = provider.Info{Models: []provider.Model{
		{ID: "gemini-3.5-pro", InputCostPerMillion: 2},
		{ID: "gemini-3.5-flash", InputCostPerMillion: 0.3, Efforts: []string{"low", "high"}},
		{ID: "claude-sonnet-5-5", InputCostPerMillion: 3},
		{ID: "claude-haiku-5-5", InputCostPerMillion: 1},
		{ID: "gpt-6-mini"},
	}}
	w.n.mu.Unlock()
	reset := w.now.Add(time.Minute)
	w.reading("antigravity", false,
		win("seven_day", "Gemini Models", reset), win("five_hour", "Gemini Models", reset),
		win("seven_day", "Claude and GPT models", reset))
	w.tick(reset.Add(time.Minute))
	got := slices.Clone(w.calls)
	slices.SortFunc(got, func(a, b warmCall) int { return strings.Compare(a.model, b.model) })
	want := []warmCall{{"antigravity", "claude-haiku-5-5", ""}, {"antigravity", "gemini-3.5-flash", "low"}}
	if !slices.Equal(got, want) {
		t.Fatalf("one per group of models, each its cheapest: %+v", got)
	}
	recs := w.status("antigravity").Records
	var windows []string
	for _, r := range recs {
		windows = append(windows, r.Windows...)
	}
	slices.Sort(windows)
	if !slices.Equal(windows, []string{"Claude and GPT models · seven_day", "Gemini Models · five_hour", "Gemini Models · seven_day"}) {
		t.Fatalf("windows: %v", windows)
	}
}

func TestCheapestModel(t *testing.T) {
	ms := []*machinev1.AgentModel{{Id: "gpt-6"}, {Id: "gpt-6-mini"}, {Id: "o9", InputCostPerMillion: 4}}
	if m := cheapestModel(ms, ""); m.Id != "o9" {
		t.Fatalf("priced first: %s", m.Id)
	}
	if m := cheapestModel(ms[:2], ""); m.Id != "gpt-6-mini" {
		t.Fatalf("by name without prices: %s", m.Id)
	}
	if m := cheapestModel(ms, "Gemini Models"); m != nil {
		t.Fatalf("none of the group: %v", m)
	}
}

// The turn itself, through a provider: its prompt, model and effort, nothing
// kept (Ephemeral), no tool allowed, its usage read.
func TestQuotaWarmTurn(t *testing.T) {
	rec := &recorder{}
	h := newHarnessWith(t, DefaultLimits(), map[string]provider.Provider{"claude": rec})
	res := h.n.quotaWarmTurn(context.Background(), "claude", "haiku", "")
	if res.Err != nil {
		t.Fatal(res.Err)
	}
	if rec.count() != 1 {
		t.Fatalf("%d starts", rec.count())
	}
	spec := rec.spec(0)
	if spec.Prompt != quotaWarmPrompt || spec.Model != "haiku" || !spec.Ephemeral || len(spec.MCPServers) != 0 {
		t.Fatalf("its start: %+v", spec)
	}
	if d := spec.Gate(context.Background(), provider.ToolAction{Name: "Bash", Command: "ls"}); d.Allow {
		t.Fatal("a warm-up allowed a tool")
	}
}

// 工单 #278: a reading whose refresh failed (here: one kept from before
// aided started) holds back no daily time. It goes by the last reading's
// groups of models, and a group whose window its own warm-up started is
// held back while that window may run; resets still wait for a fresh one.
func TestQuotaWarmupDailyWithoutAFreshReading(t *testing.T) {
	w := newWarmHarness(t)
	w.set("claude", true, true, "09:00", "11:00")
	w.reading("claude", true, win("five_hour", "", w.now.Add(-3*time.Hour)))
	w.tick(time.Date(2026, 12, 1, 8, 50, 0, 0, time.UTC))
	s := w.status("claude")
	if s.State != "waiting_reading" || s.Reason != "not_reread" || w.count() != 0 {
		t.Fatalf("a stale reading's old reset was acted on, or not said: %+v, %d sent", s, w.count())
	}
	w.tick(time.Date(2026, 12, 1, 9, 0, 30, 0, time.UTC))
	if w.count() != 1 || w.status("claude").Records[0].Trigger != "daily" {
		t.Fatalf("a stale reading held back the daily time: %d, %+v", w.count(), w.status("claude").Records)
	}
	// 11:00: the window its 09:00 warm-up started runs till 14:00.
	w.tick(time.Date(2026, 12, 1, 11, 1, 0, 0, time.UTC))
	if w.count() != 1 {
		t.Fatalf("warmed a window its own warm-up started: %d", w.count())
	}
	// The next day, still stale: 09:00 goes again (that window is over).
	w.tick(time.Date(2026, 12, 2, 9, 1, 0, 0, time.UTC))
	if w.count() != 2 {
		t.Fatalf("the next day's time: %d", w.count())
	}
	// The status still says it waits for a reading, and why.
	if s := w.status("claude"); s.State != "waiting_reading" || s.Reason != "not_reread" {
		t.Fatalf("after a daily warm-up: %+v", s)
	}
	// One whose last refresh failed says what failed, as it was.
	w.n.mu.Lock()
	w.n.usage.Detail = "claude -p /usage: timed out"
	w.n.mu.Unlock()
	w.tick(time.Date(2026, 12, 2, 9, 30, 0, 0, time.UTC))
	if s := w.status("claude"); s.Reason != "refresh_failed" || s.Detail != "claude -p /usage: timed out" {
		t.Fatalf("its failure not passed on: %+v", s)
	}
}

// With no reading at all, a daily time sends one warm-up, the agent's
// cheapest model; by the groups of models of a stale reading, one each.
func TestQuotaWarmupDailyByTheLastGroups(t *testing.T) {
	w := newWarmHarness(t)
	w.n.mu.Lock()
	w.n.infos["antigravity"] = provider.Info{Models: []provider.Model{
		{ID: "gemini-3.5-flash", InputCostPerMillion: 0.3},
		{ID: "claude-haiku-5-5", InputCostPerMillion: 1},
	}}
	w.n.mu.Unlock()
	w.set("antigravity", true, false, "09:00")
	w.tick(time.Date(2026, 12, 1, 9, 0, 30, 0, time.UTC))
	if w.count() != 1 {
		t.Fatalf("no reading: %+v", w.calls)
	}
	if s := w.status("antigravity"); s.State != "waiting_reading" || s.Reason != "no_reading" {
		t.Fatalf("no reading, not said: %+v", s)
	}
	w.reading("antigravity", true, win("five_hour", "Gemini Models", time.Date(2026, 12, 1, 9, 0, 0, 0, time.UTC)),
		win("five_hour", "Claude and GPT models", time.Date(2026, 12, 1, 9, 0, 0, 0, time.UTC)))
	w.tick(time.Date(2026, 12, 2, 9, 0, 30, 0, time.UTC))
	got := []string{w.calls[1].model, w.calls[2].model}
	slices.Sort(got)
	if w.count() != 3 || !slices.Equal(got, []string{"claude-haiku-5-5", "gemini-3.5-flash"}) {
		t.Fatalf("one per group of the last reading: %+v", w.calls)
	}
}

// rereadAgent is a coding agent whose check says what info says, counting
// the checks that asked its plan usage.
type rereadAgent struct {
	name  string
	mu    sync.Mutex
	info  provider.Info
	asked int
}

func (a *rereadAgent) Name() string { return a.name }
func (a *rereadAgent) Discover(ctx context.Context) provider.Info {
	a.mu.Lock()
	defer a.mu.Unlock()
	if !provider.AsksUsage(ctx) || !provider.IsOnPurpose(ctx) {
		return provider.Info{Name: a.name, Available: true, LoggedIn: true}
	}
	a.asked++
	return a.info
}
func (a *rereadAgent) Start(context.Context, provider.StartSpec) (provider.Session, error) {
	return nil, errors.New("no sessions here")
}
func (a *rereadAgent) set(i provider.Info) {
	a.mu.Lock()
	a.info = i
	a.mu.Unlock()
}
func (a *rereadAgent) count() int {
	a.mu.Lock()
	defer a.mu.Unlock()
	return a.asked
}

// 工单 #278: Antigravity's reading comes only from its checks; while the
// warm-up waits for one, it asks one again itself, no more often than its
// wait (longer after each that brought none), and says why none came.
func TestQuotaWarmupRereadsAReadingItWaitsFor(t *testing.T) {
	agy := &rereadAgent{name: "antigravity"}
	w := &warmHarness{harness: newHarnessWith(t, DefaultLimits(), map[string]provider.Provider{"antigravity": agy}),
		now: time.Date(2026, 12, 1, 9, 0, 0, 0, time.UTC)}
	w.n.qw.now = func() time.Time { return w.now }
	w.n.qw.loc = func() *time.Location { return time.UTC }
	w.n.qw.sync = true
	w.n.qw.run = func(context.Context, string, string, string) quotaWarmResult { return quotaWarmResult{} }
	w.n.mu.Lock()
	w.n.usageSrc = &fakeUsage{} // this machine reads plan usage
	w.n.mu.Unlock()
	w.set("antigravity", true, true)
	t0 := w.now
	w.reading("antigravity", true, win("five_hour", "Gemini Models", t0.Add(-time.Hour)))

	// Its check fails to answer /usage: the failure shows, as it was said.
	agy.set(provider.Info{Name: "antigravity", Available: true, LoggedIn: true,
		PlanUsage: &provider.PlanUsage{At: t0, Unavailable: provider.UsageFailed, Detail: "antigravity /usage: not started"}})
	w.tick(t0)
	w.tick(t0)
	s := w.status("antigravity")
	if agy.count() != 1 || s.Reason != "refresh_failed" || s.Detail != "antigravity /usage: not started" || !s.RereadAt.AsTime().Equal(t0.Add(30*time.Minute)) {
		t.Fatalf("after a failed reread (%d asked): %+v", agy.count(), s)
	}
	// Within its wait (doubled after a miss): not asked again.
	w.tick(t0.Add(20 * time.Minute))
	if agy.count() != 1 {
		t.Fatalf("asked again within its wait: %d", agy.count())
	}
	// Not signed in: no reading, and that is said.
	agy.set(provider.Info{Name: "antigravity", Available: true})
	w.tick(t0.Add(31 * time.Minute))
	w.tick(t0.Add(31 * time.Minute))
	if s := w.status("antigravity"); agy.count() != 2 || s.Reason != "signed_out" {
		t.Fatalf("signed out (%d asked): %+v", agy.count(), s)
	}
	// Signed in again: the next reread brings a reading and it watches.
	next := t0.Add(3 * time.Hour)
	agy.set(provider.Info{Name: "antigravity", Available: true, LoggedIn: true,
		PlanUsage: &provider.PlanUsage{At: t0, Windows: []provider.UsageWindow{{Key: "five_hour", Label: "Gemini Models", Utilization: 1, ResetsAt: next}}}})
	w.tick(t0.Add(32 * time.Minute))
	if agy.count() != 2 {
		t.Fatal("asked again before its wait (an hour after two misses) was over")
	}
	w.tick(t0.Add(31*time.Minute + time.Hour))
	w.tick(t0.Add(31*time.Minute + time.Hour))
	if s := w.status("antigravity"); agy.count() != 3 || s.State != "watching" || !s.NextResetAt.AsTime().Equal(next) {
		t.Fatalf("after a reread that read it (%d asked): %+v", agy.count(), s)
	}
}
