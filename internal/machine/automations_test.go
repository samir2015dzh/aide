package machine

import (
	"context"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"
	_ "time/tzdata" // the zones below, wherever the tests run

	"connectrpc.com/connect"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/provider"
)

func zone(t *testing.T, name string) *time.Location {
	t.Helper()
	loc, err := time.LoadLocation(name)
	if err != nil {
		t.Fatal(err)
	}
	return loc
}

func sched(kind machinev1.AutomationSchedule_Kind, hour, minute, weekday uint32) *machinev1.AutomationSchedule {
	return &machinev1.AutomationSchedule{Kind: kind, Hour: hour, Minute: minute, Weekday: weekday}
}

// TestNextAutomationRun: each kind's next run on the machine's wall clock,
// across the end of a week, and across clocks going forward and back.
func TestNextAutomationRun(t *testing.T) {
	sh, ny := zone(t, "Asia/Shanghai"), zone(t, "America/New_York")
	at := func(loc *time.Location, y int, mo time.Month, d, h, mi int) time.Time {
		return time.Date(y, mo, d, h, mi, 0, 0, loc)
	}
	const (
		hourly   = machinev1.AutomationSchedule_KIND_HOURLY
		daily    = machinev1.AutomationSchedule_KIND_DAILY
		weekdays = machinev1.AutomationSchedule_KIND_WEEKDAYS
		weekly   = machinev1.AutomationSchedule_KIND_WEEKLY
	)
	// 2026-11-27 is a Friday.
	for _, c := range []struct {
		name string
		s    *machinev1.AutomationSchedule
		from time.Time
		want time.Time
	}{
		{"hourly later this hour", sched(hourly, 0, 30, 0), at(sh, 2026, 11, 27, 9, 10), at(sh, 2026, 11, 27, 9, 30)},
		{"hourly at its minute is the next hour", sched(hourly, 0, 30, 0), at(sh, 2026, 11, 27, 9, 30), at(sh, 2026, 11, 27, 10, 30)},
		{"hourly past midnight", sched(hourly, 0, 5, 0), at(sh, 2026, 11, 27, 23, 50), at(sh, 2026, 11, 28, 0, 5)},
		{"daily later today", sched(daily, 9, 0, 0), at(sh, 2026, 11, 27, 8, 59), at(sh, 2026, 11, 27, 9, 0)},
		{"daily tomorrow", sched(daily, 9, 0, 0), at(sh, 2026, 11, 27, 9, 0), at(sh, 2026, 11, 28, 9, 0)},
		{"daily across the year", sched(daily, 0, 0, 0), at(sh, 2026, 12, 31, 12, 0), at(sh, 2027, 1, 1, 0, 0)},
		{"weekdays Friday to Monday", sched(weekdays, 9, 0, 0), at(sh, 2026, 11, 27, 10, 0), at(sh, 2026, 11, 30, 9, 0)},
		{"weekdays Saturday to Monday", sched(weekdays, 9, 0, 0), at(sh, 2026, 11, 28, 8, 0), at(sh, 2026, 11, 30, 9, 0)},
		{"weekdays later today", sched(weekdays, 18, 15, 0), at(sh, 2026, 11, 27, 10, 0), at(sh, 2026, 11, 27, 18, 15)},
		{"weekly wraps to Sunday", sched(weekly, 8, 0, 0), at(sh, 2026, 11, 27, 10, 0), at(sh, 2026, 11, 29, 8, 0)},
		{"weekly a week on", sched(weekly, 8, 0, 5), at(sh, 2026, 11, 27, 8, 0), at(sh, 2026, 12, 4, 8, 0)},
		{"weekly later today", sched(weekly, 20, 0, 5), at(sh, 2026, 11, 27, 8, 0), at(sh, 2026, 11, 27, 20, 0)},
		// New York goes forward on 2026-03-08 (02:00 → 03:00) and back on 2026-11-01 (02:00 → 01:00).
		{"daily on the day clocks go forward", sched(daily, 9, 0, 0), at(ny, 2026, 3, 7, 10, 0), at(ny, 2026, 3, 8, 9, 0)},
		{"daily in the skipped hour runs once", sched(daily, 2, 30, 0), at(ny, 2026, 3, 8, 0, 0), time.Date(2026, 3, 8, 7, 30, 0, 0, time.UTC)},
		{"daily on the day clocks go back", sched(daily, 9, 0, 0), at(ny, 2026, 10, 31, 10, 0), at(ny, 2026, 11, 1, 9, 0)},
		{"hourly across the skipped hour", sched(hourly, 0, 30, 0), at(ny, 2026, 3, 8, 1, 45), at(ny, 2026, 3, 8, 3, 30)},
		{"hourly in the repeated hour runs again", sched(hourly, 0, 30, 0), time.Date(2026, 11, 1, 5, 40, 0, 0, time.UTC), time.Date(2026, 11, 1, 6, 30, 0, 0, time.UTC)},
	} {
		got := nextAutomationRun(c.s, c.from, c.from.Location())
		if !got.Equal(c.want) {
			t.Errorf("%s: from %s got %s, want %s", c.name, c.from, got.In(c.from.Location()), c.want.In(c.from.Location()))
		}
	}
	// The weekly kind on each weekday lands on that day.
	for wd := uint32(0); wd < 7; wd++ {
		got := nextAutomationRun(sched(weekly, 9, 0, wd), at(sh, 2026, 11, 27, 12, 0), sh)
		if got.Weekday() != time.Weekday(wd) || !got.After(at(sh, 2026, 11, 27, 12, 0)) || got.Sub(at(sh, 2026, 11, 27, 12, 0)) > 7*24*time.Hour {
			t.Errorf("weekly on %d: %s", wd, got)
		}
	}
}

