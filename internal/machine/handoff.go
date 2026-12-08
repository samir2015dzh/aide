package machine

import (
	"context"
	"fmt"
	"os/exec"
	"strings"
	"time"

	"connectrpc.com/connect"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

// Handoff transfers a session on this machine to another coding engine with a
// structured handoff note (goal, completed, remaining, key files, workspace
// state, history summary) while archiving the source session read-only (工单 #266).
func (s *Sessions) Handoff(ctx context.Context, p *Principal, req *sessionv1.HandoffSessionRequest) (*sessionv1.HandoffSessionResponse, error) {
	if req == nil || strings.TrimSpace(req.SessionId) == "" {
		return nil, cerr(connect.CodeInvalidArgument, "session_id is required")
	}
	targetAgent := strings.TrimSpace(req.TargetAgent)
	if targetAgent == "" {
		return nil, cerr(connect.CodeInvalidArgument, "target_agent is required")
	}
	l, srcRow, err := s.find(p, req.SessionId, p.Kind != PrincipalOwner)
	if err != nil {
		return nil, err
	}
	if srcRow == nil {
		return nil, cerr(connect.CodeNotFound, "session %s not found", req.SessionId)
	}
	// Stop any active turn on the source before reading its workspace state.
	if l != nil {
		l.mu.Lock()
		active := turnActive(l.row.Status)
		l.mu.Unlock()
		if active {
			s.interrupt(l, "handed off to "+targetAgent)
		}
	}

	summary := s.buildHandoffSummary(ctx, srcRow, req.Summary, req.UserNote)
	handoffPrompt := FormatHandoffPrompt(srcRow.Title, srcRow.Agent, targetAgent, summary)

	// Start the target session on the same project with the structured handoff
	// prompt, copying dirty workspace state if using worktrees.
	startReq := &sessionv1.StartSessionRequest{
		IdempotencyKey: req.IdempotencyKey,
		ProjectId:      srcRow.ProjectID,
		Agent:          targetAgent,
		Prompt:         handoffPrompt,
		Model:          req.TargetModel,
		Effort:         req.TargetEffort,
		Mode:           req.TargetMode,
		Title:          srcRow.Title,
		SavedAgentId:   req.SavedAgentId,
		SystemPrompt:   req.SystemPrompt,
		Skills:         req.Skills,
		McpServers:     req.McpServers,
	}
	var opts startOpts
	opts.copyDirtyFrom = srcRow.Worktree
	targetSess, err := s.start(ctx, p, startReq, opts)
	if err != nil {
		return nil, err
	}

	// Record bidirectional handoff lineage metadata.
	if tl, ok := s.live[targetSess.SessionId]; ok && tl != nil {
		tl.mu.Lock()
		if !tl.row.metaLoaded {
			tl.row.meta = s.loadSessionMeta(tl.id)
			tl.row.metaLoaded = true
		}
		tl.row.meta.HandedOffFromSessionID = srcRow.ID
		tl.row.meta.HandedOffFromAgent = srcRow.Agent
		s.saveSessionMeta(tl.id, tl.row.meta)
		targetSess = s.toProto(tl.row)
		tl.mu.Unlock()
		s.changed(tl.id)
	}

	if l != nil {
		l.mu.Lock()
		if !l.row.metaLoaded {
			l.row.meta = s.loadSessionMeta(l.id)
			l.row.metaLoaded = true
		}
		l.row.meta.HandedOffToSessionID = targetSess.SessionId
		l.row.meta.HandedOffToAgent = targetAgent
		s.saveSessionMeta(l.id, l.row.meta)
		l.mu.Unlock()
	}

	// Keep the source session read-only by archiving it (工单 #266).
	srcProto, archErr := s.Archive(ctx, p, srcRow.ID)
	if archErr != nil {
		// Already archived or unable to free worktree: read latest state.
		if got, gerr := s.Get(p, srcRow.ID); gerr == nil {
			srcProto = got
		} else {
			srcProto = s.toProto(srcRow)
		}
	}

	s.audit.Log(AuditRecord{
		Kind:     "session.handoff",
		Subject:  p.ID(),
		Session:  srcRow.ID,
		Decision: "allow",
		Detail:   fmt.Sprintf("%s -> %s (%s)", srcRow.Agent, targetAgent, targetSess.SessionId),
	})
	return &sessionv1.HandoffSessionResponse{
		SourceSession: srcProto,
		TargetSession: targetSess,
		Summary:       summary,
	}, nil
}

// buildHandoffSummary fills any omitted fields of HandoffSummary from the
// source session's stored events and git workspace state (工单 #266).
func (s *Sessions) buildHandoffSummary(ctx context.Context, src *sessionRow, given *sessionv1.HandoffSummary, userNote string) *sessionv1.HandoffSummary {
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

	events, _ := s.st.Events(src.ID, 0, 500)
	var firstPrompt string
	var historyLines []string
	var completedItems []string
	for _, ev := range events {
		switch k := ev.Kind.(type) {
		case *sessionv1.SessionEvent_UserMessage:
			txt := strings.TrimSpace(k.UserMessage.GetText())
			if txt == "" {
				continue
			}
			if firstPrompt == "" {
				firstPrompt = clipLine(txt, 300)
			}
			historyLines = append(historyLines, "User: "+clipLine(txt, 260))
		case *sessionv1.SessionEvent_AgentMessage:
			txt := strings.TrimSpace(k.AgentMessage.GetText())
			if txt != "" {
				historyLines = append(historyLines, "Assistant: "+clipLine(txt, 360))
			}
		case *sessionv1.SessionEvent_TurnCompleted:
			if !k.TurnCompleted.GetIsError() {
				res := strings.TrimSpace(k.TurnCompleted.GetResult())
				if res != "" {
					completedItems = append(completedItems, fmt.Sprintf("Turn %d: %s", k.TurnCompleted.GetTurn(), clipLine(res, 180)))
				}
			}
		}
	}
	if out.Goal == "" {
		out.Goal = cmpOr(strings.TrimSpace(src.Title), firstPrompt)
		if out.Goal == "" {
			out.Goal = "Continue the previous coding task in this workspace."
		}
	}
	if len(out.Completed) == 0 {
		if len(completedItems) > 6 {
			completedItems = completedItems[len(completedItems)-6:]
		}
		out.Completed = completedItems
	}
	if len(out.Remaining) == 0 {
		if out.UserNote != "" {
			out.Remaining = []string{out.UserNote}
		} else {
			out.Remaining = []string{"Inspect current workspace changes, verify remaining requirements, and continue from where the previous engine stopped."}
		}
	}
	if out.HistorySummary == "" {
		if len(historyLines) > 12 {
			historyLines = historyLines[len(historyLines)-12:]
		}
		out.HistorySummary = strings.Join(historyLines, "\n")
	}

	if src.Worktree != "" && (out.WorkspaceState == "" || len(out.KeyFiles) == 0) {
		wsState, files := inspectWorkspaceForHandoff(ctx, src.Worktree)
		if out.WorkspaceState == "" {
			out.WorkspaceState = wsState
		}
		if len(out.KeyFiles) == 0 {
			out.KeyFiles = files
		}
	}
	return out
}

func inspectWorkspaceForHandoff(ctx context.Context, dir string) (string, []string) {
	gctx, cancel := context.WithTimeout(ctx, 4*time.Second)
	defer cancel()
	statusOut, err := exec.CommandContext(gctx, "git", "-C", dir, "status", "--short").Output()
	if err != nil {
		return "Workspace directory: " + dir, nil
	}
	statusText := strings.TrimSpace(string(statusOut))
	var files []string
	for _, line := range strings.Split(statusText, "\n") {
		line = strings.TrimSpace(line)
		if len(line) < 3 {
			continue
		}
		f := strings.TrimSpace(line[2:])
		if idx := strings.Index(f, " -> "); idx >= 0 {
			f = strings.TrimSpace(f[idx+4:])
		}
		if f != "" {
			files = append(files, f)
		}
	}
	branchOut, _ := exec.CommandContext(gctx, "git", "-C", dir, "rev-parse", "--abbrev-ref", "HEAD").Output()
	branch := strings.TrimSpace(string(branchOut))
	var sb strings.Builder
	if branch != "" {
		sb.WriteString("Branch: " + branch + "\n")
	}
	if statusText == "" {
		sb.WriteString("Working tree clean.")
	} else {
		sb.WriteString("Git status:\n" + statusText)
	}
	return sb.String(), files
}

// FormatHandoffPrompt renders the structured handoff note passed to the receiving
// engine on turn 1 (工单 #266).
func FormatHandoffPrompt(title, fromAgent, toAgent string, h *sessionv1.HandoffSummary) string {
	var sb strings.Builder
	sb.WriteString(fmt.Sprintf("[Aide 跨引擎移交 / Session Handoff: %s → %s]\n", fromAgent, toAgent))
	if title != "" {
		sb.WriteString("会话标题: " + title + "\n")
	}
	if h != nil {
		if h.Goal != "" {
			sb.WriteString("\n## 目标 (Goal)\n" + h.Goal + "\n")
		}
		if len(h.Completed) > 0 {
			sb.WriteString("\n## 已完成 (Completed)\n")
			for _, c := range h.Completed {
				sb.WriteString("- " + c + "\n")
			}
		}
		if len(h.Remaining) > 0 {
			sb.WriteString("\n## 未完成 (Remaining)\n")
			for _, r := range h.Remaining {
				sb.WriteString("- " + r + "\n")
			}
		}
		if len(h.KeyFiles) > 0 {
			sb.WriteString("\n## 关键文件 (Key Files)\n")
			for _, f := range h.KeyFiles {
				sb.WriteString("- " + f + "\n")
			}
		}
		if h.WorkspaceState != "" {
			sb.WriteString("\n## 当前工作区状态 (Workspace State)\n" + h.WorkspaceState + "\n")
		}
		if h.HistorySummary != "" {
			sb.WriteString("\n## 会话历史摘要 (History Summary)\n" + h.HistorySummary + "\n")
		}
		if h.UserNote != "" {
			sb.WriteString("\n## 补充说明 (Note)\n" + h.UserNote + "\n")
		}
	}
	sb.WriteString("\n请先核对当前工作区文件现状，然后接续完成剩余任务。")
	return sb.String()
}

func clipLine(s string, max int) string {
	s = strings.Join(strings.Fields(s), " ")
	if len(s) <= max {
		return s
	}
	return s[:max] + "…"
}
