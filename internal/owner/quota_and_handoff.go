package owner

import (
	"cmp"
	"context"
	"errors"
	"fmt"
	"io"
	"slices"
	"strings"
	"sync"

	"connectrpc.com/connect"
	"github.com/oklog/ulid/v2"

	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/machine"
	"github.com/samir2015dzh/aide/internal/peer"
	"github.com/samir2015dzh/aide/internal/reason"
)

// Quota exhaustion recovery & scheduled dispatch (工单 #265).

func (o *Owner) GetQuotaRecoveryPolicy(ctx context.Context, req *localv1.GetQuotaRecoveryPolicyRequest) (*machinev1.GetQuotaRecoveryPolicyResponse, error) {
	ask := &machinev1.GetQuotaRecoveryPolicyRequest{Agent: req.GetAgent()}
	return onDSHMachine(ctx, o, req.GetMachineId(),
		func(l *machine.Local) (*machinev1.GetQuotaRecoveryPolicyResponse, error) {
			return l.GetQuotaRecoveryPolicy(ask)
		},
		func(n *peer.Machine) (*machinev1.GetQuotaRecoveryPolicyResponse, error) {
			return n.Admin.GetQuotaRecoveryPolicy(ctx, ask)
		})
}

func (o *Owner) SetQuotaRecoveryPolicy(ctx context.Context, req *localv1.SetQuotaRecoveryPolicyRequest) (*machinev1.SetQuotaRecoveryPolicyResponse, error) {
	ask := &machinev1.SetQuotaRecoveryPolicyRequest{Policy: req.GetPolicy()}
	return onDSHMachine(ctx, o, req.GetMachineId(),
		func(l *machine.Local) (*machinev1.SetQuotaRecoveryPolicyResponse, error) {
			return l.SetQuotaRecoveryPolicy(ask)
		},
		func(n *peer.Machine) (*machinev1.SetQuotaRecoveryPolicyResponse, error) {
			return n.Admin.SetQuotaRecoveryPolicy(ctx, ask)
		})
}

func (o *Owner) ListAccountSwitchLog(ctx context.Context, req *localv1.ListAccountSwitchLogRequest) (*machinev1.ListAccountSwitchLogResponse, error) {
	ask := &machinev1.ListAccountSwitchLogRequest{Agent: req.GetAgent(), Limit: req.GetLimit()}
	return onDSHMachine(ctx, o, req.GetMachineId(),
		func(l *machine.Local) (*machinev1.ListAccountSwitchLogResponse, error) {
			return l.ListAccountSwitchLog(ask)
		},
		func(n *peer.Machine) (*machinev1.ListAccountSwitchLogResponse, error) {
			return n.Admin.ListAccountSwitchLog(ctx, ask)
		})
}

func (o *Owner) TriggerQuotaRecovery(ctx context.Context, req *localv1.TriggerQuotaRecoveryRequest) (*machinev1.TriggerQuotaRecoveryResponse, error) {
	mid := strings.TrimSpace(req.GetMachineId())
	if mid == "" && req.GetSessionId() != "" {
		if s, err := o.getSession(ctx, req.GetSessionId()); err == nil && s != nil {
			mid = s.MachineId
		}
	}
	ask := &machinev1.TriggerQuotaRecoveryRequest{
		SessionId:     req.GetSessionId(),
		Mode:          req.GetMode(),
		FallbackAgent: req.GetFallbackAgent(),
		TargetAccount: req.GetTargetAccount(),
	}
	return onDSHMachine(ctx, o, mid,
		func(l *machine.Local) (*machinev1.TriggerQuotaRecoveryResponse, error) {
			return l.TriggerQuotaRecovery(ctx, ask)
		},
		func(n *peer.Machine) (*machinev1.TriggerQuotaRecoveryResponse, error) {
			return n.Admin.TriggerQuotaRecovery(ctx, ask)
		})
}