// autoHarness is a harness whose automations run on a clock the test sets.
func autoHarness(t *testing.T) (*harness, *time.Time) {
	h := newHarness(t, DefaultLimits())
	now := time.Date(2026, 11, 30, 8, 0, 0, 0, zone(t, "Asia/Shanghai")) // a Monday
	h.n.autos.now = func() time.Time { return now }
	h.n.autos.loc = now.Location()
	h.p = &Principal{Kind: PrincipalOwner} // its sessions are the owner's
	return h, &now
}

func newAutomation(name, prompt string, s *machinev1.AutomationSchedule) *machinev1.Automation {
	return &machinev1.Automation{Name: name, ProjectId: "demo", Agent: "fake", Prompt: prompt, Schedule: s}
}

func (h *harness) automation(id string) *machinev1.Automation {
	h.t.Helper()
	res, err := h.n.Automations()
	if err != nil {
		h.t.Fatal(err)
	}
	for _, a := range res.Automations {
		if a.AutomationId == id {
			return a
		}
	}
	h.t.Fatalf("no automation %s", id)
	return nil
}

func (h *harness) enable(a *machinev1.Automation) *machinev1.Automation {
	h.t.Helper()
	a.Enabled = true
	a, err := h.n.SaveAutomation(a)
	if err != nil {
		h.t.Fatal(err)
	}
	return a
}

func (h *harness) auditText() string {
	var all string
	files, _ := filepath.Glob(filepath.Join(h.n.audit.dir, "*.jsonl"))
	for _, f := range files {
		b, _ := os.ReadFile(f)
		all += string(b)
	}
	return all
}

