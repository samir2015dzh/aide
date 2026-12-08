package owner

import (
	"context"
	"testing"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
	"github.com/samir2015dzh/aide/internal/reason"
)

func newTestOwner(t *testing.T) *Owner {
	t.Helper()
	o, err := openProfile(Config{DataDir: t.TempDir()})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() {
		o.st.db.Close()
		o.lock.Release()
	})
	return o
}

func TestOwnerBotDirectionsAndWorkflowPermissions(t *testing.T) {
	o := newTestOwner(t)
	ctx := context.Background()

	// Default is open allow-all (#257).
	got, err := o.GetBotDirections(ctx)
	if err != nil || len(got.Disabled) != 0 {
		t.Fatalf("expected empty default disabled list, got %+v err=%v", got, err)
	}

	// Disable one direction and verify CheckWorkflowPermissions flags it (#257/#260).
	setRes, err := o.SetBotDirections(ctx, &localv1.SetBotDirectionsRequest{
		Disable: []*identityv1.BotDirection{
			{FromBotKey: "m:m1/claude", ToBotKey: "m:m2/codex"},
			{FromBotKey: "m:m1/claude", ToBotKey: "m:m1/codex"},
		},
	})
	if err != nil || len(setRes.Disabled) != 2 {
		t.Fatalf("expected 2 disabled directions, got %+v err=%v", setRes, err)
	}

	wf, err := o.SaveWorkflow(&localv1.SaveWorkflowRequest{
		Workflow: &localv1.Workflow{
			Name: "Cross-Machine Pipeline",
			Nodes: []*localv1.WorkflowNode{
				{NodeId: "n1", Label: "Claude", MachineId: "m1", Agent: "claude"},
				{NodeId: "n2", Label: "Codex", MachineId: "m2", Agent: "codex"},
			},
			Edges: []*localv1.WorkflowEdge{
				{EdgeId: "e1", FromNodeId: "n1", ToNodeId: "n2", Kind: localv1.WorkflowEdgeKind_WORKFLOW_EDGE_KIND_HANDOFF},
			},
		},
	})
	if err != nil {
		t.Fatal(err)
	}
	permRes, err := o.CheckWorkflowPermissions(ctx, &localv1.CheckWorkflowPermissionsRequest{WorkflowId: wf.WorkflowId})
	if err != nil || len(permRes.Missing) != 1 || permRes.Missing[0].EdgeId != "e1" {
		t.Fatalf("expected edge e1 flagged for missing permission, got %+v err=%v", permRes, err)
	}

	// One-click AllowAllLocal clears local m1->m1 pair while preserving cross-machine m1->m2 rule.
	afterLocal, err := o.SetBotDirections(ctx, &localv1.SetBotDirectionsRequest{
		AllowAllLocal:  true,
		LocalMachineId: "m1",
	})
	if err != nil || len(afterLocal.Disabled) != 1 || afterLocal.Disabled[0].ToBotKey != "m:m2/codex" {
		t.Fatalf("AllowAllLocal mismatch: %+v err=%v", afterLocal, err)
	}

	// Phase 2 watch dedup: claimWatchFire succeeds ONCE per key and refuses duplicates.
	key := "wf_1:e1:s_1:3"
	if !o.claimWatchFire(key) {
		t.Fatal("first claimWatchFire must succeed")
	}
	if o.claimWatchFire(key) {
		t.Fatal("duplicate claimWatchFire must return false")
	}

	// Phase 2 Bot-assisted workflow edit: returns proposed nodes/edges ONLY and creates ZERO runs!
	assistRes, err := o.AssistWorkflowEdit(ctx, &localv1.AssistWorkflowEditRequest{
		WorkflowId:  wf.WorkflowId,
		Instruction: "add a reviewer loop after Codex",
		MachineId:   "m1",
		Agent:       "claude",
	})
	if err != nil {
		t.Fatalf("AssistWorkflowEdit failed: %v", err)
	}
	if len(assistRes.Proposed.Nodes) <= len(wf.Nodes) {
		t.Fatalf("expected AssistWorkflowEdit to propose additional reviewer node, got %d nodes", len(assistRes.Proposed.Nodes))
	}
	runs, _ := o.ListWorkflowRuns(&localv1.ListWorkflowRunsRequest{WorkflowId: wf.WorkflowId})
	if len(runs.Runs) != 0 {
		t.Fatalf("AssistWorkflowEdit must NEVER auto-run the workflow, found %d runs", len(runs.Runs))
	}
}

