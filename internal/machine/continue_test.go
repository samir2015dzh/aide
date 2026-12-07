package machine

import (
	"context"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"connectrpc.com/connect"

	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/reason"
)

var owner = &Principal{Kind: PrincipalOwner}

// continuePair is two machines: a, its sessions the owner's, and b, with
// project "same", a clone of a's "demo" (the same root commit).
func continuePair(t *testing.T) (a, b *harness) {
	a, b = newHarness(t, DefaultLimits()), newHarness(t, DefaultLimits())
	a.p, b.p = owner, owner
	proj, _ := a.s.st.Project("demo")
	clone := filepath.Join(t.TempDir(), "clone")
	if out, err := exec.Command("git", "clone", "-q", proj.Path, clone).CombinedOutput(); err != nil {
		t.Fatalf("clone: %v %s", err, out)
	}
	if err := b.n.st.PutProject(Project{ID: "same", Path: clone, DefaultBaseRef: "HEAD"}); err != nil {
		t.Fatal(err)
	}
	b.n.st.DeleteProject("demo") // made alike, a's twin: only the clone is the same here
	return a, b
}

func gitIn(t *testing.T, dir string, args ...string) string {
	t.Helper()
	cmd := exec.Command("git", args...)
	cmd.Dir = dir
	cmd.Env = append(os.Environ(), "GIT_AUTHOR_NAME=t", "GIT_AUTHOR_EMAIL=t@t", "GIT_COMMITTER_NAME=t", "GIT_COMMITTER_EMAIL=t@t")
	out, err := cmd.CombinedOutput()
	if err != nil {
		t.Fatalf("git %v: %v %s", args, err, out)
	}
	return strings.TrimSpace(string(out))
}

// move carries session id from a to b as the owner's device does
// (internal/owner/continue.go); tamper may change a piece on its way.
func move(t *testing.T, a, b *harness, id string, interrupt bool, tamper func(*machinev1.ContinueChunk)) (*sessionv1.Session, string, error) {
	t.Helper()
	ctx := context.Background()
	cid := continueIDOf(t)
	chk, err := a.n.PrepareContinue(ctx, owner, &machinev1.PrepareContinueRequest{SessionId: id, CheckOnly: true})
	if err != nil {
		return nil, cid, err
	}
	there, err := b.n.CheckContinue(ctx, &machinev1.CheckContinueRequest{Project: chk.Project, Agent: chk.Agent, Commits: chk.Commits})
	if err != nil {
		return nil, cid, err
	}
	if _, err := a.n.PrepareContinue(ctx, owner, &machinev1.PrepareContinueRequest{SessionId: id, ContinueId: cid, Interrupt: interrupt}); err != nil {
		return nil, cid, err
	}
	rctx, cancel := context.WithCancel(ctx)
	defer cancel()
	chunks, errc := make(chan *machinev1.ContinueChunk), make(chan error, 1)
	go func() {
		errc <- a.n.ReadContinue(rctx, &machinev1.ReadContinueBundleRequest{ContinueId: cid, Have: there.Have}, func(c *machinev1.ContinueChunk) error {
			select {
			case chunks <- c:
				return nil
			case <-rctx.Done():
				return rctx.Err()
			}
		})
		close(chunks)
	}()
	res, err := b.n.ReceiveContinue(ctx, owner, func() (*machinev1.ContinueChunk, error) {
		c, ok := <-chunks
		if !ok {
			if err := <-errc; err != nil {
				return nil, err
			}
			return nil, io.EOF
		}
		if h := c.GetHeader(); h != nil {
			h.ProjectId, h.FromMachineName, h.ToMachineName = there.ProjectId, "mac-a", "mac-b"
		}
		if tamper != nil {
			tamper(c)
		}
		return c, nil
	})
	cancel()
	if err != nil {
		a.n.AbortContinue(ctx, cid)
		return nil, cid, err
	}
	_, err = a.n.FinishContinue(ctx, owner, &machinev1.FinishContinueRequest{ContinueId: cid, SessionId: id, ToSessionId: res.Session.SessionId, ToMachineId: b.n.machineID})
	return res.Session, cid, err
}

func continueIDOf(t *testing.T) string {
	cid := "c_" + strings.ToLower(strings.ReplaceAll(t.Name(), "/", "_"))
	return cid[:min(len(cid), 60)]
}

func refsUnder(t *testing.T, repo, prefix string) string {
	return gitIn(t, repo, "for-each-ref", "--format=%(refname)", prefix)
}

