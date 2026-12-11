package cli

import (
	"cmp"
	"context"
	"errors"
	"fmt"
	"io"
	"strconv"
	"strings"
	"text/tabwriter"
	"time"

	"connectrpc.com/connect"
	"github.com/spf13/cobra"

	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
	"github.com/samir2015dzh/aide/gen/go/aide/local/v1/localv1connect"
	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

// Automations (工单 #189, docs/automations.md): a prompt a machine starts
// as a new session of the owner's on a schedule. They are the owner's, so
// these commands go through the Aide app on this computer, logged in as
// the owner (its local API, as `auth login --from-app` does), not through
// this agent's grant: whoever can open that socket already acts as the
// owner.

func (a *app) automationCmd() *cobra.Command {
	cmd := group(&cobra.Command{Use: "automation", Short: "The owner's scheduled automations: a prompt a machine starts as a new session on a schedule (through the Aide app on this computer)"})
	cmd.AddCommand(a.automationListCmd(), a.automationSaveCmd(true), a.automationSaveCmd(false), a.automationDeleteCmd(),
		a.automationRunCmd(), a.automationRunsCmd(), a.automationSwitchCmd(true), a.automationSwitchCmd(false))
	return cmd
}

// ownerApp is the Aide app's local API here, logged in as the owner.
func ownerApp(ctx context.Context) (localv1connect.LocalServiceClient, error) {
	c := appClient(ctx)
	if c == nil {
		return nil, &exitError{code: exitUnavailable, kind: "unavailable", err: errors.New("automations are the owner's, and the Aide app on this computer is not running"),
			hint: "run this on a computer where the Aide app is logged in as the owner, or set $AIDE_APP_SOCKET to its local API"}
	}
	return c, nil
}

// automationJSON is an automation in the JSON output.
type automationJSON struct {
	ID            string       `json:"automation_id"`
	Machine       string       `json:"machine"`
	MachineID     string       `json:"machine_id"`
	Name          string       `json:"name"`
	Project       string       `json:"project"`
	Agent         string       `json:"agent"`
	Model         string       `json:"model"`
	Effort        string       `json:"effort"`
	Mode          string       `json:"mode"`
	Prompt        string       `json:"prompt"`
	Schedule      scheduleJSON `json:"schedule"`
	TimeZone      string       `json:"time_zone"`
	Enabled       bool         `json:"enabled"`
	CreatedAt     *string      `json:"created_at"`
	UpdatedAt     *string      `json:"updated_at"`
	LastRun       *autoRunJSON `json:"last_run"`
	LastSessionID string       `json:"last_session_id"`
	NextRunAt     *string      `json:"next_run_at"`
}

type scheduleJSON struct {
	Kind    string `json:"kind"`
	Hour    uint32 `json:"hour"`
	Minute  uint32 `json:"minute"`
	Weekday uint32 `json:"weekday"`
	Text    string `json:"text"`
}

type autoRunJSON struct {
	At        *string `json:"at"`
	Outcome   string  `json:"outcome"`
	SessionID string  `json:"session_id"`
	Error     string  `json:"error"`
	Manual    bool    `json:"manual"`
}

func scheduleKind(k machinev1.AutomationSchedule_Kind) string {
	return strings.ToLower(strings.TrimPrefix(k.String(), "KIND_"))
}

// scheduleWords is a schedule in words, on the machine's clock.
func scheduleWords(s *machinev1.AutomationSchedule) string {
	at := fmt.Sprintf("%02d:%02d", s.GetHour(), s.GetMinute())
	switch s.GetKind() {
	case machinev1.AutomationSchedule_KIND_HOURLY:
		return fmt.Sprintf("hourly at :%02d", s.GetMinute())
	case machinev1.AutomationSchedule_KIND_DAILY:
		return "daily at " + at
	case machinev1.AutomationSchedule_KIND_WEEKDAYS:
		return "weekdays at " + at
	case machinev1.AutomationSchedule_KIND_WEEKLY:
		return time.Weekday(s.GetWeekday()).String() + "s at " + at
	}
	return "-"
}

func automationView(e *localv1.AutomationEntry, zone machineZone) *automationJSON {
	au := e.Automation
	v := &automationJSON{ID: au.AutomationId, Machine: e.MachineName, MachineID: e.MachineId, Name: au.Name, Project: au.ProjectId, Agent: au.Agent,
		Model: au.Model, Effort: au.Effort, Mode: au.Mode, Prompt: au.Prompt, TimeZone: zone.name, Enabled: au.Enabled,
		Schedule:  scheduleJSON{Kind: scheduleKind(au.Schedule.GetKind()), Hour: au.Schedule.GetHour(), Minute: au.Schedule.GetMinute(), Weekday: au.Schedule.GetWeekday(), Text: scheduleWords(au.Schedule)},
		CreatedAt: tsJSON(au.CreatedAt), UpdatedAt: tsJSON(au.UpdatedAt), LastSessionID: au.LastSessionId, NextRunAt: tsJSON(au.NextRunAt)}
	if r := au.LastRun; r != nil {
		v.LastRun = &autoRunJSON{At: tsJSON(r.At), Outcome: runOutcome(r.Outcome), SessionID: r.SessionId, Error: r.Error, Manual: r.Manual}
	}
	return v
}

func runOutcome(o machinev1.AutomationRun_Outcome) string {
	return strings.ToLower(strings.TrimPrefix(o.String(), "OUTCOME_"))
}

// machineZone is a machine's local time zone, which its automations'
// schedules are in: its name as the machine gave it, and loc, where its
// times are read here (by the name where this computer knows the zone,
// else by the offset the machine has now); loc nil when not known.
type machineZone struct {
	name string
	loc  *time.Location
}

func zoneOf(z *localv1.AutomationZone) machineZone {
	if z == nil {
		return machineZone{}
	}
	// Only an IANA name ("Asia/Shanghai"): an abbreviation is ambiguous.
	if strings.Contains(z.TimeZone, "/") {
		if loc, err := time.LoadLocation(z.TimeZone); err == nil {
			return machineZone{z.TimeZone, loc}
		}
	}
	return machineZone{z.TimeZone, time.FixedZone(z.TimeZone, int(z.UtcOffsetSeconds))}
}

// text is the zone's name, or that it is not known.
func (z machineZone) text() string {
	if z.loc == nil {
		return "time zone not known"
	}
	return z.name
}

// automationList lists them (on one machine when machineFlag names one).
func automationList(ctx context.Context, c localv1connect.LocalServiceClient, machineFlag string) (*localv1.ListAutomationsResponse, map[string]machineZone, error) {
	res, err := c.ListAutomations(ctx, &localv1.ListAutomationsRequest{MachineId: machineFlag})
	if err != nil {
		return nil, nil, err
	}
	zones := map[string]machineZone{}
	for _, z := range res.Zones {
		zones[z.MachineId] = zoneOf(z)
	}
	return res, zones, nil
}

// findAutomation is the automation named by its id, or by its name when
// only one has it.
func findAutomation(ctx context.Context, c localv1connect.LocalServiceClient, ref string) (*localv1.AutomationEntry, machineZone, error) {
	res, zones, err := automationList(ctx, c, "")
	if err != nil {
		return nil, machineZone{}, err
	}
	var named []*localv1.AutomationEntry
	for _, e := range res.Automations {
		if e.Automation.AutomationId == ref {
			return e, zones[e.MachineId], nil
		}
		if e.Automation.Name == ref {
			named = append(named, e)
		}
	}
	switch len(named) {
	case 1:
		return named[0], zones[named[0].MachineId], nil
	case 0:
		hint := "see `aide automation list`"
		if len(res.Unreachable) > 0 {
			hint = "it may be on a machine that can't be reached now; " + hint
		}
		return nil, machineZone{}, &exitError{code: exitUsage, kind: "not_found", err: fmt.Errorf("no automation %q", ref), hint: hint}
	}
	return nil, machineZone{}, &exitError{code: exitUsage, kind: "usage", err: fmt.Errorf("%d automations are named %q", len(named), ref), hint: "name it by its id"}
}

func (a *app) automationListCmd() *cobra.Command {
	var machineFlag string
	cmd := &cobra.Command{
		Use:   "list",
		Short: "List the owner's automations on every machine that can be reached",
		Args:  cobra.NoArgs,
		RunE: func(cmd *cobra.Command, _ []string) error {
			ctx := cmd.Context()
			c, err := ownerApp(ctx)
			if err != nil {
				return err
			}
			res, zones, err := automationList(ctx, c, machineFlag)
			if err != nil {
				return err
			}
			w := cmd.OutOrStdout()
			if a.output == "json" {
				views := []*automationJSON{}
				for _, e := range res.Automations {
					views = append(views, automationView(e, zones[e.MachineId]))
				}
				return a.report(w, nil, field{"automations", views}, field{"unreachable", unreachableView(res.Unreachable)})
			}
			if len(res.Automations) == 0 {
				fmt.Fprintln(w, "No automations. Make one with `aide automation create`.")
			} else {
				tw := tabwriter.NewWriter(w, 0, 0, 3, ' ', 0)
				fmt.Fprintln(tw, "AUTOMATION\tNAME\tWHERE\tAGENT\tSCHEDULE\tON\tLAST RUN\tNEXT RUN")
				for _, e := range res.Automations {
					au := e.Automation
					on := "off"
					if au.Enabled {
						on = "on"
					}
					z := zones[e.MachineId]
					fmt.Fprintf(tw, "%s\t%s\t%s/%s\t%s\t%s (%s)\t%s\t%s\t%s\n", au.AutomationId, au.Name, e.MachineName, au.ProjectId, au.Agent,
						scheduleWords(au.Schedule), z.text(), on, lastRunText(au.LastRun, z), whenText(au.NextRunAt.AsTime(), au.NextRunAt != nil, z))
				}
				tw.Flush()
			}
			for _, u := range res.Unreachable {
				fmt.Fprintf(cmd.ErrOrStderr(), "%s can't be reached: %s\n", firstNonEmpty(u.MachineName, u.MachineId), u.Error)
			}
			return nil
		},
	}
	cmd.Flags().StringVar(&machineFlag, "machine", "", "machine name or id")
	return cmd
}

type unreachableJSON struct {
	MachineID string `json:"machine_id"`
	Machine   string `json:"machine"`
	Error     string `json:"error"`
}

func unreachableView(us []*localv1.Unreachable) []unreachableJSON {
	out := []unreachableJSON{}
	for _, u := range us {
		out = append(out, unreachableJSON{u.MachineId, u.MachineName, u.Error})
	}
	return out
}

// whenText is t on the machine's clock, as its schedule is, its zone said;
// in UTC when the machine's zone is not known.
func whenText(t time.Time, ok bool, z machineZone) string {
	if !ok {
		return "-"
	}
	return t.In(cmp.Or(z.loc, time.UTC)).Format("2006-01-02 15:04 MST")
}

func lastRunText(r *machinev1.AutomationRun, z machineZone) string {
	if r == nil {
		return "-"
	}
	s := whenText(r.At.AsTime(), true, z) + " " + runOutcome(r.Outcome)
	if r.SessionId != "" && r.Outcome == machinev1.AutomationRun_OUTCOME_STARTED {
		s += " " + r.SessionId
	}
	return s
}

// parseAt reads --at: "HH:MM", or for an hourly schedule the minute ("15"
// or ":15").
func parseAt(s string, hourly bool) (hour, minute uint32, err error) {
	s = strings.TrimSpace(s)
	h, m, colon := strings.Cut(s, ":")
	if !colon {
		h, m = "", s
	}
	if hourly && h != "" {
		return 0, 0, fmt.Errorf("--at %q: an hourly schedule takes the minute alone (:15)", s)
	}
	if !hourly && h == "" {
		return 0, 0, fmt.Errorf("--at %q: give the time as HH:MM (09:00)", s)
	}
	mi, err := strconv.ParseUint(m, 10, 32)
	if err != nil || mi > 59 || len(m) == 0 {
		return 0, 0, fmt.Errorf("--at %q: the minute is 00 to 59", s)
	}
	if h != "" {
		hr, err := strconv.ParseUint(h, 10, 32)
		if err != nil || hr > 23 {
			return 0, 0, fmt.Errorf("--at %q: the hour is 00 to 23", s)
		}
		hour = uint32(hr)
	}
	return hour, uint32(mi), nil
}

var zhDays = []string{"日", "一", "二", "三", "四", "五", "六"}

// parseDay reads --day: a weekday's name (mon, monday, 周一) or 0 (Sunday) to 6.
func parseDay(s string) (uint32, error) {
	s = strings.ToLower(strings.TrimSpace(s))
	for d := time.Sunday; d <= time.Saturday; d++ {
		name := strings.ToLower(d.String())
		if s == name || s == name[:3] || s == strconv.Itoa(int(d)) || s == "周"+zhDays[d] {
			return uint32(d), nil
		}
	}
	return 0, fmt.Errorf("--day %q: a weekday, mon to sun (or 0 for Sunday to 6)", s)
}

func (a *app) automationSaveCmd(create bool) *cobra.Command {
	var project, machineFlag, agent, name, prompt, promptFile, kind, at, day, model, effort, mode string
	use, short := "update <automation>", "Change an automation (only what the flags give)"
	if create {
		use, short = "create", "Make an automation; it is made turned off: turn it on with `aide automation enable`"
	}
	cmd := &cobra.Command{
		Use:   use,
		Short: short,
		Long: short + `.

The schedule is in the machine's own local time zone (aide automation list
shows it): --schedule hourly with --at :MM, or daily, weekdays (Monday to
Friday) or weekly with --at HH:MM, weekly with --day too. At its time the
machine starts a new session of the owner's in the project (in its own
workspace, a worktree or in place), with the agent and the model, effort and
mode given, else the machine's defaults; it is titled "定时：<name>". A run
due while aided is not running is not caught up, and one due while the
session of the run before is still at work is skipped.`,
		Args: func(_ *cobra.Command, args []string) error {
			if create {
				return cobra.NoArgs(nil, args)
			}
			return cobra.ExactArgs(1)(nil, args)
		},
		RunE: func(cmd *cobra.Command, args []string) error {
			ctx := cmd.Context()
			f := cmd.Flags()
			c, err := ownerApp(ctx)
			if err != nil {
				return err
			}
			au, target, zone := &machinev1.Automation{Agent: agent, Schedule: &machinev1.AutomationSchedule{}}, "", machineZone{}
			if !create {
				e, z, err := findAutomation(ctx, c, args[0])
				if err != nil {
					return err
				}
				au, target, zone = e.Automation, e.MachineId, z
			}
			if f.Changed("name") || create {
				au.Name = name
			}
			if f.Changed("prompt") || f.Changed("prompt-file") || create {
				if au.Prompt, err = readPrompt("prompt", prompt, promptFile, 0); err != nil {
					return err
				}
			}
			if f.Changed("agent") {
				au.Agent = agent
			}
			for flag, v := range map[string]*string{"model": &au.Model, "effort": &au.Effort, "mode": &au.Mode} {
				if f.Changed(flag) {
					*v, _ = f.GetString(flag)
				}
			}
			if f.Changed("project") || f.Changed("machine") || create {
				m, p, err := placeOf(ctx, c, project, machineFlag)
				if err != nil {
					return err
				}
				if target != "" && m != target {
					return fail(exitUsage, "an automation stays on its machine: delete it and create it on the other one")
				}
				target, au.ProjectId = m, p
			}
			if f.Changed("schedule") || create {
				wasWeekly := au.Schedule.GetKind() == machinev1.AutomationSchedule_KIND_WEEKLY
				k, ok := machinev1.AutomationSchedule_Kind_value["KIND_"+strings.ToUpper(kind)]
				if !ok || k == 0 {
					return fail(exitUsage, "--schedule %q: hourly, daily, weekdays or weekly", kind)
				}
				au.Schedule = &machinev1.AutomationSchedule{Kind: machinev1.AutomationSchedule_Kind(k), Hour: au.Schedule.GetHour(), Minute: au.Schedule.GetMinute(), Weekday: au.Schedule.GetWeekday()}
				if au.Schedule.Kind == machinev1.AutomationSchedule_KIND_HOURLY {
					au.Schedule.Hour = 0
				}
				if create && !f.Changed("at") {
					return fail(exitUsage, "give the time with --at (HH:MM; :MM for hourly)")
				}
				if au.Schedule.Kind == machinev1.AutomationSchedule_KIND_WEEKLY && !wasWeekly && !f.Changed("day") {
					return fail(exitUsage, "a weekly schedule needs --day")
				}
			}
			s := au.Schedule
			if f.Changed("at") {
				if s.Hour, s.Minute, err = parseAt(at, s.Kind == machinev1.AutomationSchedule_KIND_HOURLY); err != nil {
					return fail(exitUsage, "%v", err)
				}
			}
			switch {
			case s.Kind == machinev1.AutomationSchedule_KIND_WEEKLY && f.Changed("day"):
				if s.Weekday, err = parseDay(day); err != nil {
					return fail(exitUsage, "%v", err)
				}
			case f.Changed("day"):
				return fail(exitUsage, "--day goes with --schedule weekly")
			case s.Kind != machinev1.AutomationSchedule_KIND_WEEKLY:
				s.Weekday = 0
			}
			res, err := c.SaveAutomation(ctx, &localv1.SaveAutomationRequest{MachineId: target, Automation: au})
			if err != nil {
				return a.automationFailed(cmd, err)
			}
			e := &localv1.AutomationEntry{MachineId: target, MachineName: target, Automation: res.Automation}
			if got, z, err := findAutomation(ctx, c, res.Automation.AutomationId); err == nil {
				e, zone = got, z
			}
			return a.printAutomation(cmd, e, zone, create)
		},
	}
	fl := cmd.Flags()
	fl.StringVar(&project, "project", "", "where it works: machine/project as aide project list shows it, or the project alone when only one machine has it")
	fl.StringVar(&machineFlag, "machine", "", "the machine (name or id), with --project naming the project alone")
	fl.StringVar(&agent, "agent", "claude", "coding agent to run: claude, codex, or an ACP agent the project allows")
	fl.StringVar(&name, "name", "", "its name (its sessions are titled 定时：<name>)")
	fl.StringVar(&prompt, "prompt", "", "prompt text")
	fl.StringVar(&promptFile, "prompt-file", "", "read the prompt from a file (- for stdin)")
	fl.StringVar(&kind, "schedule", "", "hourly, daily, weekdays (Monday to Friday) or weekly, in the machine's local time")
	fl.StringVar(&at, "at", "", "when: HH:MM (09:00), or :MM for hourly")
	fl.StringVar(&day, "day", "", "with --schedule weekly: the weekday (mon to sun)")
	fl.StringVar(&model, "model", "", "model to run (default: the machine's for the agent, else the agent's own)")
	fl.StringVar(&effort, "effort", "", "reasoning effort (default: the machine's for the agent, else the agent's own)")
	fl.StringVar(&mode, "mode", "", "session mode (default: the machine's for the agent, else the agent's own)")
	return cmd
}

// placeOf is the machine and project --project (and --machine) name.
func placeOf(ctx context.Context, c localv1connect.LocalServiceClient, project, machineFlag string) (string, string, error) {
	if project == "" {
		return "", "", fail(exitUsage, "give --project (machine/project)")
	}
	m, p, ok := strings.Cut(project, "/")
	if !ok {
		m, p = machineFlag, project
	} else if machineFlag != "" {
		return "", "", fail(exitUsage, "give the machine in --project or with --machine, not both")
	}
	res, err := c.ListProjects(ctx, &localv1.ListProjectsRequest{MachineId: m})
	if err != nil {
		return "", "", err
	}
	names, err := c.ListMachines(ctx, &localv1.ListMachinesRequest{})
	if err != nil {
		return "", "", err
	}
	machineName := map[string]string{}
	for _, mm := range names.Machines {
		machineName[mm.MachineId] = mm.MachineName
	}
	var found []*localv1.Project
	for _, pr := range res.Projects {
		if pr.ProjectId == p && (m == "" || pr.MachineId == m || machineName[pr.MachineId] == m) {
			found = append(found, pr)
		}
	}
	switch len(found) {
	case 1:
		return found[0].MachineId, p, nil
	case 0:
		return "", "", &exitError{code: exitUsage, kind: "not_found", err: fmt.Errorf("no project %q", project), hint: "see `aide project list`"}
	}
	return "", "", fail(exitUsage, "more than one machine has project %q: give it as machine/%s", p, p)
}

// automationFailed is a refusal of the machine's, in its words, with the
// exit code and kind its code means (a session that could not start
// because the agent is unavailable is not a usage error).
func (a *app) automationFailed(cmd *cobra.Command, err error) error {
	if connect.CodeOf(err) == connect.CodeUnknown {
		return err
	}
	return &exitError{code: exitCode(err), kind: errorKind(err), err: connectMessage(err)}
}

func (a *app) printAutomation(cmd *cobra.Command, e *localv1.AutomationEntry, zone machineZone, created bool) error {
	w := cmd.OutOrStdout()
	if a.output == "json" {
		return a.report(w, nil, field{"automation", automationView(e, zone)})
	}
	au := e.Automation
	writeAutomation(w, e, zone)
	if created {
		fmt.Fprintf(w, "Made turned off: try it with `aide automation run %s`, then turn it on with `aide automation enable %s`.\n", au.AutomationId, au.AutomationId)
	}
	return nil
}

func writeAutomation(w io.Writer, e *localv1.AutomationEntry, zone machineZone) {
	au := e.Automation
	on := "off"
	if au.Enabled {
		on = "on, next run " + whenText(au.NextRunAt.AsTime(), au.NextRunAt != nil, zone)
	}
	fmt.Fprintf(w, "automation %s %q in %s/%s with %s: %s (%s), %s\n", au.AutomationId, au.Name, e.MachineName, au.ProjectId, au.Agent, scheduleWords(au.Schedule), zone.text(), on)
}

func (a *app) automationDeleteCmd() *cobra.Command {
	return &cobra.Command{
		Use:   "delete <automation>",
		Short: "Delete an automation; the sessions it started stay",
		Args:  cobra.ExactArgs(1),
		RunE: func(cmd *cobra.Command, args []string) error {
			ctx := cmd.Context()
			c, err := ownerApp(ctx)
			if err != nil {
				return err
			}
			e, zone, err := findAutomation(ctx, c, args[0])
			if err != nil {
				return err
			}
			if _, err := c.DeleteAutomation(ctx, &localv1.DeleteAutomationRequest{MachineId: e.MachineId, AutomationId: e.Automation.AutomationId}); err != nil {
				return a.automationFailed(cmd, err)
			}
			if a.output == "json" {
				return a.report(cmd.OutOrStdout(), nil, field{"deleted", automationView(e, zone)})
			}
			fmt.Fprintf(cmd.OutOrStdout(), "Deleted automation %s %q.\n", e.Automation.AutomationId, e.Automation.Name)
			return nil
		},
	}
}

func (a *app) automationRunCmd() *cobra.Command {
	return &cobra.Command{
		Use:   "run <automation>",
		Short: "Run an automation once now, turned on or not: starts its session",
		Args:  cobra.ExactArgs(1),
		RunE: func(cmd *cobra.Command, args []string) error {
			ctx := cmd.Context()
			c, err := ownerApp(ctx)
			if err != nil {
				return err
			}
			e, zone, err := findAutomation(ctx, c, args[0])
			if err != nil {
				return err
			}
			res, err := c.RunAutomation(ctx, &localv1.RunAutomationRequest{MachineId: e.MachineId, AutomationId: e.Automation.AutomationId})
			if err != nil {
				return a.automationFailed(cmd, err)
			}
			if res.Automation != nil {
				e.Automation = res.Automation
			}
			if a.output == "json" {
				return a.report(cmd.OutOrStdout(), nil, field{"automation", automationView(e, zone)}, field{"session", sessionView(res.Session, e.MachineName)})
			}
			fmt.Fprintf(cmd.OutOrStdout(), "session %s in %s/%s: %s\n", res.Session.GetSessionId(), e.MachineName, res.Session.GetProjectId(), res.Session.GetTitle())
			return nil
		},
	}
}

// runJSON is a run of an automation's history (工单 #275).
type runJSON struct {
	At             *string `json:"at"`
	ScheduledFor   *string `json:"scheduled_for"`
	Outcome        string  `json:"outcome"`
	SessionID      string  `json:"session_id"`
	SessionGone    bool    `json:"session_gone"`
	Error          string  `json:"error"`
	Manual         bool    `json:"manual"`
	MissedCount    uint32  `json:"missed_count,omitempty"`
	EndedAt        *string `json:"ended_at"`
	Failure        string  `json:"failure"`
	FailureMessage string  `json:"failure_message"`
}

// runResult is how a run went in a word: an outcome, or for a started
// one how its turn ended (running while it has not).
func runResult(r *machinev1.AutomationRun) string {
	switch r.Outcome {
	case machinev1.AutomationRun_OUTCOME_STARTED, machinev1.AutomationRun_OUTCOME_DEFERRED:
		switch {
		case r.EndedAt == nil:
			return "running"
		case r.Failure == sessionv1.FailureKind_FAILURE_KIND_INTERRUPTED:
			return "interrupted"
		case r.Failure != sessionv1.FailureKind_FAILURE_KIND_UNSPECIFIED:
			return "failed"
		}
		return "succeeded"
	}
	return runOutcome(r.Outcome)
}

func (a *app) automationRunsCmd() *cobra.Command {
	return &cobra.Command{
		Use:   "runs <automation>",
		Short: "An automation's run history, newest first: each run, started, failed, missed or skipped, and how its session's turn ended (90 days, 200 runs at most)",
		Args:  cobra.ExactArgs(1),
		RunE: func(cmd *cobra.Command, args []string) error {
			ctx := cmd.Context()
			c, err := ownerApp(ctx)
			if err != nil {
				return err
			}
			e, zone, err := findAutomation(ctx, c, args[0])
			if err != nil {
				return err
			}
			res, err := c.ListAutomationRuns(ctx, &localv1.ListAutomationRunsRequest{MachineId: e.MachineId, AutomationId: e.Automation.AutomationId})
			if err != nil {
				return a.automationFailed(cmd, err)
			}
			runs := []runJSON{}
			for _, r := range res.Runs {
				f := ""
				if r.Failure != sessionv1.FailureKind_FAILURE_KIND_UNSPECIFIED {
					f = strings.ToLower(strings.TrimPrefix(r.Failure.String(), "FAILURE_KIND_"))
				}
				runs = append(runs, runJSON{At: tsJSON(r.At), ScheduledFor: tsJSON(r.ScheduledFor), Outcome: runResult(r), SessionID: r.SessionId,
					SessionGone: r.SessionGone, Error: r.Error, Manual: r.Manual, MissedCount: r.MissedCount, EndedAt: tsJSON(r.EndedAt),
					Failure: f, FailureMessage: r.FailureMessage})
			}
			if a.output == "json" {
				return a.report(cmd.OutOrStdout(), nil, field{"automation", automationView(e, zone)}, field{"runs", runs})
			}
			out := cmd.OutOrStdout()
			if len(runs) == 0 {
				fmt.Fprintln(out, "no runs yet")
				return nil
			}
			for i, r := range res.Runs {
				at := "-"
				if r.At != nil {
					at = r.At.AsTime().In(cmp.Or(zone.loc, time.Local)).Format("2006-01-02 15:04")
				}
				line := fmt.Sprintf("%s  %-11s", at, runs[i].Outcome)
				if r.SessionId != "" {
					line += "  " + r.SessionId
					if r.SessionGone {
						line += " (deleted)"
					}
				}
				if r.Manual {
					line += "  run now"
				}
				if r.MissedCount > 1 {
					line += fmt.Sprintf("  ×%d", r.MissedCount)
				}
				if msg := cmp.Or(r.FailureMessage, r.Error); msg != "" {
					line += "  " + msg
				}
				fmt.Fprintln(out, line)
			}
			return nil
		},
	}
}

func (a *app) automationSwitchCmd(on bool) *cobra.Command {
	use, short := "disable <automation>", "Turn an automation off: it runs no more until turned on"
	if on {
		use, short = "enable <automation>", "Turn an automation on: it runs at the next time its schedule names"
	}
	return &cobra.Command{
		Use:   use,
		Short: short,
		Args:  cobra.ExactArgs(1),
		RunE: func(cmd *cobra.Command, args []string) error {
			ctx := cmd.Context()
			c, err := ownerApp(ctx)
			if err != nil {
				return err
			}
			e, zone, err := findAutomation(ctx, c, args[0])
			if err != nil {
				return err
			}
			e.Automation.Enabled = on
			res, err := c.SaveAutomation(ctx, &localv1.SaveAutomationRequest{MachineId: e.MachineId, Automation: e.Automation})
			if err != nil {
				return a.automationFailed(cmd, err)
			}
			e.Automation = res.Automation
			return a.printAutomation(cmd, e, zone, false)
		},
	}
}
