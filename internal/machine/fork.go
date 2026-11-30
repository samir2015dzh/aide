package machine

import (
	"context"
	"fmt"
	"strings"

	"connectrpc.com/connect"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/reason"
)

// Fork starts a new session from where turn of session id left it (0: its
// base), as ForkSession says: an ordinary session of the caller's, on the
// same project, agent, model, effort and mode, whose worktree starts at that
// turn's snapshot commit and whose first turn is a fresh agent conversation
// told so (forkNotice). The source session is not changed, and may be
// running; who may fork it is who may roll it back.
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
	if r.Workspace == identityv1.Workspace_WORKSPACE_IN_PLACE || s.ws.none {
		return nil, reason.New(connect.CodeFailedPrecondition, "fork_in_place",
			fmt.Sprintf("session %s works in place, in the project's own directory: Aide takes no per-turn snapshots there, so it cannot be forked", id), "session", id)
	}
	if strings.TrimSpace(req.Prompt) == "" {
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
	if l != nil {
		l.mu.Lock()
	}
	done := r.Progress.GetTurnCount()
	if l != nil {
		if done = l.turn; turnActive(l.row.Status) && done > 0 { // this one is still going
			done--
		}
	}
	base, agent, model, effort, mode, timeout := r.BaseCommit, r.Agent, r.Model, r.Effort, r.Mode, r.QuestionTimeout
	if l != nil {
		l.mu.Unlock()
	}
	if turn > done {
		if done == 0 {
			return nil, reason.New(connect.CodeFailedPrecondition, "fork_turn_not_completed",
				fmt.Sprintf("session %s has no completed turn to fork from yet", id), "session", id)
		}
		return nil, reason.New(connect.CodeFailedPrecondition, "fork_turn_not_completed",
			fmt.Sprintf("turn %d of session %s has not completed: fork from a turn from 0 to %d", turn, id, done), "session", id)
	}
	commit, err := s.turnSnapshot(id, base, turn)
	if err != nil {
		return nil, err
	}
	if len(commit) != 40 || !isCommit(ctx, proj.Path, commit) {
		return nil, reason.New(connect.CodeFailedPrecondition, "fork_snapshot_missing",
			fmt.Sprintf("the snapshot of turn %d of session %s is not in project %q's repository any more, so it cannot be forked from", turn, id, r.ProjectID), "session", id)
	}
	start := &sessionv1.StartSessionRequest{IdempotencyKey: req.IdempotencyKey, ProjectId: r.ProjectID, Agent: agent, Prompt: req.Prompt, Title: req.Title,
		BaseRef: commit, Model: model, Effort: effort, Mode: mode}
	if timeout >= 0 {
		t := uint32(timeout)
		start.QuestionTimeoutSeconds = &t
	}
	ss, err := s.start(ctx, p, start, startOpts{notice: forkNotice(id, turn)})
	if err != nil {
		return nil, err
	}
	s.audit.Log(AuditRecord{Kind: "session.fork", Subject: p.ID(), Session: ss.SessionId, Action: agent + " " + r.ProjectID, Decision: "allow",
		Detail: fmt.Sprintf("from=%s turn=%d", id, turn)})
	return ss, nil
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