// TestAutomationIsCreatedOff: a new automation is off whatever it says,
// has no next run until turned on, and then runs at the next time its
// schedule names.
func TestAutomationIsCreatedOff(t *testing.T) {
	h, _ := autoHarness(t)
	in := newAutomation("早报", "say morning", sched(machinev1.AutomationSchedule_KIND_WEEKDAYS, 9, 0, 0))
	in.Enabled = true
	a, err := h.n.SaveAutomation(in)
	if err != nil {
		t.Fatal(err)
	}
	if a.AutomationId == "" || a.Enabled || a.NextRunAt != nil || a.CreatedAt == nil {
		t.Fatalf("created: %v", a)
	}
	a = h.enable(a)
	if want := time.Date(2026, 11, 30, 9, 0, 0, 0, h.n.autos.loc); !a.NextRunAt.AsTime().Equal(want) {
		t.Fatalf("next run %s, want %s", a.NextRunAt.AsTime(), want)
	}
	a.Enabled = false
	if a, err = h.n.SaveAutomation(a); err != nil || a.NextRunAt != nil {
		t.Fatalf("turned off: %v %v", a, err)
	}
	if !strings.Contains(h.auditText(), `"automation.create"`) {
		t.Fatal("creating it is not in the audit log")
	}
}

// TestAutomationValidation: what an automation must have, said so.
func TestAutomationValidation(t *testing.T) {
	h, _ := autoHarness(t)
	ok := sched(machinev1.AutomationSchedule_KIND_DAILY, 9, 0, 0)
	if err := h.n.st.PutProject(Project{ID: "codexonly", Path: testRepo(t), Agents: []string{"codex"}}); err != nil {
		t.Fatal(err)
	}
	for _, c := range []struct {
		name string
		a    *machinev1.Automation
		want string
	}{
		{"no name", newAutomation(" ", "say hi", ok), "name"},
		{"empty prompt", newAutomation("x", "  \n", ok), "prompt is empty"},
		{"no schedule", newAutomation("x", "say hi", nil), "give a schedule"},
		{"minute 60", newAutomation("x", "say hi", sched(machinev1.AutomationSchedule_KIND_HOURLY, 0, 60, 0)), "minute"},
		{"hour 24", newAutomation("x", "say hi", sched(machinev1.AutomationSchedule_KIND_DAILY, 24, 0, 0)), "hour"},
		{"weekday 7", newAutomation("x", "say hi", sched(machinev1.AutomationSchedule_KIND_WEEKLY, 9, 0, 7)), "weekday"},
		{"weekday on daily", newAutomation("x", "say hi", sched(machinev1.AutomationSchedule_KIND_DAILY, 9, 0, 3)), "only a weekly"},
		{"unknown agent", &machinev1.Automation{Name: "x", ProjectId: "demo", Agent: "nobody", Prompt: "say hi", Schedule: ok}, "unknown agent"},
		{"no project", &machinev1.Automation{Name: "x", ProjectId: "gone", Agent: "fake", Prompt: "say hi", Schedule: ok}, "does not exist"},
		{"project not for the agent", &machinev1.Automation{Name: "x", ProjectId: "codexonly", Agent: "fake", Prompt: "say hi", Schedule: ok}, "not set up for agent"},
		{"no such automation", &machinev1.Automation{AutomationId: "au_x", Name: "x", ProjectId: "demo", Agent: "fake", Prompt: "say hi", Schedule: ok}, "no automation"},
	} {
		_, err := h.n.SaveAutomation(c.a)
		if err == nil || !strings.Contains(err.Error(), c.want) {
			t.Errorf("%s: %v, want %q", c.name, err, c.want)
		}
	}
	if res, _ := h.n.Automations(); len(res.Automations) != 0 {
		t.Fatalf("kept: %v", res.Automations)
	}
}

