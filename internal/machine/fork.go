package machine

import (
	"cmp"
	"context"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"unicode/utf8"

	"connectrpc.com/connect"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/agyignore"
	"github.com/samir2015dzh/aide/internal/provider"
	"github.com/samir2015dzh/aide/internal/reason"
)

const maxForkHistoryBytes = 4000

// Fork starts a new session from where turn of session id left it (0: its
// base), as ForkSession says.
//
// When req.ShareWorkspace is false, it creates a worktree at turn's snapshot
// commit with forkNotice (100% compatible with classic worktree forks).
// When req.ShareWorkspace is true (工单 #206: Antigravity branch & inline
// edit-and-resend), it shares the workspace files as they stand now without
// rolling back (supporting both WORKSPACE_WORKTREE and WORKSPACE_IN_PLACE),
// uses native ACP session/fork when branching from the latest completed turn
// of a fork-capable provider, and otherwise prepends a structured turn-history
// summary of turns 1..turn while keeping ForkNative = false.
func (s *Sessions) Fork(ctx context.Context, p *Principal, req *sessionv1.ForkSessionRequest) (*sessionv1.Session, error) {
	id, turn := req.SessionId, req.Turn
	l, r, err := s.find(p, id, p.Kind != PrincipalOwner)
	if err != nil {
		return nil, err
	}
	if req.IdempotencyKey != "" { // the fork a first try started
		if prev, err := s.st.Idempotent(p.ID(), req.IdempotencyKey); err != nil {
			return nil, err
		} else if prev != "" {
			return s.Get(p, prev)
		}
	}
	if !req.ShareWorkspace && (r.Workspace == identityv1.Workspace_WORKSPACE_IN_PLACE || s.ws.none) {
		return nil, reason.New(connect.CodeFailedPrecondition, "fork_in_place",
			fmt.Sprintf("session %s works in place, in the project's own directory: Aide takes no per-turn snapshots there, so it cannot be forked", id), "session", id)
	}
	if !req.ShareWorkspace && strings.TrimSpace(req.Prompt) == "" {
		return nil, cerr(connect.CodeInvalidArgument, "prompt is empty: say what the new session should do")
	}
	proj, err := s.st.Project(r.ProjectID)
	if err != nil || proj == nil {
		return nil, reason.New(connect.CodeFailedPrecondition, "project_gone", fmt.Sprintf("project %q no longer exists", r.ProjectID), "project", r.ProjectID)
	}
	// The turns that have ended, their snapshots stored.
	if err := s.w.sync(writeOp{}); err != nil {
		return nil, err
	}
	var (
		done        uint32
		base        string
		agent       string
		model       string
		effort      string
		mode        string
		timeout     int
		providerRef string
		worktree    string
		workspace   identityv1.Workspace
		srcMeta     sessionMeta
	)
	if l != nil {
		l.mu.Lock()
		if !l.row.metaLoaded {
			l.row.meta = s.loadSessionMeta(id)
			l.row.metaLoaded = true
		}
		done = l.turn
		if turnActive(l.row.Status) && done > 0 { // this one is still going
			done--
		}
		base, agent, model, effort, mode, timeout = l.row.BaseCommit, l.row.Agent, l.row.Model, l.row.Effort, l.row.Mode, l.row.QuestionTimeout
		providerRef, worktree, workspace = l.row.ProviderRef, l.row.Worktree, l.row.Workspace
		srcMeta = l.row.meta
		l.mu.Unlock()
	} else {
		done = r.Progress.GetTurnCount()
		base, agent, model, effort, mode, timeout = r.BaseCommit, r.Agent, r.Model, r.Effort, r.Mode, r.QuestionTimeout
		providerRef, worktree, workspace = r.ProviderRef, r.Worktree, r.Workspace
		srcMeta = s.metaOfRow(r)
	}

	if turn > done {
		if done == 0 {
			return nil, reason.New(connect.CodeFailedPrecondition, "fork_turn_not_completed",
				fmt.Sprintf("session %s has no completed turn to fork from yet", id), "session", id)
		}
		return nil, reason.New(connect.CodeFailedPrecondition, "fork_turn_not_completed",
			fmt.Sprintf("turn %d of session %s has not completed: fork from a turn from 0 to %d", turn, id, done), "session", id)
	}

	meta := sessionMeta{
		ForkedFromSessionID: id,
		ForkedFromTurn:      turn,
		AcpAutoAllow:        srcMeta.AcpAutoAllow,
		AutoWarmup:          srcMeta.AutoWarmup,
	}

	if !req.ShareWorkspace {
		commit, err := s.turnSnapshot(id, base, turn)
		if err != nil {
			return nil, err
		}
		if len(commit) != 40 || !isCommit(ctx, proj.Path, commit) {
			if ctx.Err() != nil { // given up on: not that it is missing (工单 #246)
				return nil, snapshotReadErr(ctx, proj.Path, snapshotOf(turn), ctx.Err(), commit)
			}
			return nil, reason.New(connect.CodeFailedPrecondition, "fork_snapshot_missing",
				fmt.Sprintf("the snapshot of turn %d of session %s is not in project %q's repository any more, so it cannot be forked from", turn, id, r.ProjectID), "session", id)
		}
		start := &sessionv1.StartSessionRequest{
			IdempotencyKey: req.IdempotencyKey,
			ProjectId:      r.ProjectID,
			Agent:          agent,
			Prompt:         req.Prompt,
			Title:          req.Title,
			BaseRef:        commit,
			Model:          model,
			Effort:         effort,
			Mode:           mode,
			AcpAutoAllow:   cmp.Or(srcMeta.AcpAutoAllow, "off"),
			AutoWarmup:     srcMeta.AutoWarmup,
		}
		if srcMeta.AcpAutoAllow == "" {
			start.AcpAutoAllow = "off"
		}
		if timeout >= 0 {
			t := uint32(timeout)
			start.QuestionTimeoutSeconds = &t
		}
		ss, err := s.start(ctx, p, start, startOpts{
			notice:  forkNotice(id, turn),
			meta:    meta,
			hasMeta: true,
		})
		if err != nil {
			return nil, err
		}
		s.audit.Log(AuditRecord{Kind: "session.fork", Subject: p.ID(), Session: ss.SessionId, Action: agent + " " + r.ProjectID, Decision: "allow",
			Detail: fmt.Sprintf("from=%s turn=%d", id, turn)})
		return ss, nil
	}

	// Shared-workspace branch / inline edit-and-resend (工单 #206): share the
	// workspace folder as it stands now without rolling files back or creating
	// a separate worktree.
	opts := startOpts{
		meta:    meta,
		hasMeta: true,
	}
	baseRef := ""
	switch {
	case worktree != "" && dirExists(worktree):
		opts.inPlaceDir = worktree
	case workspace == identityv1.Workspace_WORKSPACE_IN_PLACE || proj.InPlace() || s.ws.none || done == 0:
		opts.inPlaceDir = proj.Path
	default:
		if commit, cerr := s.turnSnapshot(id, base, done); cerr == nil && len(commit) == 40 && isCommit(ctx, proj.Path, commit) {
			baseRef = commit
		} else {
			baseRef = proj.DefaultBaseRef
		}
	}

	nativeEligible := turn == done && done > 0 && providerRef != "" && s.supportsNativeFork(agent)
	if nativeEligible {
		opts.forkRef = providerRef
	} else {
		evs, _ := s.allEvents(id)
		opts.notice = buildForkHistoryNotice(id, turn, evs)
	}

	promptText := req.Prompt
	title := req.Title
	if strings.TrimSpace(promptText) == "" {
		if turn > 0 {
			promptText = fmt.Sprintf("Branch from turn %d and confirm you are ready for my next instruction.", turn)
		} else {
			promptText = "Start a fresh branch here and confirm you are ready for my next instruction."
		}
		if strings.TrimSpace(title) == "" {
			title = r.Title
		}
	}

	autoAllow := srcMeta.AcpAutoAllow
	if autoAllow == "" {
		autoAllow = "off"
	}
	start := &sessionv1.StartSessionRequest{
		IdempotencyKey: req.IdempotencyKey,
		ProjectId:      r.ProjectID,
		Agent:          agent,
		Prompt:         promptText,
		Title:          title,
		BaseRef:        baseRef,
		Model:          model,
		Effort:         effort,
		Mode:           mode,
		AcpAutoAllow:   autoAllow,
		AutoWarmup:     srcMeta.AutoWarmup,
	}
	if opts.inPlaceDir != "" {
		start.BaseRef = ""
	}
	if timeout >= 0 {
		t := uint32(timeout)
		start.QuestionTimeoutSeconds = &t
	}
	ss, err := s.start(ctx, p, start, opts)
	if err != nil {
		return nil, err
	}
	s.audit.Log(AuditRecord{
		Kind:     "session.fork",
		Subject:  p.ID(),
		Session:  ss.SessionId,
		Action:   agent + " " + r.ProjectID,
		Decision: "allow",
		Detail:   fmt.Sprintf("from=%s turn=%d share_workspace=true native_try=%v", id, turn, nativeEligible),
	})
	return ss, nil
}

