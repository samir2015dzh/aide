package machine

import (
	"context"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
	"time"

	"connectrpc.com/connect"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/reason"
)

// review reads a session's changes as the owner.
func (h *harness) review(id string) (*sessionv1.GetDiffResponse, error) {
	return h.s.Diff(context.Background(), &Principal{Kind: PrincipalOwner}, &sessionv1.GetDiffRequest{SessionId: id})
}

// oldRepo is testRepo, its commit made well before any session.
func oldRepo(t *testing.T) string {
	t.Helper()
	old := time.Now().Add(-time.Hour).Format(time.RFC3339)
	t.Setenv("GIT_COMMITTER_DATE", old)
	t.Setenv("GIT_AUTHOR_DATE", old)
	repo := testRepo(t)
	os.Unsetenv("GIT_COMMITTER_DATE")
	os.Unsetenv("GIT_AUTHOR_DATE")
	return repo
}

// commitIn commits a file some seconds from now: after the session's start,
// which commit times tell to the second.
func commitIn(t *testing.T, repo, name, text string) {
	t.Helper()
	t.Setenv("GIT_COMMITTER_DATE", time.Now().Add(10*time.Second).Format(time.RFC3339))
	defer os.Unsetenv("GIT_COMMITTER_DATE")
	if err := os.WriteFile(filepath.Join(repo, name), []byte(text), 0o644); err != nil {
		t.Fatal(err)
	}
	gitOut(t, repo, "add", "--", name)
	gitOut(t, repo, "-c", "user.name=a", "-c", "user.email=a@example.com", "commit", "-q", "-m", name)
}

// A project folder that only holds repositories, and a session whose work is
// in one outside it (工单 #314): its changes since it began, committed or not,
// are that repository's, and nothing in it is touched. The rest say why.
func TestReviewInPlaceSession(t *testing.T) {
	h := newHarness(t, DefaultLimits())
	box, repo, other := t.TempDir(), oldRepo(t), oldRepo(t)
	h.inPlaceProject("box", box)

	id := h.startIn("box", "write a.txt hi\nsay done")
	h.wait(id, idle)
	_, err := h.review(id)
	if reason.Of(err) != "review_not_git" || connect.CodeOf(err) != connect.CodeFailedPrecondition || !strings.Contains(err.Error(), box) {
		t.Fatalf("no repository: %v", err)
	}

	h.send(id, "write "+filepath.Join(other, "side.txt")+" s\nwrite "+filepath.Join(repo, "改动.txt")+" new\nsay done")
	h.wait(id, idle)
	commitIn(t, repo, "committed.txt", "c\n")
	before := gitOut(t, repo, "status", "--porcelain")
	d, err := h.review(id)
	if err != nil {
		t.Fatal(err)
	}
	if !samePath(d.Repository, repo) || len(d.OtherRepositories) != 1 || !samePath(d.OtherRepositories[0], other) {
		t.Fatalf("repository %q, others %q; want %q and %q", d.Repository, d.OtherRepositories, repo, other)
	}
	if d.Stat.FilesChanged != 2 || !strings.Contains(d.Diff, "committed.txt") || !strings.Contains(d.Diff, "+new") || d.BaseCommit == "" {
		t.Fatalf("changes: %v\n%s", d.Stat, d.Diff)
	}
	if after := gitOut(t, repo, "status", "--porcelain"); after != before {
		t.Fatalf("the repository's index changed:\n%s\n%s", before, after)
	}
	// Read again unchanged it is the same; changed, another.
	again, err := h.review(id)
	if err != nil || again.HeadCommit != d.HeadCommit {
		t.Fatalf("read again: %v %v", again.GetHeadCommit(), err)
	}
	os.WriteFile(filepath.Join(repo, "committed.txt"), []byte("changed since\n"), 0o644)
	if again, err = h.review(id); err != nil || again.HeadCommit == d.HeadCommit {
		t.Fatalf("changed: %v %v", again.GetHeadCommit(), err)
	}

	// Another's session there stays unread to a client.
	if _, err := h.s.Diff(context.Background(), h.p, &sessionv1.GetDiffRequest{SessionId: id}); connect.CodeOf(err) != connect.CodeFailedPrecondition {
		t.Fatalf("a client: %v", err)
	}

	// The folder gone.
	os.Rename(box, box+"-gone")
	os.Rename(repo, repo+"-gone")
	os.Rename(other, other+"-gone")
	if _, err := h.review(id); reason.Of(err) != "review_folder_gone" {
		t.Fatalf("folder gone: %v", err)
	}
}

