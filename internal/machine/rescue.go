package machine

import (
	"cmp"
	"context"
	"encoding/json"
	"fmt"
	"slices"
	"strings"
	"time"

	"connectrpc.com/connect"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/agyapp"
	"github.com/samir2015dzh/aide/internal/provider"
	"github.com/samir2015dzh/aide/internal/reason"
)

const (
	// MaxRescueBriefBytes bounds the reconstructed rescue brief prepended to
	// turn 1 of a rescued session (工单 #211).
	MaxRescueBriefBytes = 5800

	DefaultRescuePrompt = "Continue the interrupted task from the recovered state above without repeating completed edits."
)

// Rescue recovers an interrupted, crashed, or provider-broken session into a
// new session carrying reconstructed context, completed outputs, and workspace
// changes while leaving the original session untouched (工单 #211).
func (s *Sessions) Rescue(ctx context.Context, p *Principal, req *sessionv1.RescueSessionRequest) (*sessionv1.Session, error) {
	origID := strings.TrimSpace(req.GetSessionId())
	l, r, err := s.find(p, origID, p.Kind != PrincipalOwner)
	if err != nil {
		return nil, err
	}
	if req.IdempotencyKey != "" {
		if prev, err := s.st.Idempotent(p.ID(), req.IdempotencyKey); err != nil {
			return nil, err
		} else if prev != "" {
			return s.Get(p, prev)
		}
	}
	proj, err := s.st.Project(r.ProjectID)
	if err != nil || proj == nil {
		return nil, reason.New(connect.CodeFailedPrecondition, "project_gone", fmt.Sprintf("project %q no longer exists", r.ProjectID), "project", r.ProjectID)
	}
	if err := s.w.sync(writeOp{}); err != nil {
		return nil, err
	}

	var (
		origRow  *sessionRow
		origMeta sessionMeta
	)
	if l != nil {
		l.mu.Lock()
		if !l.row.metaLoaded {
			l.row.meta = s.loadSessionMeta(origID)
			l.row.metaLoaded = true
		}
		origRow = snapshotRow(l.row)
		origMeta = l.row.meta
		l.mu.Unlock()
	} else {
		origRow = r
		origMeta = s.metaOfRow(r)
	}

	evs, err := s.allEvents(origID)
	if err != nil {
		return nil, err
	}

	// Determine workspace setup without altering origRow or its worktree.
	opts := startOpts{
		hasMeta: true,
		meta: sessionMeta{
			RescuedFromSessionID: origID,
			AcpAutoAllow:         origMeta.AcpAutoAllow,
			AutoWarmup:           origMeta.AutoWarmup,
		},
	}
	var inspectDir string
	baseRef := ""
	if origRow.Workspace == identityv1.Workspace_WORKSPACE_IN_PLACE || proj.InPlace() {
		inspectDir = cmp.Or(origRow.Worktree, proj.Path)
		opts.inPlaceDir = inspectDir
	} else if !s.ws.none {
		if origRow.Worktree != "" && dirExists(origRow.Worktree) {
			inspectDir = origRow.Worktree
			if head, herr := resolveCommit(ctx, origRow.Worktree, "HEAD"); herr == nil && len(head) == 40 {
				baseRef = head
			}
			opts.copyDirtyFrom = origRow.Worktree
		}
		if baseRef == "" {
			done := origRow.Progress.GetTurnCount()
			if commit, cerr := s.turnSnapshot(origID, origRow.BaseCommit, done); cerr == nil && len(commit) == 40 && isCommit(ctx, proj.Path, commit) {
				baseRef = commit
			} else {
				baseRef = proj.DefaultBaseRef
			}
			if inspectDir == "" {
				inspectDir = proj.Path
			}
		}
	}

	folders := s.agyFoldersFor(origRow.Account)
	brief, rescuedEv := buildRescuePackage(ctx, origRow, evs, folders, inspectDir, proj.Path)
	opts.notice = brief
	opts.rescuedEvent = rescuedEv

	promptText := strings.TrimSpace(req.GetPrompt())
	if promptText == "" {
		promptText = DefaultRescuePrompt
	}
	model := cmp.Or(strings.TrimSpace(req.GetModel()), origRow.Model)
	title := strings.TrimSpace(req.GetTitle())
	if title == "" {
		title = origRow.Title
	}
	autoAllow := origMeta.AcpAutoAllow
	if autoAllow == "" {
		autoAllow = "off"
	}

	start := &sessionv1.StartSessionRequest{
		IdempotencyKey: req.GetIdempotencyKey(),
		ProjectId:      origRow.ProjectID,
		Agent:          origRow.Agent,
		Prompt:         promptText,
		Title:          title,
		BaseRef:        baseRef,
		Model:          model,
		Effort:         origRow.Effort,
		Mode:           origRow.Mode,
		AcpAutoAllow:   autoAllow,
		AutoWarmup:     origMeta.AutoWarmup,
	}
	if opts.inPlaceDir != "" {
		start.BaseRef = ""
	}
	if origRow.QuestionTimeout >= 0 {
		t := uint32(origRow.QuestionTimeout)
		start.QuestionTimeoutSeconds = &t
	}

	ss, err := s.start(ctx, p, start, opts)
	if err != nil {
		return nil, err
	}
	s.audit.Log(AuditRecord{
		Kind:     "session.rescue",
		Subject:  p.ID(),
		Session:  ss.SessionId,
		Action:   origRow.Agent + " " + origRow.ProjectID,
		Decision: "allow",
		Detail:   fmt.Sprintf("from=%s recovered_turns=%d", origID, rescuedEv.GetRecoveredTurns()),
	})
	return ss, nil
}

