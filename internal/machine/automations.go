package machine

import (
	"cmp"
	"context"
	"fmt"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"sync"
	"time"
	"unicode/utf8"

	"connectrpc.com/connect"
	"github.com/oklog/ulid/v2"
	"google.golang.org/protobuf/proto"
	"google.golang.org/protobuf/types/known/timestamppb"

	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

// Automations (工单 #189; docs/automations.md): a prompt the machine starts
// as a new session of the owner's on a schedule — every hour, every day,
// every weekday or once a week, at a time of the machine's own local time
// zone. They are the owner's alone: made, changed and run through the
// owner-only admin service, and their sessions are the owner's (created
// by "owner"), titled so the list shows where they came from, and in the
// audit log as automation runs. A new one is turned off until the owner
// turns it on; "run now" works either way.
//
// The scheduler wakes at each minute. A run due while aided was not
// running (or the computer slept) is not caught up: it is recorded once
// as missed, and the next run is planned from now. A run whose session
// cannot start records why and waits for the next one; a run due while
// the session of the run before is still at work is skipped, saying so.

// kAutomations is where the automations are kept in the machine's store
// (a ListAutomationsResponse, for its list).
const kAutomations = "automations"

// automationGrace is how late the scheduler may still start a due run; a
// run found due later than this was missed.
const automationGrace = 2 * time.Minute

// maxAutomations bounds what a machine keeps (and looks through each minute).
const maxAutomations = 100

// automationTitlePrefix starts the title of an automation's sessions.
const automationTitlePrefix = "定时："

// automations is the machine's scheduler state.
type automations struct {
	// mu: one change to the kept list at a time.
	mu sync.Mutex
	// busy: the automations whose session is being started now.
	busy map[string]bool
	once sync.Once
	kick chan struct{}
	// now and loc are the clock and time zone (tests set them).
	now func() time.Time
	loc *time.Location
	// local is the machine's zone as last loaded, by the name it was
	// loaded by (zmu).
	zmu       sync.Mutex
	localName string
	local     *time.Location
}

func (a *automations) kicker() chan struct{} {
	a.once.Do(func() { a.kick = make(chan struct{}, 1) })
	return a.kick
}

func (a *automations) clock() time.Time {
	if a.now != nil {
		return a.now()
	}
	return time.Now()
}

// zone is the machine's time zone now. time.Local is read once, as aided
// starts: the zone $TZ names, else the one /etc/localtime links to, is
// loaded again when that changes, so the scheduler and the zone the list
// names agree with the computer's; time.Local where neither names one.
func (a *automations) zone() *time.Location {
	if a.loc != nil {
		return a.loc
	}
	name := localZoneName()
	a.zmu.Lock()
	defer a.zmu.Unlock()
	if a.local != nil && a.localName == name {
		return a.local
	}
	loc := time.Local
	if name != "" {
		if l, err := time.LoadLocation(name); err == nil {
			loc = l
		}
	}
	a.localName, a.local = name, loc
	return loc
}

// localZoneName is the IANA name of the zone the computer is in now, as
// time.Local reads it: $TZ's ("" is UTC), else what /etc/localtime links
// to; "" when neither names one.
func localZoneName() string {
	if tz, ok := os.LookupEnv("TZ"); ok {
		tz = strings.TrimPrefix(tz, ":")
		if !filepath.IsAbs(tz) {
			return cmp.Or(tz, "UTC")
		}
		_, after, _ := strings.Cut(filepath.ToSlash(tz), "zoneinfo/")
		return after
	}
	if dest, err := os.Readlink("/etc/localtime"); err == nil {
		if _, after, ok := strings.Cut(dest, "zoneinfo/"); ok {
			return after
		}
	}
	return ""
}

func (s *adminService) ListAutomations(ctx context.Context, _ *machinev1.ListAutomationsRequest) (*machinev1.ListAutomationsResponse, error) {
	if err := ownerOnly(ctx); err != nil {
		return nil, err
	}
	return s.n.Automations()
}

func (s *adminService) SaveAutomation(ctx context.Context, req *machinev1.SaveAutomationRequest) (*machinev1.SaveAutomationResponse, error) {
	if err := ownerOnly(ctx); err != nil {
		return nil, err
	}
	a, err := s.n.SaveAutomation(req.Automation)
	if err != nil {
		return nil, err
	}
	return &machinev1.SaveAutomationResponse{Automation: a}, nil
}

func (s *adminService) DeleteAutomation(ctx context.Context, req *machinev1.DeleteAutomationRequest) (*machinev1.DeleteAutomationResponse, error) {
	if err := ownerOnly(ctx); err != nil {
		return nil, err
	}
	return &machinev1.DeleteAutomationResponse{}, s.n.DeleteAutomation(req.AutomationId)
}

func (s *adminService) RunAutomation(ctx context.Context, req *machinev1.RunAutomationRequest) (*machinev1.RunAutomationResponse, error) {
	if err := ownerOnly(ctx); err != nil {
		return nil, err
	}
	return s.n.RunAutomation(ctx, req.AutomationId)
}

// loadAutomations reads the kept list.
func (n *Machine) loadAutomations() ([]*machinev1.Automation, error) {
	var l machinev1.ListAutomationsResponse
	if _, err := n.st.GetProto(kAutomations, &l); err != nil {
		return nil, err
	}
	return l.Automations, nil
}

func (n *Machine) keepAutomations(list []*machinev1.Automation) error {
	return n.st.SetProto(kAutomations, &machinev1.ListAutomationsResponse{Automations: list})
}

// Automations lists the automations, oldest first, with the machine's time
// zone, which their schedules are in.
func (n *Machine) Automations() (*machinev1.ListAutomationsResponse, error) {
	list, err := n.loadAutomations()
	if err != nil {
		return nil, err
	}
	name, offset := zoneName(n.autos.zone(), n.autos.clock())
	return &machinev1.ListAutomationsResponse{Automations: list, TimeZone: name, UtcOffsetSeconds: int32(offset)}, nil
}

// zoneName is loc's IANA name where it has one (zone loads the machine's
// by it), else its abbreviation at t; and its offset at t.
func zoneName(loc *time.Location, t time.Time) (string, int) {
	abbr, offset := t.In(loc).Zone()
	if name := loc.String(); name != "Local" && name != "" {
		return name, offset
	}
	return abbr, offset
}

// checkAutomation says what is wrong with a, if anything.
func (n *Machine) checkAutomation(a *machinev1.Automation) error {
	a.Name = strings.TrimSpace(a.Name)
	if a.Name == "" {
		return cerr(connect.CodeInvalidArgument, "give the automation a name")
	}
	if utf8.RuneCountInString(a.Name) > 80 {
		return cerr(connect.CodeInvalidArgument, "an automation's name is at most 80 characters")
	}
	if strings.TrimSpace(a.Prompt) == "" {
		return cerr(connect.CodeInvalidArgument, "the prompt is empty")
	}
	if len(a.Prompt) > 64<<10 {
		return cerr(connect.CodeInvalidArgument, "the prompt is longer than 64 KiB")
	}
	if err := checkSchedule(a.Schedule); err != nil {
		return err
	}
	if a.TargetSessionId != "" {
		r, err := n.st.Session(a.TargetSessionId)
		if err != nil {
			return err
		}
		if r == nil {
			return cerr(connect.CodeNotFound, "target session %q does not exist on this machine", a.TargetSessionId)
		}
		if a.ProjectId == "" {
			a.ProjectId = r.ProjectID
		}
		if a.Agent == "" {
			a.Agent = r.Agent
		}
	}
	if n.provider(a.Agent) == nil {
		return cerr(connect.CodeInvalidArgument, "unknown agent %q (one of: %s)", a.Agent, strings.Join(AgentNames(), ", "))
	}
	proj, err := n.st.Project(a.ProjectId)
	if err != nil {
		return err
	}
	if proj == nil {
		return cerr(connect.CodeNotFound, "project %q does not exist on this machine", a.ProjectId)
	}
	if !proj.AllowsAgent(a.Agent) {
		return cerr(connect.CodeInvalidArgument, "project %q is not set up for agent %q (it is for: %s)", a.ProjectId, a.Agent, strings.Join(proj.Agents, ", "))
	}
	// What its sessions' start would refuse whenever it runs, refused now: a
	// model, effort or mode the agent does not offer here, and a macro or
	// session reference that does not hold. Not what may change by then (the
	// agent unavailable or paused now; what an ACP agent tells only once a
	// session of it ran here).
	if info := n.sessions.info(a.Agent); info.Available {
		req := &sessionv1.StartSessionRequest{ProjectId: a.ProjectId, Agent: a.Agent, Model: a.Model, Effort: a.Effort, Mode: a.Mode}
		if _, err := n.sessions.startSettings(req, proj, n.provider(a.Agent), info, true); err != nil {
			return err
		}
	}
	_, err = n.sessions.expandPrompt(&Principal{Kind: PrincipalOwner}, a.Prompt)
	return err
}

func checkSchedule(s *machinev1.AutomationSchedule) error {
	if s == nil || s.Kind == machinev1.AutomationSchedule_KIND_UNSPECIFIED {
		return cerr(connect.CodeInvalidArgument, "give a schedule: hourly, daily, weekdays, weekly or once")
	}
	if _, ok := machinev1.AutomationSchedule_Kind_name[int32(s.Kind)]; !ok {
		return cerr(connect.CodeInvalidArgument, "unknown schedule kind %d", s.Kind)
	}
	if s.Kind == machinev1.AutomationSchedule_KIND_ONCE {
		if s.RunAt == nil || s.RunAt.AsTime().IsZero() {
			return cerr(connect.CodeInvalidArgument, "a one-shot scheduled task needs run_at")
		}
		return nil
	}
	if s.Minute > 59 {
		return cerr(connect.CodeInvalidArgument, "the minute is 0 to 59, not %d", s.Minute)
	}
	if s.Hour > 23 {
		return cerr(connect.CodeInvalidArgument, "the hour is 0 to 23, not %d", s.Hour)
	}
	if s.Weekday > 6 {
		return cerr(connect.CodeInvalidArgument, "the weekday is 0 (Sunday) to 6 (Saturday), not %d", s.Weekday)
	}
	if s.Kind == machinev1.AutomationSchedule_KIND_HOURLY && s.Hour != 0 {
		return cerr(connect.CodeInvalidArgument, "an hourly schedule has a minute, not an hour")
	}
	if s.Kind != machinev1.AutomationSchedule_KIND_WEEKLY && s.Weekday != 0 {
		return cerr(connect.CodeInvalidArgument, "only a weekly schedule has a weekday")
	}
	return nil
}

// nextAutomationRun is the first time after t that s names, on loc's wall
// clock. Hours are walked as absolute instants, so an hour repeated when
// clocks go back runs twice and one skipped when they go forward does not
// run; a daily time is composed with time.Date on each day, so a time a
// spring-forward skips runs once that day, as late as the gap is long, and
// one a fall-back repeats runs once.
func nextAutomationRun(s *machinev1.AutomationSchedule, t time.Time, loc *time.Location) time.Time {
	if s.Kind == machinev1.AutomationSchedule_KIND_ONCE {
		if s.RunAt == nil {
			return time.Time{}
		}
		return s.RunAt.AsTime()
	}
	if s.Kind == machinev1.AutomationSchedule_KIND_HOURLY {
		c := t.Truncate(time.Minute).Add(time.Minute)
		for i := 0; i < 48*60; i++ { // an offset change moves a local minute by at most a few hours
			if c.In(loc).Minute() == int(s.Minute) {
				return c
			}
			c = c.Add(time.Minute)
		}
		return time.Time{}
	}
	l := t.In(loc)
	for d := 0; d <= 8; d++ {
		// The weekday of the calendar day, read at its noon, which every zone has.
		day := time.Date(l.Year(), l.Month(), l.Day()+d, 12, 0, 0, 0, loc).Weekday()
		switch s.Kind {
		case machinev1.AutomationSchedule_KIND_WEEKDAYS:
			if day == time.Saturday || day == time.Sunday {
				continue
			}
		case machinev1.AutomationSchedule_KIND_WEEKLY:
			if day != time.Weekday(s.Weekday) {
				continue
			}
		}
		at := time.Date(l.Year(), l.Month(), l.Day()+d, int(s.Hour), int(s.Minute), 0, 0, loc)
		if w := at.In(loc); w.Hour() != int(s.Hour) || w.Minute() != int(s.Minute) {
			// A time the clocks skip that day: read on the offset before
			// the change, as RFC 5545 does (02:30 in a skipped hour is 03:30).
			_, before := at.Add(-6 * time.Hour).Zone()
			at = time.Date(l.Year(), l.Month(), l.Day()+d, int(s.Hour), int(s.Minute), 0, 0, time.FixedZone("", before)).In(loc)
		}
		if at.After(t) {
			return at
		}
	}
	return time.Time{}
}

func findAutomation(list []*machinev1.Automation, id string) int {
	return slices.IndexFunc(list, func(a *machinev1.Automation) bool { return a.AutomationId == id })
}

// SaveAutomation adds a (no id: turned off, whatever it says) or changes
// the one it names; the machine's own fields (its runs) are kept.
func (n *Machine) SaveAutomation(in *machinev1.Automation) (*machinev1.Automation, error) {
	if in == nil {
		return nil, cerr(connect.CodeInvalidArgument, "no automation")
	}
	a := &machinev1.Automation{AutomationId: in.AutomationId, Name: in.Name, ProjectId: in.ProjectId, Agent: in.Agent,
		Model: strings.TrimSpace(in.Model), Effort: strings.TrimSpace(in.Effort), Mode: strings.TrimSpace(in.Mode), Prompt: in.Prompt,
		Schedule: proto.CloneOf(in.Schedule), Enabled: in.Enabled,
		TargetSessionId: strings.TrimSpace(in.TargetSessionId), DeferWhenOffline: in.DeferWhenOffline, SavedAgentId: strings.TrimSpace(in.SavedAgentId)}
	if err := n.checkAutomation(a); err != nil {
		return nil, err
	}
	n.autos.mu.Lock()
	defer n.autos.mu.Unlock()
	list, err := n.loadAutomations()
	if err != nil {
		return nil, err
	}
	now := n.autos.clock()
	action := "update"
	if a.AutomationId == "" {
		if len(list) >= maxAutomations {
			return nil, cerr(connect.CodeResourceExhausted, "this machine keeps at most %d automations", maxAutomations)
		}
		action = "create"
		a.AutomationId = "au_" + strings.ToLower(ulid.Make().String())
		// One-shot scheduled messages may start enabled immediately (#265);
		// recurring automations keep the existing default-off create rule.
		if a.Schedule.GetKind() != machinev1.AutomationSchedule_KIND_ONCE {
			a.Enabled = false
		}
		a.CreatedAt = timestamppb.New(now)
		list = append(list, a)
	} else {
		i := findAutomation(list, a.AutomationId)
		if i < 0 {
			return nil, cerr(connect.CodeNotFound, "no automation %q on this machine", a.AutomationId)
		}
		old := list[i]
		a.CreatedAt, a.LastRun, a.LastSessionId = old.CreatedAt, old.LastRun, old.LastSessionId
		if a.Enabled && old.Enabled && proto.Equal(a.Schedule, old.Schedule) {
			a.NextRunAt = old.NextRunAt
		}
		list[i] = a
	}
	a.UpdatedAt = timestamppb.New(now)
	if a.Enabled && a.NextRunAt == nil {
		if nr := nextAutomationRun(a.Schedule, now, n.autos.zone()); !nr.IsZero() {
			a.NextRunAt = timestamppb.New(nr)
		}
	}
	if !a.Enabled {
		a.NextRunAt = nil
	}
	if err := n.keepAutomations(list); err != nil {
		return nil, err
	}
	n.audit.Log(AuditRecord{Kind: "automation." + action, Subject: "owner", Action: a.AutomationId + " " + a.Agent + " " + a.ProjectId, Decision: "allow",
		Detail: fmt.Sprintf("name=%q enabled=%v schedule=%s prompt_sha=%s", a.Name, a.Enabled, scheduleText(a.Schedule), sha(a.Prompt))})
	n.kickAutomations()
	return proto.CloneOf(a), nil
}

// DeleteAutomation removes one; the sessions it started stay.
func (n *Machine) DeleteAutomation(id string) error {
	n.autos.mu.Lock()
	defer n.autos.mu.Unlock()
	list, err := n.loadAutomations()
	if err != nil {
		return err
	}
	i := findAutomation(list, id)
	if i < 0 {
		return cerr(connect.CodeNotFound, "no automation %q on this machine", id)
	}
	a := list[i]
	if err := n.keepAutomations(slices.Delete(list, i, i+1)); err != nil {
		return err
	}
	if err := n.st.Delete(automationRunsKey(id)); err != nil {
		n.log.Warn("dropping a deleted automation's run history", "automation", id, "err", err)
	}
	n.audit.Log(AuditRecord{Kind: "automation.delete", Subject: "owner", Action: a.AutomationId, Decision: "allow", Detail: fmt.Sprintf("name=%q", a.Name)})
	return nil
}

// scheduleText is a schedule in a few words, for the audit log.
func scheduleText(s *machinev1.AutomationSchedule) string {
	switch s.GetKind() {
	case machinev1.AutomationSchedule_KIND_HOURLY:
		return fmt.Sprintf("hourly@:%02d", s.Minute)
	case machinev1.AutomationSchedule_KIND_DAILY:
		return fmt.Sprintf("daily@%02d:%02d", s.Hour, s.Minute)
	case machinev1.AutomationSchedule_KIND_WEEKDAYS:
		return fmt.Sprintf("weekdays@%02d:%02d", s.Hour, s.Minute)
	case machinev1.AutomationSchedule_KIND_WEEKLY:
		return fmt.Sprintf("weekly@%s/%02d:%02d", time.Weekday(s.Weekday), s.Hour, s.Minute)
	}
	return "none"
}

// sessionAtWork tells whether session id still has a turn in progress (or
// is yet to start one).
func (n *Machine) sessionAtWork(id string) bool {
	if id == "" {
		return false
	}
	s, err := n.sessions.Get(&Principal{Kind: PrincipalOwner}, id)
	if err != nil {
		return false
	}
	switch s.Status {
	case sessionv1.SessionStatus_SESSION_STATUS_QUEUED, sessionv1.SessionStatus_SESSION_STATUS_PREPARING,
		sessionv1.SessionStatus_SESSION_STATUS_RUNNING, sessionv1.SessionStatus_SESSION_STATUS_WAITING_INPUT:
		return true
	}
	return false
}

// RunAutomation runs one now, turned on or not, and records the run.
func (n *Machine) RunAutomation(ctx context.Context, id string) (*machinev1.RunAutomationResponse, error) {
	n.autos.mu.Lock()
	list, err := n.loadAutomations()
	if err != nil {
		n.autos.mu.Unlock()
		return nil, err
	}
	i := findAutomation(list, id)
	if i < 0 {
		n.autos.mu.Unlock()
		return nil, cerr(connect.CodeNotFound, "no automation %q on this machine", id)
	}
	a := list[i]
	if n.autos.busy[id] || n.sessionAtWork(a.LastSessionId) {
		n.autos.mu.Unlock()
		return nil, cerr(connect.CodeFailedPrecondition, "the session of its last run (%s) is still at work: one run at a time", a.LastSessionId)
	}
	n.markBusy(id, true)
	n.autos.mu.Unlock()
	defer n.kickAutomations() // a scheduled run that came due meanwhile is judged now
	defer n.markBusy(id, false)
	s, run, err := n.startAutomation(ctx, a, n.autos.clock(), true, time.Time{})
	saved := n.recordRun(id, run)
	if err != nil { // as the start said it: unavailable, refused, …
		return &machinev1.RunAutomationResponse{Automation: saved}, err
	}
	return &machinev1.RunAutomationResponse{Automation: saved, Session: s}, nil
}

// kickAutomations has the scheduler look again now.
func (n *Machine) kickAutomations() {
	select {
	case n.autos.kicker() <- struct{}{}:
	default:
	}
}

// markBusy marks (or clears) an automation whose session is being
// started; mu is held to mark it.
func (n *Machine) markBusy(id string, on bool) {
	if !on {
		n.autos.mu.Lock()
		defer n.autos.mu.Unlock()
		delete(n.autos.busy, id)
		return
	}
	if n.autos.busy == nil {
		n.autos.busy = map[string]bool{}
	}
	n.autos.busy[id] = true
}

// startAutomation starts a's session (or sends into target_session_id) as the
// owner would, and says how it went, with the start's error when it failed.
func (n *Machine) startAutomation(ctx context.Context, a *machinev1.Automation, at time.Time, manual bool, deferredFrom time.Time) (*sessionv1.Session, *machinev1.AutomationRun, error) {
	run := &machinev1.AutomationRun{At: timestamppb.New(at), Manual: manual}
	prompt := a.Prompt
	if !deferredFrom.IsZero() {
		run.ScheduledFor = timestamppb.New(deferredFrom)
		prompt = fmt.Sprintf("[定时任务顺延执行：原定 %s，机器恢复在线后自动补发]\n\n%s", deferredFrom.Format(time.RFC3339), a.Prompt)
	}
	var (
		s   *sessionv1.Session
		err error
	)
	if a.TargetSessionId != "" {
		s, err = n.sessions.Send(ctx, &Principal{Kind: PrincipalOwner}, a.TargetSessionId, prompt, nil)
	} else {
		req := &sessionv1.StartSessionRequest{ProjectId: a.ProjectId, Agent: a.Agent, Model: a.Model, Effort: a.Effort, Mode: a.Mode,
			Prompt: prompt, Title: automationTitlePrefix + a.Name, SavedAgentId: a.SavedAgentId}
		if !manual { // a scheduled run starts once, should it be tried again
			req.IdempotencyKey = fmt.Sprintf("automation/%s/%d", a.AutomationId, at.Truncate(time.Minute).Unix())
		}
		s, err = n.sessions.start(ctx, &Principal{Kind: PrincipalOwner}, req, startOpts{})
	}
	how := "scheduled"
	if manual {
		how = "run now"
	} else if !deferredFrom.IsZero() {
		how = "deferred"
	}
	if err != nil {
		run.Outcome = machinev1.AutomationRun_OUTCOME_FAILED
		run.Error = connectMessage(err)
		n.audit.Log(AuditRecord{Kind: "automation.run", Subject: "owner", Action: a.AutomationId, Decision: "fail", Reason: run.Error, Detail: fmt.Sprintf("%s name=%q", how, a.Name)})
		n.log.Warn("an automation's session did not start", "automation", a.AutomationId, "err", err)
		return nil, run, err
	}
	if !deferredFrom.IsZero() {
		run.Outcome = machinev1.AutomationRun_OUTCOME_DEFERRED
	} else {
		run.Outcome = machinev1.AutomationRun_OUTCOME_STARTED
	}
	run.SessionId = s.SessionId
	n.audit.Log(AuditRecord{Kind: "automation.run", Subject: "owner", Session: s.SessionId, Action: a.AutomationId, Decision: "allow", Detail: fmt.Sprintf("%s name=%q", how, a.Name)})
	return s, run, nil
}

// recordRun keeps run as id's last; the automation as kept then.
func (n *Machine) recordRun(id string, run *machinev1.AutomationRun) *machinev1.Automation {
	n.autos.mu.Lock()
	defer n.autos.mu.Unlock()
	list, err := n.loadAutomations()
	if err != nil {
		n.log.Warn("recording an automation's run", "automation", id, "err", err)
		return nil
	}
	i := findAutomation(list, id)
	if i < 0 { // deleted meanwhile
		return nil
	}
	list[i].LastRun = run
	n.addRunLocked(id, run)
	if run.Outcome == machinev1.AutomationRun_OUTCOME_STARTED || run.Outcome == machinev1.AutomationRun_OUTCOME_DEFERRED {
		list[i].LastSessionId = run.SessionId
	}
	if err := n.keepAutomations(list); err != nil {
		n.log.Warn("recording an automation's run", "automation", id, "err", err)
	}
	return proto.CloneOf(list[i])
}

// automationTick does what is due at now: records the runs missed, plans
// the next ones, skips those whose last session is at work, and starts
// the others' sessions. It returns when they have started (or failed to).
func (n *Machine) automationTick(ctx context.Context, now time.Time) {
	for _, d := range n.dueAutomations(now) {
		n.startDue(ctx, d, now)
	}
}

// dueRun is a run the scheduler found due, and the next it planned then.
type dueRun struct {
	id           string
	next         *timestamppb.Timestamp
	once         bool
	deferredFrom time.Time
	// due is when it was due by its schedule.
	due time.Time
}

// dueAutomations records the runs missed or skipped at now, plans the
// next ones, and marks busy and says those due.
func (n *Machine) dueAutomations(now time.Time) []dueRun {
	n.autos.mu.Lock()
	defer n.autos.mu.Unlock()
	list, err := n.loadAutomations()
	if err != nil {
		n.log.Warn("reading the automations", "err", err)
		return nil
	}
	loc := n.autos.zone()
	var due []dueRun
	changed := false
	for _, a := range list {
		if !a.Enabled {
			continue
		}
		isOnce := a.Schedule.GetKind() == machinev1.AutomationSchedule_KIND_ONCE
		next := a.NextRunAt.AsTime()
		switch {
		case a.NextRunAt == nil:
			if nr := nextAutomationRun(a.Schedule, now, loc); !nr.IsZero() {
				a.NextRunAt = timestamppb.New(nr)
			}
		case now.Before(next):
			continue
		case now.Sub(next) > automationGrace && !a.DeferWhenOffline:
			a.LastRun = &machinev1.AutomationRun{At: a.NextRunAt, ScheduledFor: a.NextRunAt, Outcome: machinev1.AutomationRun_OUTCOME_MISSED,
				Error:       "it was due while aided was not running here (or the computer slept); it is not caught up",
				MissedCount: missedRuns(a.Schedule, next, now, loc)}
			n.addRunLocked(a.AutomationId, a.LastRun)
			if isOnce {
				a.Enabled = false
				a.NextRunAt = nil
			} else {
				a.NextRunAt = timestamppb.New(nextAutomationRun(a.Schedule, now, loc))
			}
			n.audit.Log(AuditRecord{Kind: "automation.run", Subject: "owner", Action: a.AutomationId, Decision: "missed", Detail: fmt.Sprintf("due=%s", next.Format(time.RFC3339))})
		case n.autos.busy[a.AutomationId]:
			// A run now is starting its session: this one waits for it (its
			// end kicks the scheduler), to be skipped for that session, not
			// recorded with the session before's and then over by that run.
			continue
		case a.TargetSessionId == "" && n.sessionAtWork(a.LastSessionId):
			a.LastRun = &machinev1.AutomationRun{At: timestamppb.New(now), Outcome: machinev1.AutomationRun_OUTCOME_SKIPPED, SessionId: a.LastSessionId,
				Error: "the session of its run before was still at work: one run at a time", ScheduledFor: a.NextRunAt}
			n.addRunLocked(a.AutomationId, a.LastRun)
			if isOnce {
				a.Enabled = false
				a.NextRunAt = nil
			} else {
				a.NextRunAt = timestamppb.New(nextAutomationRun(a.Schedule, now, loc))
			}
			n.audit.Log(AuditRecord{Kind: "automation.run", Subject: "owner", Session: a.LastSessionId, Action: a.AutomationId, Decision: "skip", Reason: a.LastRun.Error})
		default:
			var deferredFrom time.Time
			if now.Sub(next) > automationGrace && a.DeferWhenOffline {
				deferredFrom = next
			}
			if isOnce {
				a.Enabled = false
				a.NextRunAt = nil
			} else {
				a.NextRunAt = timestamppb.New(nextAutomationRun(a.Schedule, now, loc))
			}
			n.markBusy(a.AutomationId, true)
			due = append(due, dueRun{id: a.AutomationId, next: a.NextRunAt, once: isOnce, deferredFrom: deferredFrom, due: next})
		}
		changed = true
	}
	if changed {
		if err := n.keepAutomations(list); err != nil {
			n.log.Warn("keeping the automations", "err", err)
		}
	}
	return due
}

// startDue starts d's session, as the automation is kept now: not when it
// was deleted, turned off or rescheduled since it was found due.
func (n *Machine) startDue(ctx context.Context, d dueRun, now time.Time) {
	defer n.markBusy(d.id, false)
	n.autos.mu.Lock()
	list, err := n.loadAutomations()
	var a *machinev1.Automation
	if i := findAutomation(list, d.id); err == nil && i >= 0 && (list[i].Enabled || d.once) && proto.Equal(list[i].NextRunAt, d.next) {
		a = list[i]
	}
	n.autos.mu.Unlock()
	if a == nil {
		return
	}
	_, run, _ := n.startAutomation(ctx, a, now, false, d.deferredFrom)
	if run.ScheduledFor == nil && !d.due.IsZero() {
		run.ScheduledFor = timestamppb.New(d.due) // for its run history (工单 #275)
	}
	n.recordRun(d.id, run)
}

// automationLoop runs the scheduler until ctx ends: at each minute, and
// when an automation changed.
func (n *Machine) automationLoop(ctx context.Context) {
	kick := n.autos.kicker()
	for {
		now := n.autos.clock()
		n.automationTick(ctx, now)
		wait := now.Truncate(time.Minute).Add(time.Minute).Sub(n.autos.clock()) + 50*time.Millisecond
		t := time.NewTimer(max(wait, time.Second))
		select {
		case <-ctx.Done():
			t.Stop()
			return
		case <-t.C:
		case <-kick:
			t.Stop()
		}
	}
}

// missedRuns counts the times a schedule was due from first, one that was
// missed, up to now: the runs missed together, as the next is planned from
// now (at most automationRunsKept).
func missedRuns(sc *machinev1.AutomationSchedule, first, now time.Time, loc *time.Location) uint32 {
	c := uint32(1)
	for t := first; c < automationRunsKept; c++ {
		next := nextAutomationRun(sc, t, loc)
		if next.IsZero() || !next.After(t) || next.After(now) {
			break
		}
		t = next
	}
	return c
}
