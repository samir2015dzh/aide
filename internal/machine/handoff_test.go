package machine

import (
	"context"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
	"time"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/provider"
	"github.com/samir2015dzh/aide/internal/provider/fake"
)

func handoffHarness(t *testing.T) *harness {
	return newHarnessWith(t, Limits{}, map[string]provider.Provider{"codex": &fake.Provider{}})
}

// handoff hands id to codex and waits for its first turn there. A goal is
// given: the one made from the source's first prompt would be run again by
// the fake agent, and hide work that did not come over.
func (h *harness) handoff(id string) *sessionv1.HandoffSessionResponse {
	h.t.Helper()
	res, err := h.s.Handoff(context.Background(), h.p, &sessionv1.HandoffSessionRequest{SessionId: id, TargetAgent: "codex",
		Summary: &sessionv1.HandoffSummary{Goal: "go on"}})
	if err != nil {
		h.t.Fatal(err)
	}
	if st := res.SourceSession.Status; st != sessionv1.SessionStatus_SESSION_STATUS_ARCHIVED {
		h.t.Fatalf("the source is %v after the handoff, want it archived", st)
	}
	h.wait(res.TargetSession.SessionId, idle)
	return res
}

func (h *harness) row(id string) *sessionRow {
	h.t.Helper()
	h.s.mu.Lock()
	l := h.s.live[id]
	h.s.mu.Unlock()
	if l == nil {
		h.t.Fatalf("session %s is not live", id)
	}
	l.mu.Lock()
	defer l.mu.Unlock()
	return cloneRow(l.row)
}

// fileIs checks a file of dir; "" is that there is none.
func fileIs(t *testing.T, dir, name, want string) {
	t.Helper()
	b, err := os.ReadFile(filepath.Join(dir, name))
	if got := strings.ReplaceAll(string(b), "\r\n", "\n"); got != want || (want == "") != os.IsNotExist(err) {
		t.Errorf("%s is %q (%v), want %q", name, got, err, want)
	}
}

// 工单 #313: the target goes on from the files the source's turns left, committed to
// its branch as each ended, and is told of them; its own changes are
// counted from there.
func TestHandoffKeepsCommittedWork(t *testing.T) {
	h := handoffHarness(t)
	src := h.start("write made.txt hello")
	h.wait(src, idle)
	h.send(src, "write a.txt changed")
	h.wait(src, idle)
	last := h.lastTurn(src).Commit

	res := h.handoff(src)
	to := h.row(res.TargetSession.SessionId)
	fileIs(t, to.Worktree, "made.txt", "hello\n")
	fileIs(t, to.Worktree, "a.txt", "changed\n")
	if to.BaseCommit != last {
		t.Errorf("the target starts at %s, want the source's last commit %s", to.BaseCommit, last)
	}
	if h.s.ws.Exists(src) {
		t.Error("the source's worktree is kept, though every change in it is committed")
	}
	if got := res.Summary.KeyFiles; !slices.Equal(got, []string{"a.txt", "made.txt"}) {
		t.Errorf("key files %q", got)
	}
	for _, want := range []string{short(last), "Changed by that session (2):\nM a.txt\nA made.txt"} {
		if !strings.Contains(res.Summary.WorkspaceState, want) {
			t.Errorf("the note does not say %q:\n%s", want, res.Summary.WorkspaceState)
		}
	}
	if strings.Contains(res.Summary.WorkspaceState, "Not committed") {
		t.Errorf("the note tells of uncommitted changes:\n%s", res.Summary.WorkspaceState)
	}

	h.send(to.ID, "write own.txt mine")
	h.wait(to.ID, idle)
	diff, err := h.s.Diff(context.Background(), h.p, &sessionv1.GetDiffRequest{SessionId: to.ID})
	if err != nil || diff.Stat.FilesChanged != 1 {
		t.Errorf("the target's own diff: %v, %v; want its one file", diff.GetStat(), err)
	}
}

// Changes no turn committed (made by hand after it) come over too, and the
// source keeps them.
func TestHandoffKeepsUncommittedWork(t *testing.T) {
	h := handoffHarness(t)
	src := h.start("write made.txt hello")
	h.wait(src, idle)
	wt := h.s.ws.Path(src)
	os.WriteFile(filepath.Join(wt, "made.txt"), []byte("by hand\n"), 0o644)
	os.WriteFile(filepath.Join(wt, "new.txt"), []byte("new\n"), 0o644)
	os.Remove(filepath.Join(wt, "a.txt"))

	res := h.handoff(src)
	to := h.s.ws.Path(res.TargetSession.SessionId)
	fileIs(t, to, "made.txt", "by hand\n")
	fileIs(t, to, "new.txt", "new\n")
	fileIs(t, to, "a.txt", "")
	fileIs(t, wt, "new.txt", "new\n")
	if want := "Not committed yet (3):\nD a.txt\nM made.txt\n?? new.txt"; !strings.Contains(res.Summary.WorkspaceState, want) {
		t.Errorf("the note does not say %q:\n%s", want, res.Summary.WorkspaceState)
	}
}