// TestAutomationSchedulerStartsItsSession: at its time the scheduler
// starts the session as the owner, titled for it, in its project with its
// agent, records the run and plans the next; one turned off does not run.
func TestAutomationSchedulerStartsItsSession(t *testing.T) {
	h, now := autoHarness(t)
	ctx := context.Background()
	on := h.enable(h.mustSave(newAutomation("早报", "say morning", sched(machinev1.AutomationSchedule_KIND_DAILY, 9, 0, 0))))
	off := h.mustSave(newAutomation("off", "say off", sched(machinev1.AutomationSchedule_KIND_DAILY, 9, 0, 0)))

	h.n.automationTick(ctx, now.Add(30*time.Minute)) // 08:30: nothing is due
	if h.rec.count() != 0 {
		t.Fatal("started before its time")
	}
	*now = time.Date(2026, 11, 30, 9, 0, 1, 0, now.Location())
	h.n.automationTick(ctx, *now)
	a := h.automation(on.AutomationId)
	r := a.LastRun
	if r == nil || r.Outcome != machinev1.AutomationRun_OUTCOME_STARTED || r.SessionId == "" || r.Manual || a.LastSessionId != r.SessionId {
		t.Fatalf("run: %v", a)
	}
	if want := time.Date(2026, 12, 1, 9, 0, 0, 0, now.Location()); !a.NextRunAt.AsTime().Equal(want) {
		t.Fatalf("next run %s, want %s", a.NextRunAt.AsTime(), want)
	}
	s := h.wait(r.SessionId, sessionv1.SessionStatus_SESSION_STATUS_IDLE)
	if s.Title != "定时：早报" || s.CreatedBy != "owner" || s.ProjectId != "demo" || s.Agent != "fake" {
		t.Fatalf("session: %v", s)
	}
	if h.rec.count() != 1 {
		t.Fatalf("%d sessions started", h.rec.count())
	}
	if got := h.automation(off.AutomationId); got.LastRun != nil {
		t.Fatalf("one turned off ran: %v", got)
	}
	// The same minute again starts nothing more.
	h.n.automationTick(ctx, *now)
	if h.rec.count() != 1 {
		t.Fatal("ran twice")
	}
	if audit := h.auditText(); !strings.Contains(audit, `"automation.run"`) || !strings.Contains(audit, r.SessionId) {
		t.Fatalf("the run is not in the audit log:\n%s", audit)
	}
}

func (h *harness) mustSave(a *machinev1.Automation) *machinev1.Automation {
	h.t.Helper()
	a, err := h.n.SaveAutomation(a)
	if err != nil {
		h.t.Fatal(err)
	}
	return a
}

// TestAutomationMissedIsNotCaughtUp: due while the scheduler did not run,
// a run is recorded missed once, not started, and the next one is planned
// from now.
func TestAutomationMissedIsNotCaughtUp(t *testing.T) {
	h, now := autoHarness(t)
	ctx := context.Background()
	a := h.enable(h.mustSave(newAutomation("hourly", "say hi", sched(machinev1.AutomationSchedule_KIND_HOURLY, 0, 15, 0))))
	*now = time.Date(2026, 11, 30, 11, 40, 0, 0, now.Location()) // 08:15, 09:15, 10:15 and 11:15 went by
	h.n.automationTick(ctx, *now)
	got := h.automation(a.AutomationId)
	if got.LastRun.GetOutcome() != machinev1.AutomationRun_OUTCOME_MISSED || !got.LastRun.At.AsTime().Equal(time.Date(2026, 11, 30, 8, 15, 0, 0, now.Location())) || got.LastRun.SessionId != "" {
		t.Fatalf("run: %v", got.LastRun)
	}
	if want := time.Date(2026, 11, 30, 12, 15, 0, 0, now.Location()); !got.NextRunAt.AsTime().Equal(want) {
		t.Fatalf("next run %s, want %s", got.NextRunAt.AsTime(), want)
	}
	if h.rec.count() != 0 {
		t.Fatal("a missed run was caught up")
	}
	// A minute late is still on time.
	*now = time.Date(2026, 11, 30, 12, 16, 0, 0, now.Location())
	h.n.automationTick(ctx, *now)
	got = h.automation(a.AutomationId)
	if got.LastRun.GetOutcome() != machinev1.AutomationRun_OUTCOME_STARTED {
		t.Fatalf("run: %v", got.LastRun)
	}
	h.wait(got.LastSessionId, sessionv1.SessionStatus_SESSION_STATUS_IDLE)
}

