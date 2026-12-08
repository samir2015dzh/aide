package owner

import (
	"cmp"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"slices"
	"strings"
	"time"

	"connectrpc.com/connect"
	"github.com/oklog/ulid/v2"
	"google.golang.org/protobuf/proto"
	"google.golang.org/protobuf/types/known/timestamppb"

	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/reason"
	"github.com/samir2015dzh/aide/pkg/identity"
)

const (
	kChancellorConfig  = "chancellor_config_v1"
	kChancellorGoals   = "chancellor_goals_v1"
	kChancellorTickets = "chancellor_tickets_v1"
)

// Superagent / Chancellor ticket system (工单 #261).
// A coordinator Bot breaks goals into tickets dispatched to worker Bots across machines
// strictly over Aide's self-hosted relay and subject to #257 directional permissions,
// ask/auto mode, engine whitelist, and max concurrency.

func defaultChancellorConfig() *localv1.ChancellorConfig {
	return &localv1.ChancellorConfig{
		Mode:          localv1.ChancellorMode_CHANCELLOR_MODE_ASK,
		MaxConcurrent: 3,
		RoleTemplates: []*localv1.RoleTemplate{
			{Role: "captain", Label: "队长 / 协调者", PromptHint: "Break complex goals into crisp, testable tickets and coordinate workers."},
			{Role: "developer", Label: "开发者", PromptHint: "Implement the ticket cleanly with tests and summarize files changed."},
			{Role: "reviewer", Label: "审阅者", PromptHint: "Review diffs, run verification checks, and report blockers or APPROVED."},
		},
	}
}

func (o *Owner) loadChancellorConfigLocked() *localv1.ChancellorConfig {
	raw, err := o.st.get(kChancellorConfig)
	if err != nil || len(raw) == 0 {
		return defaultChancellorConfig()
	}
	cfg := &localv1.ChancellorConfig{}
	if proto.Unmarshal(raw, cfg) != nil {
		return defaultChancellorConfig()
	}
	if cfg.Mode == localv1.ChancellorMode_CHANCELLOR_MODE_UNSPECIFIED {
		cfg.Mode = localv1.ChancellorMode_CHANCELLOR_MODE_ASK
	}
	if cfg.MaxConcurrent == 0 {
		cfg.MaxConcurrent = 3
	}
	if len(cfg.RoleTemplates) == 0 {
		cfg.RoleTemplates = defaultChancellorConfig().RoleTemplates
	}
	return cfg
}

func (o *Owner) saveChancellorConfigLocked(cfg *localv1.ChancellorConfig) error {
	b, err := proto.Marshal(cfg)
	if err != nil {
		return err
	}
	return o.st.set(kChancellorConfig, b)
}

func (o *Owner) loadChancellorGoalsLocked() []*localv1.ChancellorGoal {
	raw, err := o.st.get(kChancellorGoals)
	if err != nil || len(raw) == 0 {
		return nil
	}
	var encoded [][]byte
	if json.Unmarshal(raw, &encoded) != nil {
		return nil
	}
	out := make([]*localv1.ChancellorGoal, 0, len(encoded))
	for _, b := range encoded {
		g := &localv1.ChancellorGoal{}
		if proto.Unmarshal(b, g) == nil && g.GoalId != "" {
			out = append(out, g)
		}
	}
	return out
}

func (o *Owner) saveChancellorGoalsLocked(list []*localv1.ChancellorGoal) error {
	encoded := make([][]byte, 0, len(list))
	for _, g := range list {
		b, err := proto.Marshal(g)
		if err != nil {
			return err
		}
		encoded = append(encoded, b)
	}
	raw, err := json.Marshal(encoded)
	if err != nil {
		return err
	}
	return o.st.set(kChancellorGoals, raw)
}

func (o *Owner) loadChancellorTicketsLocked() []*localv1.ChancellorTicket {
	raw, err := o.st.get(kChancellorTickets)
	if err != nil || len(raw) == 0 {
		return nil
	}
	var encoded [][]byte
	if json.Unmarshal(raw, &encoded) != nil {
		return nil
	}
	out := make([]*localv1.ChancellorTicket, 0, len(encoded))
	for _, b := range encoded {
		t := &localv1.ChancellorTicket{}
		if proto.Unmarshal(b, t) == nil && t.TicketId != "" {
			out = append(out, t)
		}
	}
	return out
}

