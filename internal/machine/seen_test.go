package machine

import (
	"context"
	"testing"

	"connectrpc.com/connect"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/sessionstate"
)

// What the owner has seen of a session is kept on its machine
// (docs/session-states.md §2, §7): a finished turn is done_unseen until a
// device of the owner opens it; a question, told of by a desktop, then
// with the owner there. Only the owner marks; marking nothing new writes
// nothing; it survives a restart of the store.
func TestMarkSessionSeen(t *testing.T) {
	h := newHarness(t, DefaultLimits())
	ctx := context.Background()
	owner := &Principal{Kind: PrincipalOwner}
	id := h.start("say one")
	s := h.wait(id, idle)
	if st := sessionstate.StateOf(s); st != sessionv1.SessionState_SESSION_STATE_DONE_UNSEEN {
		t.Fatalf("a finished turn nobody opened: %v (seen %v)", st, s.Seen)
	}
	if _, err := h.s.MarkSeen(ctx, h.p, &sessionv1.MarkSessionSeenRequest{SessionId: id, Opened: true}); connect.CodeOf(err) != connect.CodePermissionDenied {
		t.Fatalf("an agent marks: %v", err)
	}
	was := s
	s, err := h.s.MarkSeen(ctx, owner, &sessionv1.MarkSessionSeenRequest{SessionId: id, Opened: true})
	if err != nil || s.Seen.GetTurns() != 1 || sessionstate.StateOf(s) != sessionv1.SessionState_SESSION_STATE_DONE {
		t.Fatalf("opened: %v %v", s, err)
	}
	// Not activity: its place in lists stays.
	if !s.UpdatedAt.AsTime().Equal(was.UpdatedAt.AsTime()) {
		t.Fatalf("updated %v, was %v", s.UpdatedAt.AsTime(), was.UpdatedAt.AsTime())
	}
	if r, _ := h.s.st.Session(id); r.Seen.GetTurns() != 1 {
		t.Fatalf("stored seen %v", r.Seen)
	}

	// A question: told of by a desktop, the owner away; then there.
	q := h.start("ask Color|Which color?|Red,Blue\nsay done")
	w := h.wait(q, waiting)
	qid := w.Progress.GetPendingQuestion().GetQuestionId()
	if pending, seen := h.s.questionSeen(q); pending != qid || seen.GetQuestionId() != "" {
		t.Fatalf("before: %q %v", pending, seen)
	}
	h.s.MarkSeen(ctx, owner, &sessionv1.MarkSessionSeenRequest{SessionId: q, QuestionId: "other"})
	if _, seen := h.s.questionSeen(q); seen.GetQuestionId() != "" {
		t.Fatalf("a question not pending was marked: %v", seen)
	}
	h.s.MarkSeen(ctx, owner, &sessionv1.MarkSessionSeenRequest{SessionId: q, QuestionId: qid})
	if _, seen := h.s.questionSeen(q); seen.GetQuestionId() != qid || seen.GetQuestionPresent() {
		t.Fatalf("told of, owner away: %v", seen)
	}
	h.s.MarkSeen(ctx, owner, &sessionv1.MarkSessionSeenRequest{SessionId: q, QuestionId: qid, Present: true})
	before, _ := h.s.st.Session(q)
	if !before.Seen.GetQuestionPresent() {
		t.Fatalf("owner there: %v", before.Seen)
	}
	// Told again with the owner away: the owner was there all the same.
	if s, _ := h.s.MarkSeen(ctx, owner, &sessionv1.MarkSessionSeenRequest{SessionId: q, QuestionId: qid}); !s.Seen.GetQuestionPresent() {
		t.Fatalf("presence forgotten: %v", s.Seen)
	}
	h.sendNow(q, "Blue")
	if s := h.wait(q, idle); sessionstate.StateOf(s) != sessionv1.SessionState_SESSION_STATE_DONE_UNSEEN || s.Seen.GetQuestionId() != qid {
		t.Fatalf("answered and finished: %v %v", sessionstate.StateOf(s), s.Seen)
	}
}