// ScheduleSessionMessage creates a one-shot or recurring scheduled dispatch targeting
// either an existing session or a new session, with offline deferral support (工单 #265).
func (o *Owner) ScheduleSessionMessage(ctx context.Context, req *localv1.ScheduleSessionMessageRequest) (*machinev1.SaveAutomationResponse, error) {
	if req == nil || strings.TrimSpace(req.Prompt) == "" {
		return nil, connect.NewError(connect.CodeInvalidArgument, errors.New("prompt is required"))
	}
	mid := strings.TrimSpace(req.MachineId)
	projectID := strings.TrimSpace(req.ProjectId)
	agent := strings.TrimSpace(req.Agent)
	prompt := strings.TrimSpace(req.Prompt)
	model := ""
	effort := ""
	mode := ""

	if req.SavedAgentId != "" {
		sa, err := o.lookupSavedAgent(ctx, req.SavedAgentId)
		if err != nil {
			return nil, err
		}
		if mid == "" {
			mid = sa.MachineId
		}
		if projectID == "" {
			projectID = sa.ProjectId
		}
		if agent == "" {
			agent = sa.Agent
		}
		model, effort, mode = sa.Model, sa.Effort, sa.Mode
	}
	if req.SessionId != "" {
		if s, err := o.getSession(ctx, req.SessionId); err == nil && s != nil {
			if mid == "" {
				mid = s.MachineId
			}
			if projectID == "" {
				projectID = s.ProjectId
			}
			if agent == "" {
				agent = s.Agent
			}
		}
	}
	if mid == "" {
		return nil, connect.NewError(connect.CodeInvalidArgument, errors.New("machine_id is required"))
	}
	sched := req.Schedule
	if sched == nil {
		return nil, connect.NewError(connect.CodeInvalidArgument, errors.New("schedule is required"))
	}
	name := strings.TrimSpace(req.Name)
	if name == "" {
		name = "Scheduled: " + truncateStr(prompt, 40)
	}
	auto := &machinev1.Automation{
		Name:             name,
		ProjectId:        projectID,
		Agent:            agent,
		Model:            model,
		Effort:           effort,
		Mode:             mode,
		Prompt:           prompt,
		Schedule:         sched,
		Enabled:          true,
		TargetSessionId:  strings.TrimSpace(req.SessionId),
		DeferWhenOffline: req.DeferWhenOffline,
	}
	saved, err := onDSHMachine(ctx, o, mid,
		func(l *machine.Local) (*machinev1.Automation, error) {
			return l.SaveAutomation(auto)
		},
		func(n *peer.Machine) (*machinev1.Automation, error) {
			res, err := n.Admin.SaveAutomation(ctx, &machinev1.SaveAutomationRequest{Automation: auto})
			if err != nil {
				return nil, err
			}
			return res.Automation, nil
		})
	if err != nil {
		return nil, err
	}
	return &machinev1.SaveAutomationResponse{Automation: saved}, nil
}