func (o *Owner) saveChancellorTicketsLocked(list []*localv1.ChancellorTicket) error {
	encoded := make([][]byte, 0, len(list))
	for _, t := range list {
		b, err := proto.Marshal(t)
		if err != nil {
			return err
		}
		encoded = append(encoded, b)
	}
	raw, err := json.Marshal(encoded)
	if err != nil {
		return err
	}
	return o.st.set(kChancellorTickets, raw)
}

func (o *Owner) GetChancellor() (*localv1.GetChancellorResponse, error) {
	o.chMu.Lock()
	defer o.chMu.Unlock()
	cfg := o.loadChancellorConfigLocked()
	goals := o.loadChancellorGoalsLocked()
	tickets := o.loadChancellorTicketsLocked()
	slices.SortFunc(goals, func(a, b *localv1.ChancellorGoal) int {
		return b.CreatedAt.AsTime().Compare(a.CreatedAt.AsTime())
	})
	slices.SortFunc(tickets, func(a, b *localv1.ChancellorTicket) int {
		return b.CreatedAt.AsTime().Compare(a.CreatedAt.AsTime())
	})
	return &localv1.GetChancellorResponse{
		Config:  cfg,
		Goals:   goals,
		Tickets: tickets,
	}, nil
}

func (o *Owner) SaveChancellorConfig(ctx context.Context, req *localv1.SaveChancellorConfigRequest) (*localv1.ChancellorConfig, error) {
	if req == nil || req.Config == nil {
		return nil, connect.NewError(connect.CodeInvalidArgument, errors.New("config is required"))
	}
	cfg := proto.Clone(req.Config).(*localv1.ChancellorConfig)
	if cfg.Mode == localv1.ChancellorMode_CHANCELLOR_MODE_UNSPECIFIED {
		cfg.Mode = localv1.ChancellorMode_CHANCELLOR_MODE_ASK
	}
	if cfg.MaxConcurrent == 0 {
		cfg.MaxConcurrent = 3
	}
	if cfg.CoordinatorSavedAgentId != "" {
		if sa, err := o.lookupSavedAgent(ctx, cfg.CoordinatorSavedAgentId); err == nil && sa != nil {
			if cfg.CoordinatorMachineId == "" {
				cfg.CoordinatorMachineId = sa.MachineId
			}
			if cfg.CoordinatorAgent == "" {
				cfg.CoordinatorAgent = sa.Agent
			}
			if cfg.CoordinatorProjectId == "" {
				cfg.CoordinatorProjectId = sa.ProjectId
			}
		}
	}
	if cfg.CoordinatorBotKey == "" && cfg.CoordinatorMachineId != "" && cfg.CoordinatorAgent != "" {
		cfg.CoordinatorBotKey = "m:" + cfg.CoordinatorMachineId + "/" + cfg.CoordinatorAgent
	}
	if len(cfg.RoleTemplates) == 0 {
		cfg.RoleTemplates = defaultChancellorConfig().RoleTemplates
	}

	o.chMu.Lock()
	err := o.saveChancellorConfigLocked(cfg)
	o.chMu.Unlock()
	if err != nil {
		return nil, err
	}
	if cfg.Mode == localv1.ChancellorMode_CHANCELLOR_MODE_AUTO {
		o.dispatchChancellorTickets(ctx)
	}
	return cfg, nil
}

func (o *Owner) ListChancellorTickets(req *localv1.ListChancellorTicketsRequest) (*localv1.ListChancellorTicketsResponse, error) {
	o.chMu.Lock()
	all := o.loadChancellorTicketsLocked()
	o.chMu.Unlock()
	goalID := strings.TrimSpace(req.GetGoalId())
	var out []*localv1.ChancellorTicket
	for _, t := range all {
		if goalID != "" && t.GoalId != goalID {
			continue
		}
		out = append(out, t)
	}
	slices.SortFunc(out, func(a, b *localv1.ChancellorTicket) int {
		return b.CreatedAt.AsTime().Compare(a.CreatedAt.AsTime())
	})
	return &localv1.ListChancellorTicketsResponse{Tickets: out}, nil
}