func (s *Sessions) supportsNativeFork(agent string) bool {
	if s.info != nil {
		if info := s.info(agent); info.Capabilities != nil && info.Capabilities.Fork {
			return true
		}
	}
	if s.provider != nil {
		if cp, ok := s.provider(agent).(provider.CapabilitiesProvider); ok {
			if caps, _ := cp.ObservedCapabilities(); caps != nil && caps.Fork {
				return true
			}
		}
	}
	return false
}

func dirExists(path string) bool {
	st, err := os.Stat(path)
	return err == nil && st.IsDir()
}

// copyWorkingTreeChanges copies uncommitted modifications, untracked files,
// and working-tree deletions from srcWorktree onto dstWorktree without altering
// srcWorktree.
func copyWorkingTreeChanges(ctx context.Context, srcWorktree, dstWorktree string) error {
	out, err := git(ctx, srcWorktree, "-c", "core.quotepath=false", "status", "--porcelain=v1", "-z", "--untracked-files=all", "--ignore-submodules=none")
	if err != nil {
		return err
	}
	entries := strings.Split(out, "\x00")
	for i := 0; i < len(entries); i++ {
		e := entries[i]
		if len(e) < 4 {
			continue
		}
		x, y := e[0], e[1]
		relSlash := e[3:]
		if x == 'R' || x == 'C' {
			if i+1 < len(entries) {
				oldSlash := entries[i+1]
				i++
				if x == 'R' && oldSlash != "" {
					oldDst := filepath.Join(dstWorktree, filepath.FromSlash(oldSlash))
					if isPathInside(oldDst, dstWorktree) {
						_ = os.Remove(oldDst)
					}
				}
			}
		}
		if relSlash == "" {
			continue
		}
		if relSlash == agyignore.FileName && x == '?' && y == '?' {
			// Handled by CopyAntigravityIgnore + info/exclude so untracked
			// .antigravityignore never dirties git status.
			continue
		}
		srcPath := filepath.Join(srcWorktree, filepath.FromSlash(relSlash))
		dstPath := filepath.Join(dstWorktree, filepath.FromSlash(relSlash))
		if !isPathInside(srcPath, srcWorktree) || !isPathInside(dstPath, dstWorktree) {
			continue
		}
		lst, statErr := os.Lstat(srcPath)
		if os.IsNotExist(statErr) {
			_ = os.Remove(dstPath)
			continue
		}
		if statErr != nil {
			continue
		}
		if lst.Mode()&os.ModeSymlink != 0 {
			target, lerr := os.Readlink(srcPath)
			if lerr != nil || filepath.IsAbs(target) {
				continue
			}
			resolved := filepath.Clean(filepath.Join(filepath.Dir(dstPath), target))
			if !isPathInside(resolved, dstWorktree) {
				continue
			}
			_ = os.MkdirAll(filepath.Dir(dstPath), 0o755)
			_ = os.Remove(dstPath)
			_ = os.Symlink(target, dstPath)
			continue
		}
		if !lst.Mode().IsRegular() || lst.Size() > 32<<20 {
			continue
		}
		data, rerr := os.ReadFile(srcPath)
		if rerr != nil {
			continue
		}
		if err := os.MkdirAll(filepath.Dir(dstPath), 0o755); err != nil {
			continue
		}
		_ = os.WriteFile(dstPath, data, lst.Mode().Perm())
	}
	return nil
}