// A session that ran two turns, its worktree with staged and unstaged
// changes and untracked files, goes on on another machine: there, a new
// session of its own with the same files, index and events, whose first
// turn's agent is told what came before and that the machine changed; the
// first is archived and points to it, its worktree as it was, and neither
// machine keeps anything of the move.
func TestContinueMovesSession(t *testing.T) {
	a, b := continuePair(t)
	src := a.start("write one.txt first\nsay 1")
	a.wait(src, idle)
	a.send(src, "write two.txt second\nsay 2")
	a.wait(src, idle)
	wt := a.s.ws.Path(src)
	os.WriteFile(filepath.Join(wt, "staged.txt"), []byte("staged\n"), 0o644)
	gitIn(t, wt, "add", "staged.txt")
	os.WriteFile(filepath.Join(wt, "staged.txt"), []byte("staged, then changed\n"), 0o644)
	os.WriteFile(filepath.Join(wt, "a.txt"), []byte("changed, not staged\n"), 0o644)
	os.WriteFile(filepath.Join(wt, "new.txt"), []byte("untracked\n"), 0o644)
	os.WriteFile(filepath.Join(wt, ".gitignore"), []byte("*.log\n"), 0o644)
	os.WriteFile(filepath.Join(wt, "x.log"), []byte("ignored\n"), 0o644)
	os.Remove(filepath.Join(wt, "sub", "b.txt"))
	statusBefore := gitIn(t, wt, "status", "--porcelain")

	moved, cid, err := move(t, a, b, src, false, nil)
	if err != nil {
		t.Fatal(err)
	}
	id := moved.SessionId
	if !strings.HasPrefix(id, "s_"+strings.TrimPrefix(b.n.machineID, "m_")[:8]) || moved.ProjectId != "same" || moved.Agent != "fake" ||
		moved.Status != idle || moved.ContinuedFromSessionId != src || moved.ContinuedFromMachineId != a.n.machineID || moved.Progress.GetTurnCount() != 2 {
		t.Fatalf("the moved session: %v", moved)
	}

	// Its worktree: the same files, the same index; ignored ones stay behind.
	nwt := b.s.ws.Path(id)
	for f, want := range map[string]string{"one.txt": "first\n", "two.txt": "second\n", "staged.txt": "staged, then changed\n", "a.txt": "changed, not staged\n", "new.txt": "untracked\n", ".gitignore": "*.log\n"} {
		if got := readText(t, filepath.Join(nwt, f)); got != want {
			t.Errorf("%s: %q, want %q", f, got, want)
		}
	}
	if _, err := os.Stat(filepath.Join(nwt, "x.log")); err == nil {
		t.Error("an ignored file moved")
	}
	if _, err := os.Stat(filepath.Join(nwt, "sub", "b.txt")); err == nil {
		t.Error("a deleted file came back")
	}
	if got := gitIn(t, nwt, "status", "--porcelain"); got != statusBefore {
		t.Errorf("git status there:\n%s\nhere:\n%s", got, statusBefore)
	}
	if got := gitIn(t, nwt, "show", ":staged.txt"); got != "staged" {
		t.Errorf("staged.txt in the index: %q", got)
	}
	if gitIn(t, nwt, "rev-parse", "HEAD") != gitIn(t, wt, "rev-parse", "HEAD") {
		t.Error("not at the same commit")
	}

	// Its events, then a turn there, told what came before.
	var users []string
	for _, e := range b.events(id) {
		if u := e.GetUserMessage(); u != nil {
			users = append(users, u.Text)
		}
	}
	if len(users) != 2 || !strings.Contains(users[1], "write two.txt") {
		t.Errorf("its events: %q", users)
	}
	b.send(id, "say 3")
	b.wait(id, idle)
	prompt := b.rec.spec(-1).Prompt
	for _, want := range []string{"moved here from machine \"mac-a\"", src, "Turn 1 user: write one.txt first", "Turn 2 assistant: 2", "machine \"mac-b\"", "do not exist here", "say 3"} {
		if !strings.Contains(prompt, want) {
			t.Errorf("the first turn there is not told %q:\n%s", want, prompt)
		}
	}
	if got := b.wait(id, idle).Progress.GetTurnCount(); got != 3 {
		t.Errorf("turns there: %d", got)
	}

	// The first: archived, pointing to it, its worktree as it was.
	was, _ := a.s.Get(owner, src)
	if was.Status != sessionv1.SessionStatus_SESSION_STATUS_ARCHIVED || was.ContinuedToSessionId != id || was.ContinuedToMachineId != b.n.machineID {
		t.Errorf("the first session: %v", was)
	}
	if got := gitIn(t, wt, "status", "--porcelain"); got != statusBefore {
		t.Errorf("its worktree changed:\n%s", got)
	}
	// Nothing of the move left.
	srcProj, _ := a.s.st.Project("demo")
	dstProj, _ := b.s.st.Project("same")
	if r := refsUnder(t, srcProj.Path, "refs/aide/continue/") + refsUnder(t, dstProj.Path, "refs/aide/continue/"); r != "" {
		t.Errorf("refs left: %s", r)
	}
	if a.s.contGet(cid) != nil {
		t.Error("the first machine keeps the move")
	}
	if r := b.s.contGet(cid); r == nil || !r.Made {
		t.Error("the other machine forgot it made the session")
	}
	if ab, _ := b.n.AbortContinue(context.Background(), cid); ab.GetSessionId() != id {
		t.Errorf("asked again whether it made it: %v", ab)
	}
}