func (o *Owner) StartChancellorGoal(ctx context.Context, req *localv1.StartChancellorGoalRequest) (*localv1.StartChancellorGoalResponse, error) {
	if req == nil || strings.TrimSpace(req.Brief) == "" {
		return nil, connect.NewError(connect.CodeInvalidArgument, errors.New("goal brief is required"))
	}
	now := timestamppb.Now()
	goal := &localv1.ChancellorGoal{
		GoalId:    "goal_" + strings.ToLower(ulid.Make().String()),
		Title:     cmp.Or(strings.TrimSpace(req.Title), truncateStr(req.Brief, 48)),
		Brief:     strings.TrimSpace(req.Brief),
		State:     "active",
		CreatedAt: now,
		UpdatedAt: now,
	}

	o.chMu.Lock()
	cfg := o.loadChancellorConfigLocked()
	goals := o.loadChancellorGoalsLocked()
	goals = append(goals, goal)
	if err := o.saveChancellorGoalsLocked(goals); err != nil {
		o.chMu.Unlock()
		return nil, err
	}
	o.chMu.Unlock()

	var created []*localv1.ChancellorTicket
	for _, tr := range req.InitialTickets {
		tReq := proto.Clone(tr).(*localv1.CreateChancellorTicketRequest)
		tReq.GoalId = goal.GoalId
		t, err := o.createChancellorTicketInternal(ctx, cfg, tReq, false)
		if err != nil {
			return nil, err
		}
		created = append(created, t)
	}

	// If no pre-seeded tickets were supplied and a coordinator bot is configured,
	// start a coordinator session to plan and split the goal into tickets.
	if len(created) == 0 && cfg.CoordinatorMachineId != "" && cfg.CoordinatorAgent != "" {
		planPrompt := fmt.Sprintf(
			"You are the Chancellor coordinator. Break the following goal into concrete, actionable tickets.\n"+
				"Respond with a JSON array inside ```chancellor-tickets ... ``` where each item has:\n"+
				`{"title": "...", "description": "...", "assignee_machine_id": "%s", "assignee_agent": "%s", "assignee_project_id": "%s", "depends_on": []}`+"\n\n"+
				"Goal: %s\nBrief:\n%s",
			cfg.CoordinatorMachineId, cfg.CoordinatorAgent, cfg.CoordinatorProjectId, goal.Title, goal.Brief)

		startReq := &sessionv1.StartSessionRequest{
			ProjectId:    cfg.CoordinatorProjectId,
			Agent:        cfg.CoordinatorAgent,
			Prompt:       planPrompt,
			SavedAgentId: cfg.CoordinatorSavedAgentId,
		}
		if cfg.CoordinatorSavedAgentId != "" {
			if sa, err := o.lookupSavedAgent(ctx, cfg.CoordinatorSavedAgentId); err == nil && sa != nil {
				startReq.Model = sa.Model
				startReq.SystemPrompt = sa.RolePrompt
				startReq.Skills = sa.Skills
				startReq.McpServers = sa.McpServers
			}
		}
		if sess, err := o.StartSession(ctx, cfg.CoordinatorMachineId, startReq); err == nil && sess != nil {
			o.chMu.Lock()
			allG := o.loadChancellorGoalsLocked()
			for i, g := range allG {
				if g.GoalId == goal.GoalId {
					g.CoordinatorSessionId = sess.SessionId
					g.UpdatedAt = timestamppb.Now()
					allG[i] = g
					goal = proto.Clone(g).(*localv1.ChancellorGoal)
					break
				}
			}
			_ = o.saveChancellorGoalsLocked(allG)
			o.chMu.Unlock()
			go o.watchCoordinatorPlan(goal.GoalId, sess.SessionId, cfg)
		}
	}

	if len(created) > 0 {
		o.dispatchChancellorTickets(ctx)
		// Reload ticket states after initial dispatch attempt.
		if listed, err := o.ListChancellorTickets(&localv1.ListChancellorTicketsRequest{GoalId: goal.GoalId}); err == nil {
			created = listed.Tickets
		}
	}
	o.kickScreens()
	return &localv1.StartChancellorGoalResponse{Goal: goal, Tickets: created}, nil
}