func TestOwnerChancellorControlsAndChatCommands(t *testing.T) {
	o := newTestOwner(t)
	ctx := context.Background()

	// #261: Configure ASK mode + engine whitelist ["claude", "codex"] + max_concurrent=2.
	cfg, err := o.SaveChancellorConfig(ctx, &localv1.SaveChancellorConfigRequest{
		Config: &localv1.ChancellorConfig{
			Mode:           localv1.ChancellorMode_CHANCELLOR_MODE_ASK,
			AllowedEngines: []string{"claude", "codex"},
			MaxConcurrent:  2,
		},
	})
	if err != nil || cfg.Mode != localv1.ChancellorMode_CHANCELLOR_MODE_ASK {
		t.Fatalf("SaveChancellorConfig failed: %+v err=%v", cfg, err)
	}

	// Disallowed engine MUST be rejected immediately.
	_, err = o.CreateChancellorTicket(ctx, &localv1.CreateChancellorTicketRequest{
		Title:         "Run on disallowed engine",
		AssigneeAgent: "gemini",
	})
	if err == nil || reason.Of(err) != "chancellor_engine_disallowed" {
		t.Fatalf("expected chancellor_engine_disallowed, got %v (reason=%q)", err, reason.Of(err))
	}

	// Under ASK mode, created tickets MUST remain QUEUED with approved=false (never auto-dispatched).
	goalRes, err := o.StartChancellorGoal(ctx, &localv1.StartChancellorGoalRequest{
		Title: "Ship v2",
		Brief: "Implement API and tests",
		InitialTickets: []*localv1.CreateChancellorTicketRequest{
			{Title: "Backend API", AssigneeAgent: "claude"},
			{Title: "Frontend UI", AssigneeAgent: "codex"},
		},
	})
	if err != nil || len(goalRes.Tickets) != 2 {
		t.Fatalf("StartChancellorGoal failed: %+v err=%v", goalRes, err)
	}
	for _, tk := range goalRes.Tickets {
		if tk.Approved || tk.State != localv1.TicketState_TICKET_STATE_QUEUED {
			t.Fatalf("ASK mode ticket should stay queued & unapproved, got %+v", tk)
		}
	}

	// Pause & cancel transitions work cleanly.
	paused, err := o.UpdateChancellorTicket(ctx, &localv1.UpdateChancellorTicketRequest{
		TicketId: goalRes.Tickets[0].TicketId,
		Action:   "pause",
		Note:     "waiting for spec",
	})
	if err != nil || !paused.Paused {
		t.Fatalf("pause failed: %+v err=%v", paused, err)
	}
	cancelled, err := o.UpdateChancellorTicket(ctx, &localv1.UpdateChancellorTicketRequest{
		TicketId: goalRes.Tickets[1].TicketId,
		Action:   "cancel",
	})
	if err != nil || cancelled.State != localv1.TicketState_TICKET_STATE_CANCELLED {
		t.Fatalf("cancel failed: %+v err=%v", cancelled, err)
	}

	// #268c: Chat Commands enforce max 3 pinned commands.
	for i, name := range []string{"review", "tests", "changelog"} {
		_, err := o.SaveChatCommand(&localv1.SaveChatCommandRequest{
			Command: &localv1.ChatCommand{
				Name:         name,
				Prompt:       "Run " + name,
				Pinned:       true,
				SendDirectly: i%2 == 0,
			},
		})
		if err != nil {
			t.Fatalf("SaveChatCommand %s failed: %v", name, err)
		}
	}
	// 4th pinned command MUST fail with chat_command_pin_limit.
	_, err = o.SaveChatCommand(&localv1.SaveChatCommandRequest{
		Command: &localv1.ChatCommand{
			Name:   "fourth",
			Prompt: "Fourth pinned",
			Pinned: true,
		},
	})
	if err == nil || reason.Of(err) != "chat_command_pin_limit" {
		t.Fatalf("expected chat_command_pin_limit on 4th pin, got %v (reason=%q)", err, reason.Of(err))
	}
	// Unpinned 4th command succeeds!
	c4, err := o.SaveChatCommand(&localv1.SaveChatCommandRequest{
		Command: &localv1.ChatCommand{
			Name:   "fourth",
			Prompt: "Fourth unpinned",
			Pinned: false,
		},
	})
	if err != nil || c4.CommandId == "" {
		t.Fatalf("unpinned command should succeed: %+v err=%v", c4, err)
	}
	listed, err := o.ListChatCommands(&localv1.ListChatCommandsRequest{})
	if err != nil || len(listed.Commands) != 4 {
		t.Fatalf("expected 4 commands, got %d err=%v", len(listed.Commands), err)
	}
}