// laterOrSame is whether a is no earlier a state of its session than b, by
// the rule every holder of sessions keeps the later by (@aide/core
// isLaterState, the owner's replica's keepLater): its last event, then
// when it changed.
func laterOrSame(a, b *sessionv1.Session) bool {
	ea, eb := a.GetProgress().GetLastEventSeq(), b.GetProgress().GetLastEventSeq()
	if ea != eb {
		return ea > eb
	}
	return !a.UpdatedAt.AsTime().Before(b.UpdatedAt.AsTime())
}

// 工单 #285 ② (the root of a result that stayed new however often it was
// opened): read back after a restart, a session is no earlier a state than
// the one the owner's devices held before it, events after its last stored
// row (said between turns) included; so what the owner then sees of it,
// which moves neither its events nor its time, is taken by them.
func TestRestartKeepsSessionsLater(t *testing.T) {
	dir := t.TempDir()
	n := openAt(t, dir, DefaultLimits(), &recorder{})
	if err := n.st.PutProject(Project{ID: "demo", Path: testRepo(t), DefaultBaseRef: "HEAD"}); err != nil {
		t.Fatal(err)
	}
	ctx := context.Background()
	owner := &Principal{Kind: PrincipalOwner}
	sess, err := n.sessions.Start(ctx, testClient, &sessionv1.StartSessionRequest{ProjectId: "demo", Agent: "fake", Prompt: "say one"})
	if err != nil {
		t.Fatal(err)
	}
	id := sess.SessionId
	waitFor(t, "an idle session", func() bool { return statusOf(t, n, id) == idle })
	// Said after the turn, as an agent's output between turns: an event
	// with no row stored after it.
	n.sessions.mu.Lock()
	l := n.sessions.live[id]
	n.sessions.mu.Unlock()
	n.sessions.emit(l, &sessionv1.SessionEvent{Kind: &sessionv1.SessionEvent_Error{Error: &sessionv1.ErrorEvent{Message: "said between turns"}}})
	if err := n.sessions.w.sync(writeOp{}); err != nil {
		t.Fatal(err)
	}
	held, _ := n.sessions.Get(owner, id)
	if sessionstate.StateOf(held) != sessionv1.SessionState_SESSION_STATE_DONE_UNSEEN {
		t.Fatalf("held: %v", sessionstate.StateOf(held))
	}
	n.Close()

	n = openAt(t, dir, DefaultLimits(), &recorder{})
	defer n.Close()
	if err := n.sessions.Recover(); err != nil {
		t.Fatal(err)
	}
	back, _ := n.sessions.Get(owner, id)
	if !laterOrSame(back, held) {
		t.Fatalf("read back earlier than held: seq %d at %v, held seq %d at %v", back.Progress.LastEventSeq, back.UpdatedAt.AsTime(),
			held.Progress.LastEventSeq, held.UpdatedAt.AsTime())
	}
	if !back.Progress.LastEventAt.AsTime().Equal(held.Progress.LastEventAt.AsTime()) {
		t.Fatalf("last event at %v, held %v", back.Progress.LastEventAt.AsTime(), held.Progress.LastEventAt.AsTime())
	}
	opened, err := n.sessions.MarkSeen(ctx, owner, &sessionv1.MarkSessionSeenRequest{SessionId: id, Opened: true})
	if err != nil {
		t.Fatal(err)
	}
	if !laterOrSame(opened, held) || sessionstate.StateOf(opened) != sessionv1.SessionState_SESSION_STATE_DONE {
		t.Fatalf("opened after the restart: %v, seq %d at %v; held seq %d at %v", sessionstate.StateOf(opened),
			opened.Progress.LastEventSeq, opened.UpdatedAt.AsTime(), held.Progress.LastEventSeq, held.UpdatedAt.AsTime())
	}
}