func (o *Owner) watchCoordinatorPlan(goalID, sessionID string, cfg *localv1.ChancellorConfig) {
	ctx, cancel := context.WithTimeout(context.Background(), 5*time.Minute)
	defer cancel()
	out, err, _ := o.waitForSessionTurn(ctx, sessionID, 0)
	if err != nil || strings.TrimSpace(out) == "" {
		return
	}
	block := extractTaggedBlock(out, "chancellor-tickets")
	if block == "" {
		block = extractJSONArray(out)
	}
	if block == "" {
		return
	}
	type plannedTicket struct {
		Title             string   `json:"title"`
		Description       string   `json:"description"`
		AssigneeMachineID string   `json:"assignee_machine_id"`
		AssigneeAgent     string   `json:"assignee_agent"`
		AssigneeProjectID string   `json:"assignee_project_id"`
		AssigneeSavedID   string   `json:"assignee_saved_agent_id"`
		DependsOn         []string `json:"depends_on"`
	}
	var planned []plannedTicket
	if json.Unmarshal([]byte(block), &planned) != nil || len(planned) == 0 {
		return
	}
	for _, pt := range planned {
		if strings.TrimSpace(pt.Title) == "" {
			continue
		}
		_, _ = o.createChancellorTicketInternal(ctx, cfg, &localv1.CreateChancellorTicketRequest{
			GoalId:               goalID,
			Title:                pt.Title,
			Description:          pt.Description,
			AssigneeMachineId:    cmp.Or(pt.AssigneeMachineID, cfg.CoordinatorMachineId),
			AssigneeAgent:        cmp.Or(pt.AssigneeAgent, cfg.CoordinatorAgent),
			AssigneeProjectId:    cmp.Or(pt.AssigneeProjectID, cfg.CoordinatorProjectId),
			AssigneeSavedAgentId: pt.AssigneeSavedID,
			DependsOn:            pt.DependsOn,
		}, false)
	}
	o.dispatchChancellorTickets(ctx)
	o.kickScreens()
}

func (o *Owner) CreateChancellorTicket(ctx context.Context, req *localv1.CreateChancellorTicketRequest) (*localv1.ChancellorTicket, error) {
	o.chMu.Lock()
	cfg := o.loadChancellorConfigLocked()
	o.chMu.Unlock()
	return o.createChancellorTicketInternal(ctx, cfg, req, true)
}

func (o *Owner) createChancellorTicketInternal(ctx context.Context, cfg *localv1.ChancellorConfig, req *localv1.CreateChancellorTicketRequest, dispatchNow bool) (*localv1.ChancellorTicket, error) {
	if req == nil || strings.TrimSpace(req.Title) == "" {
		return nil, connect.NewError(connect.CodeInvalidArgument, errors.New("ticket title is required"))
	}
	machineID := strings.TrimSpace(req.AssigneeMachineId)
	agent := strings.TrimSpace(req.AssigneeAgent)
	projectID := strings.TrimSpace(req.AssigneeProjectId)
	if req.AssigneeSavedAgentId != "" {
		sa, err := o.lookupSavedAgent(ctx, req.AssigneeSavedAgentId)
		if err != nil {
			return nil, err
		}
		if machineID == "" {
			machineID = sa.MachineId
		}
		if agent == "" {
			agent = sa.Agent
		}
		if projectID == "" {
			projectID = sa.ProjectId
		}
	}
	if len(cfg.AllowedEngines) > 0 && agent != "" && !slices.Contains(cfg.AllowedEngines, agent) {
		return nil, reason.New(connect.CodePermissionDenied, "chancellor_engine_disallowed",
			fmt.Sprintf("engine %q is not in Chancellor allowed_engines (%s)", agent, strings.Join(cfg.AllowedEngines, ", ")))
	}
	botKey := strings.TrimSpace(req.AssigneeBotKey)
	if botKey == "" && machineID != "" && agent != "" {
		botKey = "m:" + machineID + "/" + agent
	}
	now := timestamppb.Now()
	t := &localv1.ChancellorTicket{
		TicketId:             "tkt_" + strings.ToLower(ulid.Make().String()),
		GoalId:               strings.TrimSpace(req.GoalId),
		Title:                strings.TrimSpace(req.Title),
		Description:          strings.TrimSpace(req.Description),
		State:                localv1.TicketState_TICKET_STATE_QUEUED,
		Approved:             cfg.Mode == localv1.ChancellorMode_CHANCELLOR_MODE_AUTO,
		AssigneeBotKey:       botKey,
		AssigneeMachineId:    machineID,
		AssigneeAgent:        agent,
		AssigneeProjectId:    projectID,
		AssigneeSavedAgentId: strings.TrimSpace(req.AssigneeSavedAgentId),
		DependsOn:            req.DependsOn,
		CreatedAt:            now,
		UpdatedAt:            now,
	}

	o.chMu.Lock()
	all := o.loadChancellorTicketsLocked()
	all = append(all, t)
	err := o.saveChancellorTicketsLocked(all)
	o.chMu.Unlock()
	if err != nil {
		return nil, err
	}
	if dispatchNow {
		o.dispatchChancellorTickets(ctx)
		o.chMu.Lock()
		for _, cur := range o.loadChancellorTicketsLocked() {
			if cur.TicketId == t.TicketId {
				t = cur
				break
			}
		}
		o.chMu.Unlock()
	}
	o.kickScreens()
	return t, nil
}