// HandoffSession performs a structured cross-engine handoff (工单 #266).
// When target_machine_id is empty or equals the source machine, it runs locally on the
// source machine via SessionService.HandoffSession. When target_machine_id is a different
// machine, it composes with Continue On (#250) strictly over the relay, carrying the
// worktree snapshot + structured handoff summary to the target engine!
func (o *Owner) HandoffSession(ctx context.Context, req *localv1.HandoffSessionRequest) (*localv1.HandoffSessionResponse, error) {
	if req == nil || strings.TrimSpace(req.SessionId) == "" {
		return nil, connect.NewError(connect.CodeInvalidArgument, errors.New("session_id is required"))
	}
	targetAgent := strings.TrimSpace(req.TargetAgent)
	targetModel := strings.TrimSpace(req.TargetModel)
	targetEffort := strings.TrimSpace(req.TargetEffort)
	targetMode := strings.TrimSpace(req.TargetMode)
	targetMachine := strings.TrimSpace(req.TargetMachineId)
	var rolePrompt string
	var skills, mcpServers []string

	if req.SavedAgentId != "" {
		sa, err := o.lookupSavedAgent(ctx, req.SavedAgentId)
		if err != nil {
			return nil, err
		}
		if targetMachine == "" {
			targetMachine = sa.MachineId
		}
		if targetAgent == "" {
			targetAgent = sa.Agent
		}
		if targetModel == "" {
			targetModel = sa.Model
		}
		if targetEffort == "" {
			targetEffort = sa.Effort
		}
		if targetMode == "" {
			targetMode = sa.Mode
		}
		rolePrompt = sa.RolePrompt
		skills = sa.Skills
		mcpServers = sa.McpServers
	}
	if targetAgent == "" {
		return nil, connect.NewError(connect.CodeInvalidArgument, errors.New("target_agent is required"))
	}

	srcSess, err := o.getSession(ctx, req.SessionId)
	if err != nil {
		return nil, err
	}
	// Same-machine cross-engine handoff.
	if targetMachine == "" || targetMachine == srcSess.MachineId {
		ask := &sessionv1.HandoffSessionRequest{
			SessionId:      req.SessionId,
			TargetAgent:    targetAgent,
			TargetModel:    targetModel,
			TargetEffort:   targetEffort,
			TargetMode:     targetMode,
			UserNote:       req.UserNote,
			Summary:        req.Summary,
			IdempotencyKey: req.IdempotencyKey,
			SavedAgentId:   req.SavedAgentId,
			SystemPrompt:   rolePrompt,
			Skills:         skills,
			McpServers:     mcpServers,
		}
		var res *sessionv1.HandoffSessionResponse
		if l := o.localSession(req.SessionId); l != nil {
			res, err = l.HandoffSession(ctx, ask)
		} else {
			n, merr := o.sessionMachine(ctx, req.SessionId)
			if merr != nil {
				return nil, merr
			}
			res, err = n.Session.HandoffSession(ctx, ask)
		}
		if err != nil {
			return nil, err
		}
		if res.GetSourceSession() != nil {
			o.rep.sessionWritten(res.SourceSession.SessionId, res.SourceSession, false)
		}
		if res.GetTargetSession() != nil {
			o.rep.sessionWritten(res.TargetSession.SessionId, res.TargetSession, false)
		}
		return &localv1.HandoffSessionResponse{
			SourceSession: res.SourceSession,
			TargetSession: res.TargetSession,
			Summary:       res.Summary,
			CrossMachine:  false,
		}, nil
	}

	// Cross-machine + cross-engine handoff: compose with #250 Continue On over relay!
	summary := o.buildCrossMachineSummary(ctx, srcSess, req.Summary, req.UserNote)
	made, err := o.continueSessionWithHandoff(ctx, srcSess.SessionId, targetMachine, targetAgent, targetModel, summary)
	if err != nil {
		return nil, err
	}
	archivedSrc, _ := o.getSession(ctx, srcSess.SessionId)
	if archivedSrc == nil {
		archivedSrc = srcSess
	}
	return &localv1.HandoffSessionResponse{
		SourceSession: archivedSrc,
		TargetSession: made,
		Summary:       summary,
		CrossMachine:  true,
	}, nil
}

func (o *Owner) buildCrossMachineSummary(ctx context.Context, src *sessionv1.Session, given *sessionv1.HandoffSummary, userNote string) *sessionv1.HandoffSummary {
	out := &sessionv1.HandoffSummary{}
	if given != nil {
		out.Goal = strings.TrimSpace(given.Goal)
		out.Completed = append(out.Completed, given.Completed...)
		out.Remaining = append(out.Remaining, given.Remaining...)
		out.KeyFiles = append(out.KeyFiles, given.KeyFiles...)
		out.WorkspaceState = strings.TrimSpace(given.WorkspaceState)
		out.HistorySummary = strings.TrimSpace(given.HistorySummary)
		out.UserNote = strings.TrimSpace(given.UserNote)
	}
	if strings.TrimSpace(userNote) != "" {
		out.UserNote = strings.TrimSpace(userNote)
	}
	if out.Goal == "" {
		out.Goal = cmp.Or(src.Title, fmt.Sprintf("Continue session %s", src.SessionId))
	}
	if out.HistorySummary == "" {
		if evs, err := o.ListSessionEvents(ctx, &sessionv1.ListEventsRequest{SessionId: src.SessionId, Limit: 80}); err == nil {
			var lines []string
			for _, ev := range evs.GetEvents() {
				if u := ev.GetUserMessage(); u != nil && strings.TrimSpace(u.Text) != "" {
					lines = append(lines, "User: "+truncateStr(u.Text, 220))
				} else if a := ev.GetAgentMessage(); a != nil && strings.TrimSpace(a.Text) != "" {
					lines = append(lines, "Assistant: "+truncateStr(a.Text, 280))
				}
			}
			if len(lines) > 12 {
				lines = lines[len(lines)-12:]
			}
			out.HistorySummary = strings.Join(lines, "\n")
		}
	}
	return out
}