// A turn under way is stopped, and what it had written comes over: the
// handoff waits until the turn's end has committed it.
func TestHandoffKeepsTheStoppedTurnsWork(t *testing.T) {
	h := handoffHarness(t)
	src := h.start("write half.txt done so far\nhang")
	half := filepath.Join(h.s.ws.Path(src), "half.txt")
	waitFor(t, "the turn's file", func() bool { _, err := os.Stat(half); return err == nil })

	res := h.handoff(src)
	fileIs(t, h.s.ws.Path(res.TargetSession.SessionId), "half.txt", "done so far\n")
	if f := h.lastTurn(src).Failure; f.GetKind() != sessionv1.FailureKind_FAILURE_KIND_INTERRUPTED {
		t.Errorf("the source's turn ended with %v, want it interrupted", f)
	}
}

// An archived source has no worktree any more: its last snapshot stands in.
func TestHandoffOfAnArchivedSession(t *testing.T) {
	h := handoffHarness(t)
	src := h.start("write made.txt hello")
	h.wait(src, idle)
	h.send(src, "say no edits in this one")
	h.wait(src, idle)
	if _, err := h.s.Archive(context.Background(), h.p, src); err != nil {
		t.Fatal(err)
	}
	if h.s.ws.Exists(src) {
		t.Fatal("the worktree is still there")
	}
	// The project's own folder is nobody's work here.
	proj, _ := h.n.st.Project("demo")
	os.WriteFile(filepath.Join(proj.Path, "owners.txt"), []byte("x\n"), 0o644)

	res := h.handoff(src)
	fileIs(t, h.s.ws.Path(res.TargetSession.SessionId), "made.txt", "hello\n")
	if s := res.Summary.WorkspaceState; !strings.Contains(s, "A made.txt") || strings.Contains(s, "owners.txt") {
		t.Errorf("the note:\n%s", s)
	}
}

// A source that changed nothing hands on the commit it was started at, not
// the project's default.
func TestHandoffKeepsTheBase(t *testing.T) {
	h := handoffHarness(t)
	proj, _ := h.n.st.Project("demo")
	gitOut(t, proj.Path, "checkout", "-q", "-b", "side")
	os.WriteFile(filepath.Join(proj.Path, "side.txt"), []byte("side\n"), 0o644)
	gitOut(t, proj.Path, "add", ".")
	gitOut(t, proj.Path, "-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "side")
	gitOut(t, proj.Path, "checkout", "-q", "-")
	ss, err := h.s.Start(context.Background(), h.p, &sessionv1.StartSessionRequest{ProjectId: "demo", Agent: "fake", Prompt: "say hi", BaseRef: "side"})
	if err != nil {
		t.Fatal(err)
	}
	h.wait(ss.SessionId, idle)

	res := h.handoff(ss.SessionId)
	fileIs(t, h.s.ws.Path(res.TargetSession.SessionId), "side.txt", "side\n")
	if s := res.Summary.WorkspaceState; !strings.Contains(s, "changed no files") {
		t.Errorf("the note:\n%s", s)
	}
}

// A source that works in place hands on its folder.
func TestHandoffInPlace(t *testing.T) {
	h := handoffHarness(t)
	proj, _ := h.n.st.Project("demo")
	proj.Workspace = identityv1.Workspace_WORKSPACE_IN_PLACE
	if err := h.n.st.PutProject(*proj); err != nil {
		t.Fatal(err)
	}
	src := h.start("write made.txt hello")
	h.wait(src, idle)

	res := h.handoff(src)
	to := h.row(res.TargetSession.SessionId)
	if to.Workspace != identityv1.Workspace_WORKSPACE_IN_PLACE || to.Worktree != proj.Path {
		t.Errorf("the target works in %s (%v), want in place in %s", to.Worktree, to.Workspace, proj.Path)
	}
	fileIs(t, proj.Path, "made.txt", "hello\n")
	if s := res.Summary.WorkspaceState; !strings.Contains(s, "?? made.txt") {
		t.Errorf("the note:\n%s", s)
	}
}

// The note's history is the end of the conversation, however long it is.
func TestHandoffTellsTheLatestHistory(t *testing.T) {
	h := handoffHarness(t)
	src := h.start("say first")
	h.wait(src, idle)
	h.s.mu.Lock()
	l := h.s.live[src]
	h.s.mu.Unlock()
	for range 600 {
		h.s.emit(l, &sessionv1.SessionEvent{Kind: &sessionv1.SessionEvent_AgentMessage{AgentMessage: &sessionv1.AgentMessage{Text: "working"}}})
	}
	h.send(src, "say the latest")
	h.wait(src, idle)
	if s := h.handoff(src).Summary; !strings.Contains(s.HistorySummary, "say the latest") {
		t.Errorf("the history does not reach the last turn:\n%s", s.HistorySummary)
	}
}

// A turn that does not stop is not handed off half-done.
func TestHandoffWaitsForTheTurn(t *testing.T) {
	h := handoffHarness(t)
	src := h.start("say one")
	h.wait(src, idle)
	h.s.mu.Lock()
	l := h.s.live[src]
	h.s.mu.Unlock()
	l.mu.Lock()
	l.warming = true // it never ends
	l.mu.Unlock()
	ctx, cancel := context.WithTimeout(context.Background(), 300*time.Millisecond)
	defer cancel()
	res, err := h.s.Handoff(ctx, h.p, &sessionv1.HandoffSessionRequest{SessionId: src, TargetAgent: "codex"})
	if err == nil {
		t.Fatalf("handed off: %v", res.TargetSession)
	}
	l.mu.Lock()
	l.warming = false
	l.mu.Unlock()
}