// ApproveChancellorTicket approves a queued ticket under CHANCELLOR_MODE_ASK and triggers dispatch.
func (o *Owner) ApproveChancellorTicket(ctx context.Context, ticketID string) (*localv1.ChancellorTicket, error) {
	o.chMu.Lock()
	all := o.loadChancellorTicketsLocked()
	var found *localv1.ChancellorTicket
	for i, t := range all {
		if t.TicketId == ticketID {
			t.Approved = true
			t.UpdatedAt = timestamppb.Now()
			all[i] = t
			found = proto.Clone(t).(*localv1.ChancellorTicket)
			break
		}
	}
	if found != nil {
		_ = o.saveChancellorTicketsLocked(all)
	}
	o.chMu.Unlock()
	if found == nil {
		return nil, connect.NewError(connect.CodeNotFound, fmt.Errorf("ticket %q not found", ticketID))
	}
	o.dispatchChancellorTickets(ctx)
	o.chMu.Lock()
	for _, t := range o.loadChancellorTicketsLocked() {
		if t.TicketId == ticketID {
			found = proto.Clone(t).(*localv1.ChancellorTicket)
			break
		}
	}
	o.chMu.Unlock()
	o.kickScreens()
	return found, nil
}

// UpdateChancellorTicket handles owner control actions: pause, resume, cancel,
// approve_review, request_changes, set_waiting, complete (工单 #261).
func (o *Owner) UpdateChancellorTicket(ctx context.Context, req *localv1.UpdateChancellorTicketRequest) (*localv1.ChancellorTicket, error) {
	if req == nil || strings.TrimSpace(req.TicketId) == "" {
		return nil, connect.NewError(connect.CodeInvalidArgument, errors.New("ticket_id is required"))
	}
	action := strings.ToLower(strings.TrimSpace(req.Action))
	note := strings.TrimSpace(req.Note)

	o.chMu.Lock()
	all := o.loadChancellorTicketsLocked()
	var found *localv1.ChancellorTicket
	var workerSID string
	for i, t := range all {
		if t.TicketId != req.TicketId {
			continue
		}
		workerSID = t.WorkerSessionId
		switch action {
		case "pause":
			t.Paused = true
			if t.State == localv1.TicketState_TICKET_STATE_RUNNING {
				t.State = localv1.TicketState_TICKET_STATE_WAITING
				t.WaitReason = cmp.Or(note, "paused by owner")
			}
		case "resume":
			t.Paused = false
			t.WaitReason = ""
			if t.State == localv1.TicketState_TICKET_STATE_WAITING {
				if t.WorkerSessionId == "" {
					t.State = localv1.TicketState_TICKET_STATE_QUEUED
				} else {
					t.State = localv1.TicketState_TICKET_STATE_RUNNING
				}
			}
		case "cancel":
			t.Paused = false
			t.State = localv1.TicketState_TICKET_STATE_CANCELLED
			t.WaitReason = cmp.Or(note, "cancelled by owner")
		case "approve_review", "complete":
			t.Paused = false
			t.State = localv1.TicketState_TICKET_STATE_DONE
			t.WaitReason = ""
			if note != "" {
				t.ResultSummary = note
			}
		case "request_changes":
			t.Paused = false
			t.State = localv1.TicketState_TICKET_STATE_RUNNING
			t.WaitReason = ""
		case "set_waiting":
			t.State = localv1.TicketState_TICKET_STATE_WAITING
			t.WaitReason = note
		default:
			o.chMu.Unlock()
			return nil, connect.NewError(connect.CodeInvalidArgument, fmt.Errorf("unknown ticket action %q", action))
		}
		t.UpdatedAt = timestamppb.Now()
		all[i] = t
		found = proto.Clone(t).(*localv1.ChancellorTicket)
		break
	}
	if found != nil {
		_ = o.saveChancellorTicketsLocked(all)
	}
	o.chMu.Unlock()
	if found == nil {
		return nil, connect.NewError(connect.CodeNotFound, fmt.Errorf("ticket %q not found", req.TicketId))
	}

	switch action {
	case "pause", "cancel":
		if workerSID != "" {
			_, _ = o.InterruptSession(ctx, workerSID)
		}
	case "resume":
		if workerSID != "" {
			msg := cmp.Or(note, "Owner resumed this ticket. Continue from where you left off.")
			beforeTurns := uint32(0)
			if cur, err := o.getSession(ctx, workerSID); err == nil && cur != nil {
				beforeTurns = cur.GetProgress().GetTurnCount()
			}
			if _, err := o.SendMessage(ctx, workerSID, msg, nil); err == nil {
				go o.monitorChancellorWorker(found.TicketId, workerSID, beforeTurns)
			}
		} else {
			o.dispatchChancellorTickets(ctx)
		}
	case "request_changes":
		if workerSID != "" {
			msg := cmp.Or(note, "Owner requested changes on this ticket. Please address the feedback.")
			beforeTurns := uint32(0)
			if cur, err := o.getSession(ctx, workerSID); err == nil && cur != nil {
				beforeTurns = cur.GetProgress().GetTurnCount()
			}
			if _, err := o.SendMessage(ctx, workerSID, msg, nil); err == nil {
				go o.monitorChancellorWorker(found.TicketId, workerSID, beforeTurns)
			}
		}
	case "approve_review", "complete":
		o.dispatchChancellorTickets(ctx)
	}
	o.kickScreens()
	return found, nil
}