func buildRescuePackage(
	ctx context.Context,
	orig *sessionRow,
	evs []*sessionv1.SessionEvent,
	agyFolders []string,
	inspectDir string,
	projPath string,
) (string, *sessionv1.SessionRescued) {
	var (
		initialPrompt   string
		recentUser      []string
		conclusions     []string
		toolSummaries   []string
		modifiedFiles   []string
		recoveredItems  []string
		missingItems    []string
		lastTool        string
		lastFailure     string
		recoveredTurns  uint32
		startedTurns    uint32
		completedTurns  uint32
		interruptedTurn bool
	)

	addModified := func(p string) {
		p = strings.TrimSpace(p)
		if p == "" || slices.Contains(modifiedFiles, p) || len(modifiedFiles) >= 40 {
			return
		}
		modifiedFiles = append(modifiedFiles, p)
	}

	for _, ev := range evs {
		if ev == nil {
			continue
		}
		switch k := ev.Kind.(type) {
		case *sessionv1.SessionEvent_TurnStarted:
			startedTurns++
		case *sessionv1.SessionEvent_UserMessage:
			txt := oneLineExcerpt(provider.Redact(k.UserMessage.GetText()), 360)
			if txt != "" {
				if initialPrompt == "" {
					initialPrompt = txt
				}
				recentUser = append(recentUser, txt)
				if len(recentUser) > 4 {
					recentUser = recentUser[len(recentUser)-4:]
				}
			}
		case *sessionv1.SessionEvent_ToolCall:
			tc := k.ToolCall
			if tc == nil {
				continue
			}
			desc := strings.TrimSpace(tc.GetName())
			if sum := oneLineExcerpt(provider.Redact(tc.GetSummary()), 90); sum != "" {
				desc += ": " + sum
			}
			if desc != "" {
				lastTool = desc
				toolSummaries = append(toolSummaries, desc)
				if len(toolSummaries) > 8 {
					toolSummaries = toolSummaries[len(toolSummaries)-8:]
				}
			}
			if tc.GetKind() == "edit" && tc.GetDecision() != "deny" {
				for _, part := range strings.Split(tc.GetSummary(), ",") {
					cand := strings.TrimSpace(part)
					if cand != "" && !strings.ContainsAny(cand, " \t\n") {
						addModified(cand)
					}
				}
			}
		case *sessionv1.SessionEvent_AgentMessage:
			if txt := oneLineExcerpt(provider.Redact(k.AgentMessage.GetText()), 360); txt != "" {
				conclusions = append(conclusions, txt)
				if len(conclusions) > 4 {
					conclusions = conclusions[len(conclusions)-4:]
				}
			}
		case *sessionv1.SessionEvent_Error:
			if msg := oneLineExcerpt(provider.Redact(k.Error.GetMessage()), 280); msg != "" {
				lastFailure = msg
			}
		case *sessionv1.SessionEvent_TurnCompleted:
			tc := k.TurnCompleted
			if tc == nil {
				continue
			}
			completedTurns++
			if !tc.GetIsError() {
				recoveredTurns++
				if res := oneLineExcerpt(provider.Redact(tc.GetResult()), 360); res != "" {
					conclusions = append(conclusions, fmt.Sprintf("Turn %d: %s", tc.GetTurn(), res))
					if len(conclusions) > 4 {
						conclusions = conclusions[len(conclusions)-4:]
					}
				}
			} else {
				interruptedTurn = true
				if f := tc.GetFailure(); f != nil && f.GetMessage() != "" {
					lastFailure = oneLineExcerpt(provider.Redact(f.GetMessage()), 280)
				} else if tc.GetResult() != "" {
					lastFailure = oneLineExcerpt(provider.Redact(tc.GetResult()), 280)
				}
			}
		}
	}

	if lastFailure == "" && orig.Error != "" {
		lastFailure = oneLineExcerpt(provider.Redact(orig.Error), 280)
	}
	if lastFailure == "" && orig.Progress.GetLastFailure().GetMessage() != "" {
		lastFailure = oneLineExcerpt(provider.Redact(orig.Progress.GetLastFailure().GetMessage()), 280)
	}
	if startedTurns > completedTurns || orig.Status == sessionv1.SessionStatus_SESSION_STATUS_CRASHED || turnActive(orig.Status) {
		interruptedTurn = true
	}
	if len(evs) > 0 {
		recoveredItems = append(recoveredItems, "session event timeline")
	} else {
		missingItems = append(missingItems, "session event timeline was empty")
	}
	if interruptedTurn {
		missingItems = append(missingItems, "unstreamed mid-turn model thoughts/output from interrupted turn")
	}

	// Local Antigravity archive & brain artifacts (#207).
	var archiveSummary string
	var brainSnippets []string
	ref := strings.TrimSpace(orig.ProviderRef)
	if orig.Agent == "antigravity" {
		if ref == "" {
			missingItems = append(missingItems, "provider conversation reference unavailable; local archive not linked")
		} else {
			if agySess, agyEvs, _, err := agyapp.ReadFolders(agyFolders, ref, time.Now()); err == nil && agySess != nil {
				recoveredItems = append(recoveredItems, "local Antigravity conversation archive")
				archiveSummary = fmt.Sprintf("model=%s turns=%d tools=%d",
					cmp.Or(agySess.GetModel(), "unknown"), agySess.GetTurns(), agySess.GetToolCalls())
				if len(conclusions) == 0 && len(agyEvs) > 0 {
					for i := len(agyEvs) - 1; i >= 0 && len(conclusions) < 2; i-- {
						if am := agyEvs[i].GetAgentMessage(); am != nil {
							if txt := oneLineExcerpt(provider.Redact(am.GetText()), 300); txt != "" {
								conclusions = append([]string{txt}, conclusions...)
							}
						}
					}
				}
			} else {
				missingItems = append(missingItems, "local Antigravity conversation archive not found on disk")
			}

			var taskMd, planMd, walkMd string
			for _, folder := range agyFolders {
				t, pl, w := agyapp.ReadBrainArtifacts(folder, ref)
				if taskMd == "" && t != "" {
					taskMd = t
				}
				if planMd == "" && pl != "" {
					planMd = pl
				}
				if walkMd == "" && w != "" {
					walkMd = w
				}
			}
			if taskMd != "" {
				brainSnippets = append(brainSnippets, "- brain task.md: "+oneLineExcerpt(provider.Redact(taskMd), 450))
			}
			if planMd != "" {
				brainSnippets = append(brainSnippets, "- brain implementation_plan.md: "+oneLineExcerpt(provider.Redact(planMd), 450))
			}
			if walkMd != "" {
				brainSnippets = append(brainSnippets, "- brain walkthrough.md: "+oneLineExcerpt(provider.Redact(walkMd), 350))
			}
			if len(brainSnippets) > 0 {
				recoveredItems = append(recoveredItems, "brain artifacts")
			} else {
				missingItems = append(missingItems, "no brain artifacts (task.md / implementation_plan.md) on disk")
			}
		}
	}

	// Live read-only git status & diff --stat HEAD in workspace.
	var gitStatusSummary, gitDiffSummary string
	if inspectDir != "" && dirExists(inspectDir) {
		gctx, gcancel := context.WithTimeout(ctx, 3*time.Second)
		if stOut, err := git(gctx, inspectDir, "-c", "core.quotepath=false", "status", "--porcelain=v1"); err == nil {
			recoveredItems = append(recoveredItems, "workspace git status")
			var statusLines []string
			for _, line := range strings.Split(strings.TrimRight(stOut, "\r\n"), "\n") {
				line = strings.TrimRight(line, "\r")
				if len(line) < 4 {
					continue
				}
				p := strings.TrimSpace(line[3:])
				if idx := strings.Index(p, " -> "); idx >= 0 {
					p = p[idx+4:]
				}
				addModified(p)
				if len(statusLines) < 12 {
					statusLines = append(statusLines, strings.TrimSpace(line))
				}
			}
			if len(statusLines) > 0 {
				gitStatusSummary = provider.Redact(strings.Join(statusLines, "; "))
			} else {
				gitStatusSummary = "clean"
			}
		}
		if diffOut, err := git(gctx, inspectDir, "diff", "--stat", "HEAD"); err == nil {
			if trimmed := oneLineExcerpt(provider.Redact(diffOut), 320); trimmed != "" {
				gitDiffSummary = trimmed
			}
		}
		gcancel()
	}
	// Also record files changed across committed turns in a worktree session.
	if orig.Workspace == identityv1.Workspace_WORKSPACE_WORKTREE && len(orig.BaseCommit) == 40 && projPath != "" && inspectDir != "" {
		dctx, dcancel := context.WithTimeout(ctx, 2*time.Second)
		if namesOut, err := git(dctx, inspectDir, "-c", "core.quotepath=false", "diff", "--name-only", orig.BaseCommit, "HEAD"); err == nil {
			for _, f := range strings.Split(namesOut, "\n") {
				addModified(f)
			}
		}
		dcancel()
	}

	var b strings.Builder
	fmt.Fprintf(&b, "[Aide Session Rescue] Recovered from session %s", orig.ID)
	if orig.Title != "" {
		fmt.Fprintf(&b, " (%s)", oneLineExcerpt(provider.Redact(orig.Title), 80))
	}
	b.WriteString(":\n")
	if initialPrompt != "" {
		fmt.Fprintf(&b, "- Initial request: %s\n", initialPrompt)
	}
	if len(recentUser) > 1 {
		fmt.Fprintf(&b, "- Recent user messages: %s\n", strings.Join(recentUser, " || "))
	}
	fmt.Fprintf(&b, "- Completed turns recovered: %d\n", recoveredTurns)
	if len(conclusions) > 0 {
		fmt.Fprintf(&b, "- Prior assistant progress: %s\n", strings.Join(conclusions, " || "))
	}
	if len(toolSummaries) > 0 {
		fmt.Fprintf(&b, "- Recent tool calls: %s\n", strings.Join(toolSummaries, "; "))
	}
	if lastTool != "" {
		fmt.Fprintf(&b, "- Last tool before failure: %s\n", lastTool)
	}
	if lastFailure != "" {
		fmt.Fprintf(&b, "- Interruption / failure: %s\n", lastFailure)
	}
	if archiveSummary != "" {
		fmt.Fprintf(&b, "- Local archive telemetry: %s\n", archiveSummary)
	}
	for _, s := range brainSnippets {
		b.WriteString(s + "\n")
	}
	if gitStatusSummary != "" {
		fmt.Fprintf(&b, "- Workspace git status: %s\n", gitStatusSummary)
	}
	if gitDiffSummary != "" {
		fmt.Fprintf(&b, "- Uncommitted diff stat: %s\n", gitDiffSummary)
	}
	if len(modifiedFiles) > 0 {
		bJSON, _ := json.Marshal(modifiedFiles)
		fmt.Fprintf(&b, "- Modified files: %s\n", provider.Redact(string(bJSON)))
	}
	if len(missingItems) > 0 {
		fmt.Fprintf(&b, "- Unrecovered / missing context: %s\n", strings.Join(missingItems, "; "))
	}

	brief := provider.Redact(b.String())
	if len(brief) > MaxRescueBriefBytes-2 {
		brief = truncateLinesUTF8(brief, MaxRescueBriefBytes-2) + "\n"
	}
	brief += "\n"

	rescued := &sessionv1.SessionRescued{
		FromSessionId:  orig.ID,
		FromTitle:      orig.Title,
		RecoveredTurns: recoveredTurns,
		ModifiedFiles:  modifiedFiles,
		RecoveredItems: recoveredItems,
		MissingItems:   missingItems,
	}
	return brief, rescued
}