// TestAutomationOneRunAtATime: due while its last session is still at
// work, a run is skipped, saying so; run now is refused then.
func TestAutomationOneRunAtATime(t *testing.T) {
	h, now := autoHarness(t)
	ctx := context.Background()
	a := h.enable(h.mustSave(newAutomation("slow", "sleep 20s", sched(machinev1.AutomationSchedule_KIND_HOURLY, 0, 0, 0))))
	*now = time.Date(2026, 11, 30, 9, 0, 0, 0, now.Location())
	h.n.automationTick(ctx, *now)
	first := h.automation(a.AutomationId).LastRun.GetSessionId()
	if first == "" {
		t.Fatal("did not start")
	}
	h.wait(first, sessionv1.SessionStatus_SESSION_STATUS_RUNNING)
	*now = time.Date(2026, 11, 30, 10, 0, 0, 0, now.Location())
	h.n.automationTick(ctx, *now)
	got := h.automation(a.AutomationId)
	if got.LastRun.GetOutcome() != machinev1.AutomationRun_OUTCOME_SKIPPED || got.LastRun.SessionId != first || !strings.Contains(got.LastRun.Error, "still at work") || got.LastSessionId != first {
		t.Fatalf("run: %v", got)
	}
	if h.rec.count() != 1 {
		t.Fatalf("%d sessions started", h.rec.count())
	}
	if _, err := h.n.RunAutomation(ctx, a.AutomationId); connect.CodeOf(err) != connect.CodeFailedPrecondition {
		t.Fatalf("run now while at work: %v", err)
	}
	if _, err := h.s.Interrupt(context.Background(), &Principal{Kind: PrincipalOwner}, first); err != nil {
		t.Fatal(err)
	}
	h.wait(first, sessionv1.SessionStatus_SESSION_STATUS_IDLE)
	*now = time.Date(2026, 11, 30, 11, 0, 0, 0, now.Location())
	h.n.automationTick(ctx, *now)
	got = h.automation(a.AutomationId)
	if got.LastRun.GetOutcome() != machinev1.AutomationRun_OUTCOME_STARTED || got.LastSessionId == first {
		t.Fatalf("after it stopped: %v", got)
	}
	h.s.Interrupt(ctx, h.p, got.LastSessionId)
	h.wait(got.LastSessionId, sessionv1.SessionStatus_SESSION_STATUS_IDLE)
}

// TestAutomationRunNow: run now works on one turned off, starting its
// session and recording a manual run; a start that fails records why and
// is said so.
func TestAutomationRunNow(t *testing.T) {
	h, _ := autoHarness(t)
	ctx := context.Background()
	a := h.mustSave(newAutomation("试跑", "say hello", sched(machinev1.AutomationSchedule_KIND_WEEKLY, 9, 0, 1)))
	res, err := h.n.RunAutomation(ctx, a.AutomationId)
	if err != nil {
		t.Fatal(err)
	}
	if res.Session.GetSessionId() == "" || res.Automation.LastRun.GetOutcome() != machinev1.AutomationRun_OUTCOME_STARTED || !res.Automation.LastRun.Manual || res.Automation.Enabled {
		t.Fatalf("run now: %v", res)
	}
	h.wait(res.Session.SessionId, sessionv1.SessionStatus_SESSION_STATUS_IDLE)

	if err := h.n.st.DeleteProject("demo"); err != nil {
		t.Fatal(err)
	}
	_, err = h.n.RunAutomation(ctx, a.AutomationId)
	if connect.CodeOf(err) != connect.CodeFailedPrecondition || !strings.Contains(err.Error(), "demo") {
		t.Fatalf("run now without its project: %v", err)
	}
	got := h.automation(a.AutomationId)
	if got.LastRun.GetOutcome() != machinev1.AutomationRun_OUTCOME_FAILED || got.LastRun.Error == "" || got.LastSessionId != res.Session.SessionId {
		t.Fatalf("failed run: %v", got)
	}
	if _, err := h.n.RunAutomation(ctx, "au_nope"); connect.CodeOf(err) != connect.CodeNotFound {
		t.Fatalf("unknown: %v", err)
	}
	if err := h.n.DeleteAutomation(a.AutomationId); err != nil {
		t.Fatal(err)
	}
	if res, _ := h.n.Automations(); len(res.Automations) != 0 {
		t.Fatal("not deleted")
	}
}