// continueSessionWithHandoff composes #250 Continue On with #266 target engine + handoff summary.
func (o *Owner) continueSessionWithHandoff(ctx context.Context, id, toMachine, targetAgent, targetModel string, summary *sessionv1.HandoffSummary) (*sessionv1.Session, error) {
	from, all, err := o.continueMachines(ctx, id)
	if err != nil {
		return nil, err
	}
	i := slices.IndexFunc(all, func(m *localv1.Machine) bool { return m.MachineId == toMachine || m.MachineName == toMachine })
	if i < 0 {
		return nil, connect.NewError(connect.CodeNotFound, fmt.Errorf("no machine %q", toMachine))
	}
	target := all[i]
	src, err := o.continueEnd(ctx, from.MachineId)
	if err != nil {
		return nil, err
	}
	dst, err := o.continueEnd(ctx, target.MachineId)
	if err != nil {
		return nil, err
	}
	check, err := src.prepare(ctx, &machinev1.PrepareContinueRequest{SessionId: id, CheckOnly: true})
	if err != nil {
		return nil, err
	}
	// Check target machine has targetAgent (not necessarily source's agent!).
	there, err := dst.check(ctx, &machinev1.CheckContinueRequest{Project: check.Project, Agent: targetAgent, Commits: check.Commits})
	if err != nil {
		return nil, err
	}
	cid := "c_" + strings.ToLower(ulid.Make().String())
	if _, err := src.prepare(ctx, &machinev1.PrepareContinueRequest{SessionId: id, ContinueId: cid, Interrupt: false}); err != nil {
		return nil, err
	}

	ctxCarry, cancelCarry := context.WithCancel(ctx)
	defer cancelCarry()
	chunks := make(chan *machinev1.ContinueChunk)
	var readErr error
	readDone := make(chan struct{})
	go func() {
		defer close(readDone)
		readErr = src.read(ctxCarry, &machinev1.ReadContinueBundleRequest{ContinueId: cid, Have: there.Have}, func(c *machinev1.ContinueChunk) error {
			select {
			case chunks <- c:
				return nil
			case <-ctxCarry.Done():
				return ctxCarry.Err()
			}
		})
		close(chunks)
	}()

	next := func() (*machinev1.ContinueChunk, error) {
		c, ok := <-chunks
		if !ok {
			<-readDone
			if readErr != nil {
				return nil, readErr
			}
			return nil, io.EOF
		}
		if h, ok := c.Kind.(*machinev1.ContinueChunk_Header); ok {
			h.Header.ProjectId = there.ProjectId
			h.Header.FromMachineName = from.MachineName
			h.Header.ToMachineName = target.MachineName
			h.Header.TargetAgent = targetAgent
			h.Header.TargetModel = targetModel
			h.Header.Handoff = summary
		}
		return c, nil
	}
	res, err := dst.receive(ctxCarry, next)
	cancelCarry()
	<-readDone
	if err != nil {
		_, _ = src.abort(context.WithoutCancel(ctx), &machinev1.AbortContinueRequest{ContinueId: cid})
		return nil, err
	}
	made := res.Session
	if dst.remote() && made != nil {
		o.rep.sessionWritten(made.SessionId, made, false)
	}
	p := pendingContinue{ID: cid, Session: id, From: from.MachineId, To: target.MachineId, ToSession: made.SessionId}
	if err := o.finishContinue(context.WithoutCancel(ctx), src, p); err != nil {
		o.addPendingContinue(p)
	}
	return made, nil
}

