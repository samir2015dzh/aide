package machine

import (
	"cmp"
	"context"
	"fmt"
	"slices"
	"strings"
	"time"

	"connectrpc.com/connect"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/reason"
)

const (
	// handoffSettle: how long a handoff waits for the source's turn, once
	// interrupted, to end and its files to be snapshotted.
	handoffSettle = time.Minute
	// handoffFiles: how many files the note to the next engine names.
	handoffFiles = 40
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
	// Stop any active turn on the source, and wait for its end: the turn's
	// last edits are in the session's files only then, and until then it
	// can't be archived.
	if l != nil {
		sctx, cancel := context.WithTimeout(ctx, handoffSettle)
		err := s.settleForContinue(sctx, l, true, "handed off to "+targetAgent)
		cancel()
		if err != nil {
			if ctx.Err() != nil {
				return nil, ctx.Err()
			}
			return nil, reason.New(connect.CodeFailedPrecondition, "turn_in_progress", fmt.Sprintf("session %s's turn has not stopped yet, so it was not handed off; try again in a moment", req.SessionId))
		}
		l.mu.Lock()
		srcRow = cloneRow(l.row)
		l.mu.Unlock()
	}
	if err := s.w.sync(writeOp{}); err != nil { // what is read below is stored
		return nil, err
	}

	from := s.handoffWorkspace(ctx, srcRow)
	summary := s.buildHandoffSummary(ctx, srcRow, from, req.Summary, req.UserNote)
	handoffPrompt := FormatHandoffPrompt(srcRow.Title, srcRow.Agent, targetAgent, summary)

	// Start the target session on the same project with the structured handoff
	// prompt, its files as the source left them.
	startReq := &sessionv1.StartSessionRequest{
		IdempotencyKey: req.IdempotencyKey,
		ProjectId:      srcRow.ProjectID,
		BaseRef:        from.baseRef,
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
	targetSess, err := s.start(ctx, p, startReq, startOpts{inPlaceDir: from.inPlaceDir, copyDirtyFrom: from.copyFrom})
	if err != nil {
		return nil, err
	}

	// Record bidirectional handoff lineage metadata.
	s.mu.Lock()
	tl := s.live[targetSess.SessionId]
	s.mu.Unlock()
	if tl != nil {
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

// handoffFrom is where a handoff's target goes on from.
type handoffFrom struct {
	// baseRef: the commit its worktree starts at, the source's last; "" is
	// the project's default.
	baseRef string
	// inPlaceDir: it works in this folder, the source's, instead.
	inPlaceDir string
	// copyFrom: a worktree holding changes no commit has, copied over.
	copyFrom string
	// state and files tell its engine what is there.
	state string
	files []string
}

// handoffWorkspace finds the source session's files. Every turn's edits are
// committed to the session's branch as it ends (Workspace.Snapshot), so a
// target started at the project's default base, with only the uncommitted
// ones copied, would have none of the work it takes over (工单 #313).
func (s *Sessions) handoffWorkspace(ctx context.Context, src *sessionRow) handoffFrom {
	proj, _ := s.st.Project(src.ProjectID)
	if proj == nil {
		return handoffFrom{} // the start says so
	}
	var from handoffFrom
	if src.Workspace == identityv1.Workspace_WORKSPACE_IN_PLACE || proj.InPlace() {
		if dir := cmp.Or(src.Worktree, proj.Path); dirExists(dir) {
			from.inPlaceDir = dir
			from.state = "The workspace is the folder the previous session worked in, as it left it: " + dir
			if open, err := uncommittedFiles(ctx, dir); err == nil {
				var sb strings.Builder
				sb.WriteString(from.state)
				listFiles(&sb, "Not committed in git", open)
				from.state, from.files = sb.String(), filePaths(open)
			}
		}
		return from
	}
	if s.ws.none {
		return from
	}
	dir := proj.Path
	var open []string // the uncommitted ones
	if src.Worktree != "" && dirExists(src.Worktree) {
		if head, err := resolveCommit(ctx, src.Worktree, "HEAD"); err == nil {
			dir, from.baseRef = src.Worktree, head
			// Clean, there is nothing to copy, and archiving the source
			// frees the worktree; with changes, archiving keeps it.
			if open, err = uncommittedFiles(ctx, dir); err != nil || len(open) > 0 {
				from.copyFrom = dir
			}
		}
	}
	if from.baseRef == "" { // archived, its worktree gone: the last turn's snapshot
		c, err := s.turnSnapshot(src.ID, src.BaseCommit, src.Progress.GetTurnCount())
		if err != nil || c == "" || !isCommit(ctx, proj.Path, c) {
			return from
		}
		from.baseRef = c
	}
	// Before its first turn BaseCommit may name a ref, or nothing.
	base := src.BaseCommit
	if base == "" || !isCommit(ctx, dir, base) {
		base = from.baseRef
	}
	committed, err := changedFiles(ctx, dir, base, from.baseRef)
	if err != nil {
		s.log.Warn("handoff: the source's changes not listed", "session", src.ID, "err", err)
	}
	var sb strings.Builder
	fmt.Fprintf(&sb, "The workspace starts with the previous session's files, from its last commit %s.", short(from.baseRef))
	if err == nil && len(committed)+len(open) == 0 {
		sb.WriteString("\nThat session changed no files.")
	}
	listFiles(&sb, "Changed by that session", committed)
	listFiles(&sb, "Not committed yet", open)
	from.state, from.files = sb.String(), filePaths(committed, open)
	return from
}

// changedFiles lists what differs between two commits, as "M path".
func changedFiles(ctx context.Context, dir, from, to string) ([]string, error) {
	out, err := git(ctx, dir, "diff", "--name-status", "--no-renames", "--no-ext-diff", "-z", from, to, "--")
	if err != nil {
		return nil, err
	}
	var files []string
	f := strings.Split(out, "\x00")
	for i := 0; i+1 < len(f); i += 2 {
		files = append(files, f[i]+" "+f[i+1])
	}
	return files, nil
}

// uncommittedFiles lists what git status says of dir, as "?? path".
func uncommittedFiles(ctx context.Context, dir string) ([]string, error) {
	out, err := git(ctx, dir, "status", "--porcelain=v1", "--no-renames", "-z", "--untracked-files=all", "--ignore-submodules=none")
	if err != nil {
		return nil, err
	}
	var files []string
	for e := range strings.SplitSeq(out, "\x00") {
		if len(e) > 3 {
			files = append(files, strings.TrimSpace(e[:2])+" "+e[3:])
		}
	}
	return files, nil
}

// listFiles writes files under title, the first handoffFiles of them.
func listFiles(sb *strings.Builder, title string, files []string) {
	if len(files) == 0 {
		return
	}
	fmt.Fprintf(sb, "\n%s (%d):\n%s", title, len(files), strings.Join(files[:min(len(files), handoffFiles)], "\n"))
	if n := len(files) - handoffFiles; n > 0 {
		fmt.Fprintf(sb, "\n… and %d more", n)
	}
}

// filePaths are the paths listed, each once, the first handoffFiles.
func filePaths(lists ...[]string) []string {
	var paths []string
	for _, f := range slices.Concat(lists...) {
		if _, p, _ := strings.Cut(f, " "); len(paths) < handoffFiles && !slices.Contains(paths, p) {
			paths = append(paths, p)
		}
	}
	return paths
}

// buildHandoffSummary fills any omitted fields of HandoffSummary from the
// source session's stored events and the files the target goes on from
// (工单 #266).
func (s *Sessions) buildHandoffSummary(ctx context.Context, src *sessionRow, from handoffFrom, given *sessionv1.HandoffSummary, userNote string) *sessionv1.HandoffSummary {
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

	events, _ := s.allEvents(src.ID)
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

	if out.WorkspaceState == "" {
		out.WorkspaceState = from.state
	}
	if len(out.KeyFiles) == 0 {
		out.KeyFiles = from.files
	}
	return out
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