// TestAutomationsAreKept: they, their last runs and their plans are kept
// across a restart; a run planned before it and due long since is missed.
func TestAutomationsAreKept(t *testing.T) {
	dir := t.TempDir()
	repo := testRepo(t)
	loc := zone(t, "Asia/Shanghai")
	now := time.Date(2026, 11, 30, 8, 0, 0, 0, loc)
	open := func() *Machine {
		n, err := Open(Config{DataDir: dir, Providers: map[string]provider.Provider{"fake": &recorder{}}})
		if err != nil {
			t.Fatal(err)
		}
		n.autos.now, n.autos.loc = func() time.Time { return now }, loc
		return n
	}
	n := open()
	if err := n.st.PutProject(Project{ID: "demo", Path: repo, DefaultBaseRef: "HEAD"}); err != nil {
		t.Fatal(err)
	}
	a, err := n.SaveAutomation(newAutomation("kept", "say hi", sched(machinev1.AutomationSchedule_KIND_DAILY, 9, 0, 0)))
	if err != nil {
		t.Fatal(err)
	}
	a.Enabled = true
	if a, err = n.SaveAutomation(a); err != nil {
		t.Fatal(err)
	}
	n.Close()

	now = time.Date(2026, 11, 30, 12, 0, 0, 0, loc) // aided was down at 09:00
	n = open()
	defer n.Close()
	res, err := n.Automations()
	if err != nil || len(res.Automations) != 1 {
		t.Fatalf("after restart: %v %v", res, err)
	}
	got := res.Automations[0]
	if got.Name != "kept" || !got.Enabled || !got.NextRunAt.AsTime().Equal(a.NextRunAt.AsTime()) || res.TimeZone != "Asia/Shanghai" || res.UtcOffsetSeconds != 8*3600 {
		t.Fatalf("kept: %v (%s)", got, res.TimeZone)
	}
	n.automationTick(context.Background(), now)
	res, _ = n.Automations()
	if got := res.Automations[0]; got.LastRun.GetOutcome() != machinev1.AutomationRun_OUTCOME_MISSED || !got.NextRunAt.AsTime().Equal(time.Date(2026, 12, 1, 9, 0, 0, 0, loc)) {
		t.Fatalf("after the tick: %v", got)
	}
}

// TestAutomationsAreTheOwners: the admin service refuses agents.
func TestAutomationsAreTheOwners(t *testing.T) {
	h, _ := autoHarness(t)
	svc := &adminService{n: h.n}
	agent := &Principal{Kind: PrincipalClient, ClientID: "c_test", Grant: &identityv1.Grant{GrantId: "g_test", MachineIds: []string{"*"}, ProjectIds: []string{"*"}, Agents: []string{"*"}}}
	ctx := context.WithValue(context.Background(), principalKey{}, agent)
	if _, err := svc.ListAutomations(ctx, &machinev1.ListAutomationsRequest{}); connect.CodeOf(err) != connect.CodePermissionDenied {
		t.Fatalf("list: %v", err)
	}
	if _, err := svc.SaveAutomation(ctx, &machinev1.SaveAutomationRequest{Automation: newAutomation("x", "say hi", sched(machinev1.AutomationSchedule_KIND_DAILY, 9, 0, 0))}); connect.CodeOf(err) != connect.CodePermissionDenied {
		t.Fatalf("save: %v", err)
	}
	if _, err := svc.RunAutomation(ctx, &machinev1.RunAutomationRequest{AutomationId: "au_x"}); connect.CodeOf(err) != connect.CodePermissionDenied {
		t.Fatalf("run: %v", err)
	}
	owner := context.WithValue(context.Background(), principalKey{}, &Principal{Kind: PrincipalOwner})
	if _, err := svc.ListAutomations(owner, &machinev1.ListAutomationsRequest{}); err != nil {
		t.Fatal(err)
	}
}