// buildForkHistoryNotice constructs a bounded, secret-redacted structured turn
// history summary of turns 1..upToTurn when native ACP session/fork is not available.
func buildForkHistoryNotice(fromID string, upToTurn uint32, evs []*sessionv1.SessionEvent) string {
	if upToTurn == 0 {
		return fmt.Sprintf("[Aide] This session branches from session %s before turn 1, sharing its current workspace files (native session/fork is not used; no prior turns are carried over). Proceed with the request below.\n\n", fromID)
	}
	var b strings.Builder
	fmt.Fprintf(&b, "[Aide] This session branches from session %s at turn %d, sharing the current workspace files (structured turn summary; native session/fork was not available for this branch):\n", fromID, upToTurn)
	b.WriteString(turnSummaryLines(upToTurn, evs))
	body := b.String()
	if len(body) > maxForkHistoryBytes-4 {
		body = truncateLinesUTF8(body, maxForkHistoryBytes-4) + "\n"
	}
	return body + "\n"
}

// turnSummaryLines summarizes turns 1..upToTurn of evs, a line per user
// message, tools and reply of each, secrets redacted, each line cut short.
func turnSummaryLines(upToTurn uint32, evs []*sessionv1.SessionEvent) string {
	type turnSummary struct {
		num   uint32
		user  string
		reply string
		tools []string
	}
	var turns []*turnSummary
	byNum := map[uint32]*turnSummary{}
	var cur uint32
	ensure := func(n uint32) *turnSummary {
		if n == 0 {
			n = 1
		}
		if ts, ok := byNum[n]; ok {
			return ts
		}
		ts := &turnSummary{num: n}
		byNum[n] = ts
		turns = append(turns, ts)
		return ts
	}

	for _, ev := range evs {
		if ev == nil {
			continue
		}
		switch k := ev.Kind.(type) {
		case *sessionv1.SessionEvent_TurnStarted:
			if t := k.TurnStarted.GetTurn(); t > 0 {
				cur = t
			}
		case *sessionv1.SessionEvent_RolledBack:
			rb := k.RolledBack.GetTurn()
			cur = rb
			kept := turns[:0]
			clear(byNum)
			for _, ts := range turns {
				if ts.num <= rb {
					kept = append(kept, ts)
					byNum[ts.num] = ts
				}
			}
			turns = kept
		case *sessionv1.SessionEvent_UserMessage:
			if cur == 0 {
				cur = 1
			}
			if cur > upToTurn {
				continue
			}
			ts := ensure(cur)
			txt := oneLineExcerpt(provider.Redact(k.UserMessage.GetText()), 320)
			if ts.user == "" {
				ts.user = txt
			} else if txt != "" {
				ts.user = oneLineExcerpt(ts.user+" / "+txt, 320)
			}
		case *sessionv1.SessionEvent_ToolCall:
			if cur == 0 || cur > upToTurn || k.ToolCall == nil {
				continue
			}
			ts := ensure(cur)
			if len(ts.tools) < 5 {
				label := strings.TrimSpace(k.ToolCall.GetName())
				if sum := oneLineExcerpt(provider.Redact(k.ToolCall.GetSummary()), 80); sum != "" {
					label += "(" + sum + ")"
				}
				if label != "" {
					ts.tools = append(ts.tools, label)
				}
			}
		case *sessionv1.SessionEvent_AgentMessage:
			if cur == 0 || cur > upToTurn {
				continue
			}
			ts := ensure(cur)
			if txt := oneLineExcerpt(provider.Redact(k.AgentMessage.GetText()), 360); txt != "" {
				ts.reply = txt
			}
		case *sessionv1.SessionEvent_TurnCompleted:
			tc := k.TurnCompleted
			if tc == nil {
				continue
			}
			t := tc.GetTurn()
			if t == 0 {
				t = cur
			}
			if t > 0 && t <= upToTurn {
				ts := ensure(t)
				if res := oneLineExcerpt(provider.Redact(tc.GetResult()), 360); res != "" {
					ts.reply = res
				}
			}
			cur = t
		}
	}

	var b strings.Builder
	for _, ts := range turns {
		if ts.num > upToTurn {
			continue
		}
		if ts.user != "" {
			fmt.Fprintf(&b, "- Turn %d user: %s\n", ts.num, ts.user)
		}
		if len(ts.tools) > 0 {
			fmt.Fprintf(&b, "- Turn %d tools: %s\n", ts.num, strings.Join(ts.tools, ", "))
		}
		if ts.reply != "" {
			fmt.Fprintf(&b, "- Turn %d assistant: %s\n", ts.num, ts.reply)
		}
	}
	return b.String()
}

func oneLineExcerpt(s string, maxBytes int) string {
	s = strings.Join(strings.Fields(strings.TrimSpace(s)), " ")
	if len(s) <= maxBytes {
		return s
	}
	cut := maxBytes
	for cut > 0 && !utf8.RuneStart(s[cut]) {
		cut--
	}
	return strings.TrimSpace(s[:cut]) + "…"
}

// forkNotice tells a fork's first, fresh agent conversation where its
// workspace comes from.
func forkNotice(from string, turn uint32) string {
	where := fmt.Sprintf("as session %s's turn %d left it", from, turn)
	if turn == 0 {
		where = fmt.Sprintf("as session %s started, before its first turn", from)
	}
	return fmt.Sprintf("[Aide] This session is a fork of session %s: its worktree is %s, on a branch of its own. "+
		"That session's conversation is not carried over; check `git log` and `git diff` to see what was done, "+
		"then go on with the request below.\n\n", from, where)
}