// A project's own repository worked in place is the one reviewed, wherever
// else the session wrote; a repository that began with it is all new; one git
// can't read says what git said.
func TestReviewInPlaceRepository(t *testing.T) {
	h := newHarness(t, DefaultLimits())
	repo, other := oldRepo(t), oldRepo(t)
	h.inPlaceProject("app", repo)
	id := h.startIn("app", "write feature.txt new\nwrite "+filepath.Join(other, "side.txt")+" s\nsay done")
	h.wait(id, idle)
	d, err := h.review(id)
	if err != nil || !samePath(d.Repository, repo) || d.Stat.FilesChanged != 1 || !strings.Contains(d.Diff, "feature.txt") {
		t.Fatalf("%v %v", d, err)
	}

	fresh := t.TempDir()
	h.inPlaceProject("fresh", fresh)
	id = h.startIn("fresh", "write first.txt one\nsay done")
	h.wait(id, idle)
	gitOut(t, fresh, "init", "-q")
	if d, err = h.review(id); err != nil || d.Stat.FilesChanged != 1 || !strings.Contains(d.Diff, "+one") {
		t.Fatalf("no commit yet: %v %v", d, err)
	}
	os.WriteFile(filepath.Join(fresh, ".git", "HEAD"), []byte("nonsense"), 0o644)
	if _, err = h.review(id); reason.Of(err) != "review_git_failed" {
		t.Fatalf("a broken repository: %v", err)
	}
}

// A file changed in the moment the index was written, to the same size, is
// a change: git tells by the index's own time, which its copy keeps.
func TestReviewSeesAChangeOfTheSameMoment(t *testing.T) {
	repo := oldRepo(t)
	gitOut(t, repo, "config", "core.trustctime", "false")
	f, idx, at := filepath.Join(repo, "plc.txt"), filepath.Join(repo, ".git", "index"), time.Now().Add(-time.Minute)
	write := func(text string) {
		t.Helper()
		if err := os.WriteFile(f, []byte(text), 0o644); err != nil {
			t.Fatal(err)
		}
		if err := os.Chtimes(f, at, at); err != nil {
			t.Fatal(err)
		}
	}
	write("one\n")
	gitOut(t, repo, "add", "plc.txt")
	gitOut(t, repo, "-c", "user.name=a", "-c", "user.email=a@example.com", "commit", "-q", "-m", "plc")
	write("two\n")
	if err := os.Chtimes(idx, at, at); err != nil {
		t.Fatal(err)
	}
	d, err := workingTreeDiff(context.Background(), repo, time.Now().Add(time.Hour), &sessionv1.GetDiffRequest{})
	if err != nil || !strings.Contains(d.Diff, "+two") {
		t.Fatalf("%v %v", d, err)
	}
}

// A worktree session whose project's git is gone says so, not that a
// snapshot is missing.
func TestReviewProjectNoLongerGit(t *testing.T) {
	h := newHarness(t, DefaultLimits())
	id := h.start("write a.txt one\nsay done")
	h.wait(id, idle)
	if _, err := h.review(id); err != nil {
		t.Fatal(err)
	}
	proj, err := h.s.st.Project("demo")
	if err != nil || proj == nil {
		t.Fatal(proj, err)
	}
	os.Rename(filepath.Join(proj.Path, ".git"), filepath.Join(proj.Path, "git-gone"))
	if _, err := h.review(id); reason.Of(err) != "review_not_git" {
		t.Fatalf("no longer git: %v", err)
	}
}

func TestToolPlaces(t *testing.T) {
	call := func(kind, sum string) *sessionv1.ToolCall { return &sessionv1.ToolCall{Kind: kind, Summary: sum} }
	for _, c := range []struct {
		tc          *sessionv1.ToolCall
		edits, dirs []string
	}{
		{call("edit", "/w/a b/x.go"), []string{"/w/a b/x.go"}, nil},
		{call("edit", "/w/x.go, rel/y.go"), []string{"/w/x.go", "rel/y.go"}, nil},
		{call("edit", "Edit `/w/杂 七/x.go`"), []string{"/w/杂 七/x.go"}, nil},
		{call("edit", "Editing files"), nil, nil},
		{call("read", "/w/x.go"), nil, nil},
		{call("shell", `cd "/w/a b" && go test ./... ; git -C ../y status; git -c a.b=c log`), nil, []string{"/w/a b", "../y"}},
		{call("shell", "cd - && cd $HOME && cd ~/x && echo abcd e"), nil, nil},
		{call("shell", "Set-Location -LiteralPath 'D:\\w'\ncd /d D:\\z"), nil, []string{`D:\w`, `D:\z`}},
		{call("other", `{"file_path":"/w/x.go","old_string":"a","new_string":"b"}`), []string{"/w/x.go"}, nil},
		{call("other", `{"path":"/w/x.go"}`), nil, nil},
		{call("other", `{"command":"cd sub; ls","workdir":"/w"}`), nil, []string{"/w", "sub"}},
	} {
		if e, d := toolPlaces(c.tc); !slices.Equal(e, c.edits) || !slices.Equal(d, c.dirs) {
			t.Errorf("%s %q: %q %q, want %q %q", c.tc.Kind, c.tc.Summary, e, d, c.edits, c.dirs)
		}
	}
}