// ListCLISessions discovers bare Claude Code and Codex CLI sessions across machines (工单 #266).
func (o *Owner) ListCLISessions(ctx context.Context, req *localv1.ListCLISessionsRequest) (*localv1.ListCLISessionsResponse, error) {
	ask := &machinev1.ListCLISessionsRequest{Agent: req.GetAgent()}
	if mid := strings.TrimSpace(req.GetMachineId()); mid != "" {
		m, err := o.findMachine(ctx, mid)
		if err != nil {
			return nil, err
		}
		res, err := onDSHMachine(ctx, o, m.MachineId,
			func(l *machine.Local) (*machinev1.ListCLISessionsResponse, error) { return l.ListCLISessions(ask) },
			func(n *peer.Machine) (*machinev1.ListCLISessionsResponse, error) {
				return n.Admin.ListCLISessions(ctx, ask)
			})
		if err != nil {
			return &localv1.ListCLISessionsResponse{
				Unreachable: []*localv1.Unreachable{{MachineId: m.MachineId, MachineName: m.MachineName, Error: err.Error()}},
			}, nil
		}
		out := make([]*localv1.CLISessionEntry, 0, len(res.Sessions))
		for _, s := range res.Sessions {
			out = append(out, &localv1.CLISessionEntry{MachineId: m.MachineId, MachineName: m.MachineName, Session: s})
		}
		return &localv1.ListCLISessionsResponse{Sessions: out}, nil
	}

	machines, err := o.ListMachines(ctx)
	if err != nil {
		return nil, err
	}
	var mu sync.Mutex
	var out []*localv1.CLISessionEntry
	var unreach []*localv1.Unreachable
	var wg sync.WaitGroup
	for _, m := range machines {
		if !m.Online {
			continue
		}
		wg.Add(1)
		go func(m *localv1.Machine) {
			defer wg.Done()
			res, err := onDSHMachine(ctx, o, m.MachineId,
				func(l *machine.Local) (*machinev1.ListCLISessionsResponse, error) { return l.ListCLISessions(ask) },
				func(n *peer.Machine) (*machinev1.ListCLISessionsResponse, error) {
					return n.Admin.ListCLISessions(ctx, ask)
				})
			mu.Lock()
			defer mu.Unlock()
			if err != nil {
				unreach = append(unreach, &localv1.Unreachable{MachineId: m.MachineId, MachineName: m.MachineName, Error: err.Error()})
				return
			}
			for _, s := range res.Sessions {
				out = append(out, &localv1.CLISessionEntry{MachineId: m.MachineId, MachineName: m.MachineName, Session: s})
			}
		}(m)
	}
	wg.Wait()
	slices.SortFunc(out, func(a, b *localv1.CLISessionEntry) int {
		return b.Session.UpdatedAt.AsTime().Compare(a.Session.UpdatedAt.AsTime())
	})
	return &localv1.ListCLISessionsResponse{Sessions: out, Unreachable: unreach}, nil
}

// ImportCLISession imports a discovered terminal Claude Code or Codex CLI session into Aide (工单 #266).
func (o *Owner) ImportCLISession(ctx context.Context, req *localv1.ImportCLISessionRequest) (*localv1.ImportCLISessionResponse, error) {
	if req == nil || strings.TrimSpace(req.MachineId) == "" {
		return nil, connect.NewError(connect.CodeInvalidArgument, errors.New("machine_id is required"))
	}
	ask := &machinev1.ImportCLISessionRequest{
		Agent:          req.Agent,
		SessionId:      req.SessionId,
		ProjectId:      req.ProjectId,
		Prompt:         req.Prompt,
		IdempotencyKey: req.IdempotencyKey,
	}
	res, err := onDSHMachine(ctx, o, req.MachineId,
		func(l *machine.Local) (*machinev1.ImportCLISessionResponse, error) {
			return l.ImportCLISession(ctx, ask)
		},
		func(n *peer.Machine) (*machinev1.ImportCLISessionResponse, error) {
			return n.Admin.ImportCLISession(ctx, ask)
		})
	if err != nil {
		return nil, err
	}
	if res.GetSession() != nil {
		o.rep.sessionWritten(res.Session.SessionId, res.Session, false)
	}
	return &localv1.ImportCLISessionResponse{Session: res.Session, Existed: res.Existed}, nil
}

// ListMachineResources discovers installed skills & configured MCP servers on a machine
// for Saved Agents validation and picker UI (工单 #267).
func (o *Owner) ListMachineResources(ctx context.Context, machineID string) (*machinev1.ListMachineResourcesResponse, error) {
	if strings.TrimSpace(machineID) == "" {
		if l := o.local(); l != nil {
			return l.ListMachineResources(), nil
		}
		return nil, reason.New(connect.CodeInvalidArgument, "machine_id_required", "machine_id is required")
	}
	return onDSHMachine(ctx, o, machineID,
		func(l *machine.Local) (*machinev1.ListMachineResourcesResponse, error) {
			return l.ListMachineResources(), nil
		},
		func(n *peer.Machine) (*machinev1.ListMachineResourcesResponse, error) {
			return n.Admin.ListMachineResources(ctx, &machinev1.ListMachineResourcesRequest{})
		})
}

func truncateStr(s string, maxLen int) string {
	s = strings.TrimSpace(strings.ReplaceAll(s, "\n", " "))
	r := []rune(s)
	if len(r) <= maxLen {
		return s
	}
	return string(r[:maxLen]) + "…"
}