// InjectChancellorContext injects additional owner context into a goal and forwards it
// immediately to the coordinator and all active worker sessions (工单 #261).
func (o *Owner) InjectChancellorContext(ctx context.Context, req *localv1.InjectChancellorContextRequest) (*localv1.ChancellorGoal, error) {
	if req == nil || strings.TrimSpace(req.GoalId) == "" || strings.TrimSpace(req.Context) == "" {
		return nil, connect.NewError(connect.CodeInvalidArgument, errors.New("goal_id and context are required"))
	}
	note := strings.TrimSpace(req.Context)

	o.chMu.Lock()
	goals := o.loadChancellorGoalsLocked()
	var found *localv1.ChancellorGoal
	for i, g := range goals {
		if g.GoalId == req.GoalId {
			g.ExtraContext = append(g.ExtraContext, note)
			g.UpdatedAt = timestamppb.Now()
			goals[i] = g
			found = proto.Clone(g).(*localv1.ChancellorGoal)
			break
		}
	}
	var targetSessions []string
	if found != nil {
		_ = o.saveChancellorGoalsLocked(goals)
		if found.CoordinatorSessionId != "" {
			targetSessions = append(targetSessions, found.CoordinatorSessionId)
		}
		for _, t := range o.loadChancellorTicketsLocked() {
			if t.GoalId == req.GoalId && t.WorkerSessionId != "" &&
				(t.State == localv1.TicketState_TICKET_STATE_RUNNING || t.State == localv1.TicketState_TICKET_STATE_WAITING) {
				targetSessions = append(targetSessions, t.WorkerSessionId)
			}
		}
	}
	o.chMu.Unlock()

	if found == nil {
		return nil, connect.NewError(connect.CodeNotFound, fmt.Errorf("goal %q not found", req.GoalId))
	}
	msg := "[Chancellor Owner Context Update]\n" + note
	for _, sid := range targetSessions {
		_, _ = o.SendMessage(ctx, sid, msg, nil)
	}
	o.kickScreens()
	return found, nil
}

