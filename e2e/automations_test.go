package e2e

import (
	"context"
	"encoding/json"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"connectrpc.com/connect"

	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

// automationDoc is the part of `aide automation ... -o json` the test reads.
type automationDoc struct {
	OK         bool `json:"ok"`
	Automation struct {
		ID       string `json:"automation_id"`
		Machine  string `json:"machine"`
		Name     string `json:"name"`
		Enabled  bool   `json:"enabled"`
		TimeZone string `json:"time_zone"`
		Schedule struct {
			Kind string `json:"kind"`
			Text string `json:"text"`
		} `json:"schedule"`
		NextRunAt *string `json:"next_run_at"`
		LastRun   *struct {
			Outcome   string `json:"outcome"`
			SessionID string `json:"session_id"`
			Manual    bool   `json:"manual"`
		} `json:"last_run"`
	} `json:"automation"`
	Session struct {
		SessionID string `json:"session_id"`
		Title     string `json:"title"`
	} `json:"session"`
	Automations []json.RawMessage `json:"automations"`
}

// TestAutomations (工单 #189): the owner makes an automation with the CLI,
// through the app on this computer; it is made turned off, and running it
// once starts its session with the fake agent, as the owner's, titled for
// it. Turned on it has its next run; off, none. One on another machine is
// made and run through the relay, and the list has both, with each
// machine's time zone.
func TestAutomations(t *testing.T) {
	if testing.Short() {
		t.Skip("e2e")
	}
	ctx := context.Background()
	w := newOwnerMac(t, []string{"AIDE_FAKE_PROVIDERS=1"}, &localv1.GrantSpec{})
	app := append([]string{"AIDE_APP_SOCKET=" + w.sock}, w.cliEnv...)
	cli := func(args ...string) (automationDoc, result) {
		t.Helper()
		r := run(t, app, 2*time.Minute, filepath.Join(w.bin, "aide"), append(args, "-o", "json")...)
		var d automationDoc
		json.Unmarshal([]byte(r.stdout), &d)
		return d, r
	}

	made, r := cli("automation", "create", "--project", "owner-mac/demo", "--agent", "claude", "--name", "早报", "--prompt", "say 早上好", "--schedule", "weekdays", "--at", "09:00")
	a := made.Automation
	if r.code != 0 || a.ID == "" || a.Enabled || a.NextRunAt != nil || a.Schedule.Kind != "weekdays" || a.Schedule.Text != "weekdays at 09:00" || a.Machine != "owner-mac" || a.TimeZone == "" {
		t.Fatalf("create: %d %s %s", r.code, r.stdout, r.stderr)
	}
	ran, r := cli("automation", "run", "早报")
	if r.code != 0 || ran.Session.SessionID == "" || ran.Session.Title != "定时：早报" || ran.Automation.LastRun == nil || ran.Automation.LastRun.Outcome != "started" || !ran.Automation.LastRun.Manual {
		t.Fatalf("run: %d %s %s", r.code, r.stdout, r.stderr)
	}
	var s *sessionv1.Session
	eventually(t, time.Minute, "its session is idle", func() bool {
		res, err := w.app.client.ListSessions(ctx, &localv1.ListSessionsRequest{})
		if err != nil {
			return false
		}
		for _, x := range res.Sessions {
			if x.SessionId == ran.Session.SessionID {
				s = x
			}
		}
		return s != nil && s.Status == sessionv1.SessionStatus_SESSION_STATUS_IDLE
	})
	if s.CreatedBy != "owner" || s.ProjectId != "demo" || s.Agent != "claude" || !strings.Contains(s.Result, "早上好") {
		t.Fatalf("session: %v", s)
	}

	on, r := cli("automation", "enable", a.ID)
	if r.code != 0 || !on.Automation.Enabled || on.Automation.NextRunAt == nil {
		t.Fatalf("enable: %d %s %s", r.code, r.stdout, r.stderr)
	}
	off, r := cli("automation", "disable", a.ID)
	if r.code != 0 || off.Automation.Enabled || off.Automation.NextRunAt != nil {
		t.Fatalf("disable: %d %s %s", r.code, r.stdout, r.stderr)
	}
	upd, r := cli("automation", "update", a.ID, "--schedule", "weekly", "--day", "fri", "--at", "17:30")
	if r.code != 0 || upd.Automation.Schedule.Text != "Fridays at 17:30" {
		t.Fatalf("update: %d %s %s", r.code, r.stdout, r.stderr)
	}
	// Weekly again without --day keeps its day.
	if upd, r := cli("automation", "update", a.ID, "--schedule", "weekly", "--at", "18:00"); r.code != 0 || upd.Automation.Schedule.Text != "Fridays at 18:00" {
		t.Fatalf("update keeping the day: %d %s %s", r.code, r.stdout, r.stderr)
	}
	// What each run's start would refuse is refused as it is saved.
	if _, r := cli("automation", "update", a.ID, "--prompt", "!nosuch say x"); r.code != 2 || !strings.Contains(r.stdout, "unknown macro") {
		t.Fatalf("an unknown macro: %d %s %s", r.code, r.stdout, r.stderr)
	}
	if _, r := cli("automation", "update", a.ID, "--mode", "no-such-mode"); r.code != 2 || !strings.Contains(r.stdout, "mode") || !strings.Contains(r.stdout, `"kind": "usage"`) {
		t.Fatalf("a mode claude does not have: %d %s %s", r.code, r.stdout, r.stderr)
	}
	if _, r := cli("automation", "create", "--project", "owner-mac/demo", "--name", "x", "--prompt", "say x", "--schedule", "daily", "--at", "25:00"); r.code != 2 {
		t.Fatalf("a bad time: %d %s", r.code, r.stdout)
	}
	if _, r := cli("automation", "create", "--project", "owner-mac/nope", "--name", "x", "--prompt", "say x", "--schedule", "daily", "--at", "09:00"); r.code != 2 {
		t.Fatalf("no such project: %d %s", r.code, r.stdout)
	}

	// Another Mac, a machine only: through the relay.
	home, err := w.app.client.GetStatus(ctx, &localv1.GetStatusRequest{})
	if err != nil {
		t.Fatal(err)
	}
	work, _ := w.otherMac("work-pc", []string{"AIDE_FAKE_PROVIDERS=1"})
	st := w.logInMachineOnly(work, home, "work-pc")
	if _, err := work.AddProject(ctx, &localv1.AddProjectRequest{MachineId: st.LocalMachineId, ProjectId: "site", Path: gitRepo(t, map[string]string{"README.md": "# site\n"})}); err != nil {
		t.Fatal(err)
	}
	var there *machinev1.SaveAutomationResponse
	eventually(t, time.Minute, "an automation on work-pc", func() bool {
		there, err = w.app.client.SaveAutomation(ctx, &localv1.SaveAutomationRequest{MachineId: "work-pc", Automation: &machinev1.Automation{
			Name: "巡检", ProjectId: "site", Agent: "codex", Prompt: "say 一切正常", Enabled: true,
			Schedule: &machinev1.AutomationSchedule{Kind: machinev1.AutomationSchedule_KIND_HOURLY, Minute: 15}}})
		return err == nil
	})
	if there.Automation.Enabled {
		t.Fatalf("made on: %v", there.Automation)
	}
	res, err := w.app.client.RunAutomation(ctx, &localv1.RunAutomationRequest{MachineId: "work-pc", AutomationId: there.Automation.AutomationId})
	if err != nil || res.Session.GetTitle() != "定时：巡检" || res.Session.MachineId != st.LocalMachineId {
		t.Fatalf("run there: %v %v", res, err)
	}
	list, err := w.app.client.ListAutomations(ctx, &localv1.ListAutomationsRequest{})
	if err != nil || len(list.Automations) != 2 || len(list.Zones) != 2 || len(list.Unreachable) != 0 {
		t.Fatalf("list: %v %v", list, err)
	}
	if list.Automations[0].MachineName != "owner-mac" || list.Automations[1].MachineName != "work-pc" || list.Automations[1].Automation.LastSessionId != res.Session.SessionId {
		t.Fatalf("list: %v", list.Automations)
	}

	if _, err := w.app.client.DeleteAutomation(ctx, &localv1.DeleteAutomationRequest{MachineId: "work-pc", AutomationId: there.Automation.AutomationId}); err != nil {
		t.Fatal(err)
	}
	if _, r := cli("automation", "delete", "早报"); r.code != 0 {
		t.Fatalf("delete: %d %s", r.code, r.stdout)
	}
	listed, r := cli("automation", "list")
	if r.code != 0 || len(listed.Automations) != 0 {
		t.Fatalf("list after deleting: %s", r.stdout)
	}
	if _, err := w.app.client.RunAutomation(ctx, &localv1.RunAutomationRequest{MachineId: "owner-mac", AutomationId: a.ID}); connect.CodeOf(err) != connect.CodeNotFound {
		t.Fatalf("run a deleted one: %v", err)
	}
}