// A session that can't move is refused before anything is frozen, with a
// reason; so is a machine that has no project of the same repository, or
// not the agent.
func TestContinueRefusals(t *testing.T) {
	a, b := continuePair(t)
	refused := func(what, key string, err error) {
		t.Helper()
		if err == nil || reason.Of(err) != key {
			t.Errorf("%s: %v, want %s", what, err, key)
		}
	}
	check := func(id string) error {
		_, err := a.n.PrepareContinue(context.Background(), owner, &machinev1.PrepareContinueRequest{SessionId: id, CheckOnly: true})
		return err
	}

	dir := t.TempDir()
	a.inPlaceProject("here", dir)
	inPlace := a.startIn("here", "say hi")
	a.wait(inPlace, idle)
	refused("in place", "continue_in_place", check(inPlace))

	src := a.start("say hi")
	a.wait(src, idle)
	wt := a.s.ws.Path(src)
	merge := gitIn(t, wt, "rev-parse", "--git-path", "MERGE_HEAD")
	if !filepath.IsAbs(merge) {
		merge = filepath.Join(wt, merge)
	}
	os.WriteFile(merge, []byte(gitIn(t, wt, "rev-parse", "HEAD")+"\n"), 0o644)
	refused("mid-merge", "continue_conflict", check(src))
	os.Remove(merge)

	// A changed submodule: a gitlink in the index.
	head := gitIn(t, wt, "rev-parse", "HEAD")
	gitIn(t, wt, "update-index", "--add", "--cacheinfo", "160000,"+head+",mod")
	_, _, err := move(t, a, b, src, false, nil)
	refused("submodule", "continue_submodule", err)
	gitIn(t, wt, "rm", "-q", "--cached", "mod")
	if s, _ := a.s.Get(owner, src); s.Status != idle {
		t.Fatalf("after a refused move: %v", s.Status)
	}
	a.send(src, "say still here")
	a.wait(src, idle)

	// A Git LFS file.
	os.WriteFile(filepath.Join(wt, ".gitattributes"), []byte("*.bin filter=lfs diff=lfs merge=lfs -text\n"), 0o644)
	os.WriteFile(filepath.Join(wt, "x.bin"), []byte("pointer\n"), 0o644)
	_, _, err = move(t, a, b, src, false, nil)
	refused("lfs", "continue_lfs", err)
	os.Remove(filepath.Join(wt, ".gitattributes"))
	os.Remove(filepath.Join(wt, "x.bin"))

	// No project of the same repository there; not the agent there.
	chk, err := a.n.PrepareContinue(context.Background(), owner, &machinev1.PrepareContinueRequest{SessionId: src, CheckOnly: true})
	if err != nil {
		t.Fatal(err)
	}
	_, err = b.n.CheckContinue(context.Background(), &machinev1.CheckContinueRequest{Project: &machinev1.ContinueProject{Roots: []string{strings.Repeat("0", 40)}}, Agent: "fake"})
	refused("no project", "continue_no_project", err)
	_, err = b.n.CheckContinue(context.Background(), &machinev1.CheckContinueRequest{Project: chk.Project, Agent: "nope"})
	refused("no agent", "continue_no_agent", err)
	if len(b.s.Counts()) != 0 {
		t.Errorf("sessions there: %v", b.s.Counts())
	}
}