// dispatchChancellorTickets launches eligible queued tickets respecting mode (ASK/AUTO),
// allowed_engines whitelist, max_concurrent limit, dependencies, and #257 bot permissions.
func (o *Owner) dispatchChancellorTickets(ctx context.Context) {
	o.chMu.Lock()
	cfg := o.loadChancellorConfigLocked()
	all := o.loadChancellorTicketsLocked()
	goals := o.loadChancellorGoalsLocked()
	goalByID := map[string]*localv1.ChancellorGoal{}
	for _, g := range goals {
		goalByID[g.GoalId] = g
	}
	doneByID := map[string]bool{}
	running := uint32(0)
	for _, t := range all {
		if t.State == localv1.TicketState_TICKET_STATE_DONE {
			doneByID[t.TicketId] = true
		}
		if t.State == localv1.TicketState_TICKET_STATE_RUNNING {
			running++
		}
	}

	var toLaunch []*localv1.ChancellorTicket
	changed := false
	pol := o.loadBotDirections(ctx)
	coordKey := cfg.CoordinatorBotKey

	for i, t := range all {
		if t.State != localv1.TicketState_TICKET_STATE_QUEUED || t.Paused {
			continue
		}
		// Enforce ASK mode: never dispatch unapproved tickets!
		if cfg.Mode == localv1.ChancellorMode_CHANCELLOR_MODE_ASK && !t.Approved {
			continue
		}
		// Enforce concurrency cap.
		if cfg.MaxConcurrent > 0 && running >= cfg.MaxConcurrent {
			break
		}
		// Enforce dependency ordering.
		depsMet := true
		for _, dep := range t.DependsOn {
			if !doneByID[dep] {
				depsMet = false
				break
			}
		}
		if !depsMet {
			continue
		}
		// Enforce engine whitelist.
		if len(cfg.AllowedEngines) > 0 && t.AssigneeAgent != "" && !slices.Contains(cfg.AllowedEngines, t.AssigneeAgent) {
			t.State = localv1.TicketState_TICKET_STATE_WAITING
			t.WaitReason = fmt.Sprintf("engine %q not in allowed_engines", t.AssigneeAgent)
			t.UpdatedAt = timestamppb.Now()
			all[i] = t
			changed = true
			continue
		}
		// Enforce #257 directional permission between coordinator and worker bot.
		if coordKey != "" && t.AssigneeBotKey != "" && !identity.IsBotDirectionAllowed(pol, coordKey, t.AssigneeBotKey) {
			t.State = localv1.TicketState_TICKET_STATE_WAITING
			t.WaitReason = fmt.Sprintf("direction_disabled: %s -> %s", coordKey, t.AssigneeBotKey)
			t.UpdatedAt = timestamppb.Now()
			all[i] = t
			changed = true
			continue
		}
		if t.AssigneeMachineId == "" || t.AssigneeAgent == "" {
			continue
		}
		t.State = localv1.TicketState_TICKET_STATE_RUNNING
		t.WaitReason = ""
		t.Error = ""
		t.UpdatedAt = timestamppb.Now()
		all[i] = t
		running++
		changed = true
		toLaunch = append(toLaunch, proto.Clone(t).(*localv1.ChancellorTicket))
	}
	if changed {
		_ = o.saveChancellorTicketsLocked(all)
	}
	o.chMu.Unlock()

	for _, t := range toLaunch {
		goal := goalByID[t.GoalId]
		go o.launchChancellorWorker(t, goal)
	}
}

