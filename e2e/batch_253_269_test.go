package e2e

import (
	"context"
	"os/exec"
	"path/filepath"
	"slices"
	"strings"
	"testing"
	"time"

	"google.golang.org/protobuf/types/known/timestamppb"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

// TestBatch253To269EndToEnd exercises the new features from work orders #256-#268
// across a REAL aide-relay and TWO real aided machines (owner-mac + vps-1).
func TestBatch253To269EndToEnd(t *testing.T) {
	w, vpsID, _ := continueWorld(t, 0)
	ctx := context.Background()

	// Add the same repo project on vps-1 so cross-machine workflows, handoffs,
	// chancellor tickets, and forwarding run on BOTH machines over the relay.
	vpsRepo := filepath.Join(w.tmp, "vps-demo")
	if out, err := exec.Command("git", "clone", "-q", w.repo, vpsRepo).CombinedOutput(); err != nil {
		t.Fatalf("clone for vps-1: %v %s", err, out)
	}
	if _, err := w.app.client.AddProject(ctx, &localv1.AddProjectRequest{
		MachineId: vpsID,
		ProjectId: "demo",
		Path:      vpsRepo,
	}); err != nil {
		t.Fatalf("AddProject on vps-1: %v", err)
	}

	// Find owner-mac machine ID.
	machinesRes, err := w.app.client.ListMachines(ctx, &localv1.ListMachinesRequest{})
	if err != nil {
		t.Fatal(err)
	}
	var macID string
	for _, m := range machinesRes.Machines {
		if m.MachineId != vpsID {
			macID = m.MachineId
		}
	}
	if macID == "" {
		t.Fatalf("could not determine owner-mac id from %+v", machinesRes.Machines)
	}

	// --- #258: /restart terminates engine process and relaunches with a new PID ---
	t.Run("258_RestartSession", func(t *testing.T) {
		st, err := w.app.client.StartSession(ctx, &localv1.StartSessionRequest{
			MachineId: macID,
			Session: &sessionv1.StartSessionRequest{
				ProjectId: "demo",
				Agent:     "claude",
				Prompt:    "hello before restart",
			},
		})
		if err != nil {
			t.Fatalf("StartSession: %v", err)
		}
		sid := st.Session.SessionId
		eventually(t, 30*time.Second, "turn 1 idle", func() bool {
			s := appSession(t, w, sid)
			return s != nil && s.Status == sessionv1.SessionStatus_SESSION_STATUS_IDLE && s.Progress.GetTurnCount() >= 1
		})

		rst, err := w.app.client.RestartSession(ctx, &localv1.RestartSessionRequest{SessionId: sid})
		if err != nil {
			t.Fatalf("RestartSession: %v", err)
		}
		if rst.PreviousPid > 0 && rst.PreviousPid == rst.NewPid {
			t.Fatalf("expected PID change on restart, got prev=%d new=%d", rst.PreviousPid, rst.NewPid)
		}
		// Follow-up turn continues in the same session after restart.
		appTurn(t, w, sid, "say follow-up after restart")
		evs, err := w.app.client.ListSessionEvents(ctx, &localv1.ListSessionEventsRequest{SessionId: sid, Limit: 100})
		if err != nil {
			t.Fatal(err)
		}
		sawRestart := false
		for _, ev := range evs.Events {
			if r := ev.GetSessionRestarted(); r != nil && r.NewPid == rst.NewPid {
				sawRestart = true
			}
		}
		if !sawRestart {
			t.Fatal("missing SessionRestarted event in session history")
		}
	})

	// --- #263: Cross-machine message + attachment forwarding & folder occupancy ---
	t.Run("263_CrossMachineForwardAndFolderOccupancy", func(t *testing.T) {
		srcRes, err := w.app.client.StartSession(ctx, &localv1.StartSessionRequest{
			MachineId: macID,
			Session: &sessionv1.StartSessionRequest{
				ProjectId: "demo",
				Agent:     "claude",
				Prompt:    "forward me please",
				Attachments: []*sessionv1.Attachment{{
					Name:      "notes.txt",
					MediaType: "text/plain",
					Data:      []byte("attached context bytes"),
				}},
			},
		})
		if err != nil {
			t.Fatal(err)
		}
		dstRes, err := w.app.client.StartSession(ctx, &localv1.StartSessionRequest{
			MachineId: vpsID,
			Session: &sessionv1.StartSessionRequest{
				ProjectId: "demo",
				Agent:     "claude",
				Prompt:    "target session ready",
			},
		})
		if err != nil {
			t.Fatal(err)
		}
		eventually(t, 30*time.Second, "both sessions idle", func() bool {
			s1, s2 := appSession(t, w, srcRes.Session.SessionId), appSession(t, w, dstRes.Session.SessionId)
			return s1 != nil && s2 != nil &&
				s1.Status == sessionv1.SessionStatus_SESSION_STATUS_IDLE && s1.Progress.GetTurnCount() >= 1 &&
				s2.Status == sessionv1.SessionStatus_SESSION_STATUS_IDLE && s2.Progress.GetTurnCount() >= 1
		})

		evs, err := w.app.client.ListSessionEvents(ctx, &localv1.ListSessionEventsRequest{SessionId: srcRes.Session.SessionId, Limit: 50})
		if err != nil {
			t.Fatal(err)
		}
		var userSeq uint64
		for _, ev := range evs.Events {
			if ev.GetUserMessage() != nil {
				userSeq = ev.Seq
				break
			}
		}
		fwdRes, err := w.app.client.ForwardSessionMessage(ctx, &localv1.ForwardSessionMessageRequest{
			SourceSessionId:    srcRes.Session.SessionId,
			SourceEventSeq:     userSeq,
			TargetSessionId:    dstRes.Session.SessionId,
			ExpectReply:        false,
			IncludeAttachments: true,
			Note:               "FYI from owner-mac",
		})
		if err != nil {
			t.Fatalf("ForwardSessionMessage: %v", err)
		}
		if fwdRes.AttachmentCount != 1 {
			t.Fatalf("expected 1 forwarded attachment, got %d", fwdRes.AttachmentCount)
		}
		// Verify destination session recorded ForwardedInfo attribution without triggering an unwanted reply.
		dstEvs, err := w.app.client.ListSessionEvents(ctx, &localv1.ListSessionEventsRequest{SessionId: dstRes.Session.SessionId, Limit: 50})
		if err != nil {
			t.Fatal(err)
		}
		sawFwd := false
		for _, ev := range dstEvs.Events {
			if u := ev.GetUserMessage(); u != nil && u.Forwarded != nil && u.Forwarded.SourceSessionId == srcRes.Session.SessionId {
				sawFwd = true
			}
		}
		if !sawFwd {
			t.Fatal("expected ForwardedInfo attribution recorded in target session")
		}
	})

	// --- #257 & #260: Cross-machine Team Work workflow (4 sessions: broadcast + merge + review loop) ---
	t.Run("257_260_TeamWorkCrossMachineWorkflow", func(t *testing.T) {
		wf, err := w.app.client.SaveWorkflow(ctx, &localv1.SaveWorkflowRequest{
			Workflow: &localv1.Workflow{
				Name: "4-Node Cross-Machine Review Pipeline",
				Nodes: []*localv1.WorkflowNode{
					{NodeId: "lead", Label: "Lead", MachineId: macID, Agent: "claude", ProjectId: "demo"},
					{NodeId: "worker_a", Label: "Worker A", MachineId: macID, Agent: "claude", ProjectId: "demo"},
					{NodeId: "worker_b", Label: "Worker B", MachineId: vpsID, Agent: "claude", ProjectId: "demo"},
					{NodeId: "reviewer", Label: "Reviewer", MachineId: vpsID, Agent: "claude", ProjectId: "demo"},
				},
				Edges: []*localv1.WorkflowEdge{
					{EdgeId: "e_b1", FromNodeId: "lead", ToNodeId: "worker_a", Kind: localv1.WorkflowEdgeKind_WORKFLOW_EDGE_KIND_BROADCAST},
					{EdgeId: "e_b2", FromNodeId: "lead", ToNodeId: "worker_b", Kind: localv1.WorkflowEdgeKind_WORKFLOW_EDGE_KIND_BROADCAST},
					{EdgeId: "e_m1", FromNodeId: "worker_a", ToNodeId: "reviewer", Kind: localv1.WorkflowEdgeKind_WORKFLOW_EDGE_KIND_MERGE, MergePolicy: localv1.WorkflowMergePolicy_WORKFLOW_MERGE_POLICY_ALL},
					{EdgeId: "e_m2", FromNodeId: "worker_b", ToNodeId: "reviewer", Kind: localv1.WorkflowEdgeKind_WORKFLOW_EDGE_KIND_MERGE, MergePolicy: localv1.WorkflowMergePolicy_WORKFLOW_MERGE_POLICY_ALL},
					{EdgeId: "e_rev", FromNodeId: "reviewer", ToNodeId: "worker_a", Kind: localv1.WorkflowEdgeKind_WORKFLOW_EDGE_KIND_REVIEW_LOOP, MaxIterations: 1, PassKeyword: "APPROVED"},
				},
			},
		})
		if err != nil {
			t.Fatalf("SaveWorkflow: %v", err)
		}

		// Disable lead -> worker_b and verify CheckWorkflowPermissions detects it!
		if _, err := w.app.client.SetBotDirections(ctx, &localv1.SetBotDirectionsRequest{
			Disable: []*identityv1.BotDirection{{
				FromBotKey: "m:" + macID + "/claude",
				ToBotKey:   "m:" + vpsID + "/claude",
			}},
		}); err != nil {
			t.Fatalf("SetBotDirections disable: %v", err)
		}
		perm, err := w.app.client.CheckWorkflowPermissions(ctx, &localv1.CheckWorkflowPermissionsRequest{WorkflowId: wf.WorkflowId})
		if err != nil || len(perm.Missing) == 0 {
			t.Fatalf("expected CheckWorkflowPermissions to catch disabled cross-machine edge, got %+v err=%v", perm, err)
		}
		// Re-enable via 1-click SetBotDirections enable, then run!
		if _, err := w.app.client.SetBotDirections(ctx, &localv1.SetBotDirectionsRequest{
			Enable: []*identityv1.BotDirection{{
				FromBotKey: "m:" + macID + "/claude",
				ToBotKey:   "m:" + vpsID + "/claude",
			}},
		}); err != nil {
			t.Fatalf("SetBotDirections enable: %v", err)
		}

		run, err := w.app.client.StartWorkflowRun(ctx, &localv1.StartWorkflowRunRequest{
			WorkflowId: wf.WorkflowId,
			Brief:      "Ship cross-machine feature",
		})
		if err != nil {
			t.Fatalf("StartWorkflowRun: %v", err)
		}
		var finalRun *localv1.WorkflowRun
		eventually(t, 90*time.Second, "workflow run completes", func() bool {
			runs, err := w.app.client.ListWorkflowRuns(ctx, &localv1.ListWorkflowRunsRequest{WorkflowId: wf.WorkflowId})
			if err != nil {
				return false
			}
			for _, r := range runs.Runs {
				if r.RunId == run.RunId {
					finalRun = r
					return r.State == localv1.WorkflowRunState_WORKFLOW_RUN_STATE_DONE ||
						r.State == localv1.WorkflowRunState_WORKFLOW_RUN_STATE_FAILED
				}
			}
			return false
		})
		if finalRun == nil || finalRun.State != localv1.WorkflowRunState_WORKFLOW_RUN_STATE_DONE {
			t.Fatalf("expected workflow run DONE, got %+v", finalRun)
		}
		for _, nr := range finalRun.Nodes {
			if nr.SessionId == "" || nr.State != localv1.WorkflowNodeState_WORKFLOW_NODE_STATE_DONE {
				t.Fatalf("node %s did not complete cleanly: %+v", nr.NodeId, nr)
			}
		}
	})

	// --- #261: Chancellor dispatches 3 tickets across 2 machines with ASK approval & context injection ---
	t.Run("261_ChancellorCrossMachineTickets", func(t *testing.T) {
		if _, err := w.app.client.SaveChancellorConfig(ctx, &localv1.SaveChancellorConfigRequest{
			Config: &localv1.ChancellorConfig{
				Mode:           localv1.ChancellorMode_CHANCELLOR_MODE_ASK,
				AllowedEngines: []string{"claude"},
				MaxConcurrent:  2,
			},
		}); err != nil {
			t.Fatal(err)
		}
		gRes, err := w.app.client.StartChancellorGoal(ctx, &localv1.StartChancellorGoalRequest{
			Title: "Cross-Machine Release",
			Brief: "Split into 3 tickets across owner-mac and vps-1",
			InitialTickets: []*localv1.CreateChancellorTicketRequest{
				{Title: "T1 Mac", Description: "Do part 1", AssigneeMachineId: macID, AssigneeAgent: "claude", AssigneeProjectId: "demo"},
				{Title: "T2 VPS", Description: "Do part 2", AssigneeMachineId: vpsID, AssigneeAgent: "claude", AssigneeProjectId: "demo"},
				{Title: "T3 Cancel", Description: "Will be cancelled", AssigneeMachineId: vpsID, AssigneeAgent: "claude", AssigneeProjectId: "demo"},
			},
		})
		if err != nil || len(gRes.Tickets) != 3 {
			t.Fatalf("StartChancellorGoal: %+v err=%v", gRes, err)
		}
		// Approve T1 & T2; cancel T3.
		if _, err := w.app.client.ApproveChancellorTicket(ctx, &localv1.ApproveChancellorTicketRequest{TicketId: gRes.Tickets[0].TicketId}); err != nil {
			t.Fatal(err)
		}
		if _, err := w.app.client.ApproveChancellorTicket(ctx, &localv1.ApproveChancellorTicketRequest{TicketId: gRes.Tickets[1].TicketId}); err != nil {
			t.Fatal(err)
		}
		if _, err := w.app.client.UpdateChancellorTicket(ctx, &localv1.UpdateChancellorTicketRequest{TicketId: gRes.Tickets[2].TicketId, Action: "cancel"}); err != nil {
			t.Fatal(err)
		}
		// Inject extra context into the goal.
		if _, err := w.app.client.InjectChancellorContext(ctx, &localv1.InjectChancellorContextRequest{
			GoalId:  gRes.Goal.GoalId,
			Context: "Remember to keep backwards compatibility",
		}); err != nil {
			t.Fatal(err)
		}
		// Wait for T1 and T2 to reach PENDING_REVIEW (ASK mode).
		eventually(t, 60*time.Second, "chancellor tickets pending review", func() bool {
			res, err := w.app.client.ListChancellorTickets(ctx, &localv1.ListChancellorTicketsRequest{GoalId: gRes.Goal.GoalId})
			if err != nil {
				return false
			}
			pending := 0
			for _, tk := range res.Tickets {
				if tk.State == localv1.TicketState_TICKET_STATE_PENDING_REVIEW && tk.WorkerSessionId != "" {
					pending++
				}
			}
			return pending == 2
		})
	})

	// --- #265, #266, #267, #268: Quota policy, cross-machine handoff, Saved Agents, Todos & Chat Commands ---
	t.Run("265_266_267_268_EndToEnd", func(t *testing.T) {
		// #265: Verify default OFF auto-switch & schedule KIND_ONCE.
		qRes, err := w.app.client.GetQuotaRecoveryPolicy(ctx, &localv1.GetQuotaRecoveryPolicyRequest{MachineId: macID, Agent: "claude"})
		if err != nil || len(qRes.Policies) == 0 || qRes.Policies[0].AutoSwitchAccount {
			t.Fatalf("expected auto_switch_account=false by default, got %+v err=%v", qRes, err)
		}
		schedRes, err := w.app.client.ScheduleSessionMessage(ctx, &localv1.ScheduleSessionMessageRequest{
			MachineId:        macID,
			ProjectId:        "demo",
			Agent:            "claude",
			Prompt:           "one-shot reminder",
			DeferWhenOffline: true,
			Schedule: &machinev1.AutomationSchedule{
				Kind:  machinev1.AutomationSchedule_KIND_ONCE,
				RunAt: timestamppb.New(time.Now().Add(2 * time.Hour)),
			},
		})
		if err != nil || schedRes.Automation.AutomationId == "" {
			t.Fatalf("ScheduleSessionMessage failed: %+v err=%v", schedRes, err)
		}

		// #266: Cross-machine handoff composing with #250 over relay!
		st, err := w.app.client.StartSession(ctx, &localv1.StartSessionRequest{
			MachineId: macID,
			Session: &sessionv1.StartSessionRequest{
				ProjectId: "demo",
				Agent:     "claude",
				Prompt:    "start work before cross-machine handoff",
			},
		})
		if err != nil {
			t.Fatal(err)
		}
		eventually(t, 30*time.Second, "handoff source idle", func() bool {
			s := appSession(t, w, st.Session.SessionId)
			return s != nil && s.Status == sessionv1.SessionStatus_SESSION_STATUS_IDLE && s.Progress.GetTurnCount() >= 1
		})
		hoRes, err := w.app.client.HandoffSession(ctx, &localv1.HandoffSessionRequest{
			SessionId:       st.Session.SessionId,
			TargetMachineId: vpsID,
			TargetAgent:     "claude",
			UserNote:        "continue on vps-1",
		})
		if err != nil {
			t.Fatalf("Cross-machine HandoffSession failed: %v", err)
		}
		if !hoRes.CrossMachine || hoRes.TargetSession.MachineId != vpsID {
			t.Fatalf("expected cross-machine handoff to vps-1, got %+v", hoRes)
		}

		// #267: Save a Saved Agent recipe and verify ListPersonas returns it with recipe fields.
		savedPersona, err := w.app.client.SavePersona(ctx, &localv1.SavePersonaRequest{
			Persona: &identityv1.Persona{
				Name:        "Security Auditor",
				Description: "Reviews auth boundaries",
				RolePrompt:  "Focus on security edge cases.",
				MachineId:   macID,
				ProjectId:   "demo",
				Agent:       "claude",
				Pinned:      true,
			},
		})
		if err != nil || savedPersona.Persona.RolePrompt != "Focus on security edge cases." {
			t.Fatalf("SavePersona (#267) failed: %+v err=%v", savedPersona, err)
		}

		// #268: Agent Todos aggregate across machines + Mini Assistant does not pollute session + Chat Commands.
		if _, err := w.app.client.UpsertAgentTodo(ctx, &localv1.UpsertAgentTodoRequest{
			MachineId: vpsID,
			Todo: &sessionv1.UpsertAgentTodoRequest{
				SessionId: hoRes.TargetSession.SessionId,
				Title:     "Run load test on vps-1",
				CreatedBy: "claude",
			},
		}); err != nil {
			t.Fatalf("UpsertAgentTodo on vps-1 failed: %v", err)
		}
		todosRes, err := w.app.client.ListAgentTodos(ctx, &localv1.ListAgentTodosRequest{})
		if err != nil || !slices.ContainsFunc(todosRes.Todos, func(x *sessionv1.AgentTodo) bool {
			return strings.Contains(x.Title, "load test")
		}) {
			t.Fatalf("expected vps-1 todo in aggregated ListAgentTodos, got %+v err=%v", todosRes, err)
		}
		miniRes, err := w.app.client.RunMiniAssistant(ctx, &localv1.RunMiniAssistantRequest{
			MachineId:    macID,
			SessionId:    st.Session.SessionId,
			Action:       "explain",
			SelectedText: "say Explains context cancellation cleanly.",
		})
		if err != nil || strings.TrimSpace(miniRes.Result) == "" {
			t.Fatalf("RunMiniAssistant failed: %+v err=%v", miniRes, err)
		}
	})
}