// A snapshot damaged on its way is refused: the other machine keeps nothing
// of it (no session, events, worktree, branch or ref) and the session goes
// on where it was, taking turns again.
func TestContinueDamagedBundle(t *testing.T) {
	a, b := continuePair(t)
	src := a.start("write one.txt first\nsay 1")
	a.wait(src, idle)
	var made string
	_, cid, err := move(t, a, b, src, false, func(c *machinev1.ContinueChunk) {
		if bb := c.GetBundle(); len(bb) > 100 {
			bb[len(bb)/2] ^= 0xff
		}
		if r := b.s.contGet(continueIDOf(t)); r != nil {
			made = r.Session // the session being made
		}
	})
	if connect.CodeOf(err) != connect.CodeDataLoss || reason.Of(err) != "continue_corrupt" {
		t.Fatalf("a damaged snapshot: %v", err)
	}
	if made == "" {
		t.Fatal("never saw the session being made")
	}
	if n, _ := b.s.st.MaxSeq(made); n != 0 {
		t.Errorf("its events stayed: %d", n)
	}
	if b.s.ws.Exists(made) {
		t.Error("its worktree stayed")
	}
	if r, _ := b.s.st.Session(made); r != nil {
		t.Error("the session was made")
	}
	dstProj, _ := b.s.st.Project("same")
	if r := refsUnder(t, dstProj.Path, "refs/aide/") + refsUnder(t, dstProj.Path, "refs/heads/aide/"); r != "" {
		t.Errorf("refs left there: %s", r)
	}
	if b.s.contGet(cid) != nil || a.s.contGet(cid) != nil {
		t.Error("the move is still kept")
	}
	srcProj, _ := a.s.st.Project("demo")
	if r := refsUnder(t, srcProj.Path, "refs/aide/continue/"); r != "" {
		t.Errorf("refs left here: %s", r)
	}
	a.send(src, "say again")
	if s := a.wait(src, idle); s.ContinuedToSessionId != "" {
		t.Errorf("it points elsewhere: %v", s)
	}
}

// While it moves, the session takes no turns; a move nobody finishes is
// undone after a while, as one aided restarted in the middle of.
func TestContinueFrozenThenUndone(t *testing.T) {
	a, _ := continuePair(t)
	src := a.start("say 1")
	a.wait(src, idle)
	ctx := context.Background()
	if _, err := a.n.PrepareContinue(ctx, owner, &machinev1.PrepareContinueRequest{SessionId: src, ContinueId: "c_frozen"}); err != nil {
		t.Fatal(err)
	}
	if _, err := a.s.Send(ctx, owner, src, "say 2", nil); reason.Of(err) != "session_continuing" {
		t.Fatalf("a message while it moves: %v", err)
	}
	proj, _ := a.s.st.Project("demo")
	if refsUnder(t, proj.Path, "refs/aide/continue/") == "" {
		t.Fatal("no snapshot")
	}
	a.s.sweepContinues(ctx, time.Now().Add(continueIdle-time.Minute))
	if a.s.contGet("c_frozen") == nil {
		t.Fatal("undone too soon")
	}
	a.s.sweepContinues(ctx, time.Now().Add(continueIdle+time.Minute))
	if a.s.contGet("c_frozen") != nil || refsUnder(t, proj.Path, "refs/aide/continue/") != "" {
		t.Fatal("not undone")
	}
	a.send(src, "say 2")
	a.wait(src, idle)

	// aided restarted mid-move: nothing is frozen, the snapshot goes.
	if _, err := a.n.PrepareContinue(ctx, owner, &machinev1.PrepareContinueRequest{SessionId: src, ContinueId: "c_restart"}); err != nil {
		t.Fatal(err)
	}
	a.s.RecoverContinues(ctx)
	if a.s.contGet("c_restart") != nil || refsUnder(t, proj.Path, "refs/aide/continue/") != "" {
		t.Fatal("not undone on restart")
	}
}

// A turn in progress is waited for, or interrupted when asked.
func TestContinueWaitsForTheTurn(t *testing.T) {
	a, b := continuePair(t)
	src := a.start("say 1")
	a.wait(src, idle)
	a.send(src, "sleep 700ms\nwrite late.txt late\nsay 2")
	a.wait(src, sessionv1.SessionStatus_SESSION_STATUS_RUNNING)
	moved, _, err := move(t, a, b, src, false, nil)
	if err != nil {
		t.Fatal(err)
	}
	if got := readText(t, filepath.Join(b.s.ws.Path(moved.SessionId), "late.txt")); got != "late\n" || moved.Progress.GetTurnCount() != 2 {
		t.Errorf("the turn it waited for: %q, %d turns", got, moved.Progress.GetTurnCount())
	}

	src = a.start("say 1")
	a.wait(src, idle)
	a.send(src, "sleep 30s\nsay never")
	a.wait(src, sessionv1.SessionStatus_SESSION_STATUS_RUNNING)
	start := time.Now()
	if _, _, err := move(t, a, b, src, true, nil); err != nil {
		t.Fatal(err)
	}
	if time.Since(start) > 15*time.Second {
		t.Error("waited instead of interrupting")
	}
}

func TestNormalizeOrigin(t *testing.T) {
	for _, u := range []string{
		"https://example.com/Owner/Repo.git",
		"https://user@example.com/owner/repo",
		"git@example.com:owner/repo.git",
		"ssh://git@example.com:22/owner/repo.git/",
		"example.com:owner/repo",
	} {
		if got := normalizeOrigin(u); got != "example.com/owner/repo" {
			t.Errorf("%s: %q", u, got)
		}
	}
	if normalizeOrigin("") != "" {
		t.Error("none")
	}
}