func (o *Owner) launchChancellorWorker(t *localv1.ChancellorTicket, goal *localv1.ChancellorGoal) {
	ctx := context.Background()
	var b strings.Builder
	b.WriteString(fmt.Sprintf("[Chancellor Ticket %s] %s\n\n", t.TicketId, t.Title))
	if goal != nil {
		b.WriteString(fmt.Sprintf("Goal: %s\n", goal.Title))
		if len(goal.ExtraContext) > 0 {
			b.WriteString("Additional owner context:\n")
			for _, c := range goal.ExtraContext {
				b.WriteString("- " + c + "\n")
			}
			b.WriteString("\n")
		}
	}
	b.WriteString(t.Description)

	startReq := &sessionv1.StartSessionRequest{
		ProjectId:    t.AssigneeProjectId,
		Agent:        t.AssigneeAgent,
		Prompt:       b.String(),
		SavedAgentId: t.AssigneeSavedAgentId,
	}
	if t.AssigneeSavedAgentId != "" {
		if sa, err := o.lookupSavedAgent(ctx, t.AssigneeSavedAgentId); err == nil && sa != nil {
			startReq.Model = sa.Model
			startReq.Effort = sa.Effort
			startReq.Mode = sa.Mode
			startReq.SystemPrompt = sa.RolePrompt
			startReq.Skills = sa.Skills
			startReq.McpServers = sa.McpServers
		}
	}
	sess, err := o.StartSession(ctx, t.AssigneeMachineId, startReq)
	if err != nil {
		o.chMu.Lock()
		all := o.loadChancellorTicketsLocked()
		for i, cur := range all {
			if cur.TicketId == t.TicketId {
				cur.State = localv1.TicketState_TICKET_STATE_WAITING
				cur.WaitReason = "dispatch failed"
				cur.Error = err.Error()
				cur.UpdatedAt = timestamppb.Now()
				all[i] = cur
				break
			}
		}
		_ = o.saveChancellorTicketsLocked(all)
		o.chMu.Unlock()
		o.kickScreens()
		return
	}

	o.chMu.Lock()
	all := o.loadChancellorTicketsLocked()
	for i, cur := range all {
		if cur.TicketId == t.TicketId {
			cur.WorkerSessionId = sess.SessionId
			cur.UpdatedAt = timestamppb.Now()
			all[i] = cur
			break
		}
	}
	_ = o.saveChancellorTicketsLocked(all)
	o.chMu.Unlock()
	o.kickScreens()

	o.monitorChancellorWorker(t.TicketId, sess.SessionId, 0)
}

func (o *Owner) monitorChancellorWorker(ticketID, sessionID string, minTurns uint32) {
	ctx, cancel := context.WithTimeout(context.Background(), 30*time.Minute)
	defer cancel()
	out, err, disc := o.waitForSessionTurn(ctx, sessionID, minTurns)

	o.chMu.Lock()
	cfg := o.loadChancellorConfigLocked()
	all := o.loadChancellorTicketsLocked()
	triggerNext := false
	for i, cur := range all {
		if cur.TicketId != ticketID {
			continue
		}
		// Do not overwrite terminal owner decisions (pause/cancel/done).
		if cur.State == localv1.TicketState_TICKET_STATE_CANCELLED ||
			cur.State == localv1.TicketState_TICKET_STATE_DONE || cur.Paused {
			break
		}
		if err != nil {
			cur.State = localv1.TicketState_TICKET_STATE_WAITING
			if disc {
				cur.WaitReason = "worker machine disconnected"
			} else {
				cur.WaitReason = "worker turn failed"
			}
			cur.Error = err.Error()
		} else {
			cur.ResultSummary = truncateStr(out, 1200)
			if cfg.Mode == localv1.ChancellorMode_CHANCELLOR_MODE_ASK {
				cur.State = localv1.TicketState_TICKET_STATE_PENDING_REVIEW
			} else {
				cur.State = localv1.TicketState_TICKET_STATE_DONE
				triggerNext = true
			}
		}
		cur.UpdatedAt = timestamppb.Now()
		all[i] = cur
		break
	}
	_ = o.saveChancellorTicketsLocked(all)
	o.chMu.Unlock()
	o.kickScreens()

	if triggerNext {
		o.dispatchChancellorTickets(context.Background())
	}
}

func extractTaggedBlock(s, tag string) string {
	marker := "```" + tag
	i := strings.Index(s, marker)
	if i < 0 {
		return ""
	}
	rest := s[i+len(marker):]
	j := strings.Index(rest, "```")
	if j < 0 {
		return ""
	}
	return strings.TrimSpace(rest[:j])
}

func extractJSONArray(s string) string {
	i := strings.Index(s, "[")
	j := strings.LastIndex(s, "]")
	if i >= 0 && j > i {
		return strings.TrimSpace(s[i : j+1])
	}
	return ""
}
