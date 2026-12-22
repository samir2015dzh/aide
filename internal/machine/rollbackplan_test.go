package machine

import (
	"context"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"runtime"
	"slices"
	"strings"
	"testing"

	"connectrpc.com/connect"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/provider"
	"github.com/samir2015dzh/aide/internal/reason"
)

var ownerP = &Principal{Kind: PrincipalOwner}

// previewed is a session of the owner's after three turns, for the tests of
// a rollback's preview (工单 #310).
type previewed struct {
	*harness
	id, wt string
}

func newPreviewed(t *testing.T, turns ...string) *previewed {
	t.Helper()
	h := newHarness(t, DefaultLimits())
	h.p = ownerP
	id := h.start(turns[0])
	h.wait(id, idle)
	for _, m := range turns[1:] {
		h.send(id, m)
		h.wait(id, idle)
	}
	return &previewed{h, id, h.s.ws.Path(id)}
}

func (h *previewed) write(name, text string) {
	h.t.Helper()
	p := filepath.Join(h.wt, filepath.FromSlash(name))
	if err := os.MkdirAll(filepath.Dir(p), 0o755); err != nil {
		h.t.Fatal(err)
	}
	if err := os.WriteFile(p, []byte(text), 0o644); err != nil {
		h.t.Fatal(err)
	}
}

func (h *previewed) remove(name string) {
	h.t.Helper()
	if err := os.RemoveAll(filepath.Join(h.wt, name)); err != nil {
		h.t.Fatal(err)
	}
}

func (h *previewed) git(args ...string) string {
	h.t.Helper()
	out, err := git(context.Background(), h.wt, args...)
	if err != nil {
		h.t.Fatal(err)
	}
	return strings.TrimSpace(out)
}

func (h *previewed) preview(turn uint32) *sessionv1.RollbackPreview {
	h.t.Helper()
	p, err := h.s.PreviewRollback(context.Background(), h.p, &sessionv1.PreviewRollbackRequest{SessionId: h.id, Turn: turn})
	if err != nil {
		h.t.Fatal(err)
	}
	return p
}

func (h *previewed) back(turn uint32, token string, deleteNew bool) error {
	_, err := h.s.Rollback(context.Background(), h.p, &sessionv1.RollbackSessionRequest{SessionId: h.id, Turn: turn, PreviewToken: token, DeleteNewFiles: deleteNew})
	return err
}

// files is every file of the worktree and what it holds.
func (h *previewed) files() map[string]string {
	h.t.Helper()
	out := map[string]string{}
	err := filepath.WalkDir(h.wt, func(p string, d fs.DirEntry, err error) error {
		rel, _ := filepath.Rel(h.wt, p)
		if err != nil || d.IsDir() || rel == ".git" {
			return err
		}
		if d.Type()&fs.ModeSymlink != 0 {
			to, err := os.Readlink(p)
			out[filepath.ToSlash(rel)] = "-> " + to
			return err
		}
		b, err := os.ReadFile(p)
		out[filepath.ToSlash(rel)] = lf(string(b))
		return err
	})
	if err != nil {
		h.t.Fatal(err)
	}
	return out
}

func shown(files []*sessionv1.RollbackFile) (out []string) {
	for _, f := range files {
		s := strings.ToLower(strings.TrimPrefix(f.Change.String(), "ROLLBACK_FILE_CHANGE_")) + " " + f.Path
		if f.Uncommitted {
			s += " (uncommitted)"
		}
		if f.InTheWay {
			s += " (in the way)"
		}
		out = append(out, s)
	}
	return out
}

func same(t *testing.T, what string, got []string, want ...string) {
	t.Helper()
	if !slices.Equal(got, want) {
		t.Fatalf("%s:\n got %q\nwant %q", what, got, want)
	}
}

// asPreviewed checks that what became of the worktree's files is the
// preview, item by item, and nothing else.
func asPreviewed(t *testing.T, p *sessionv1.RollbackPreview, before, after map[string]string, deleteNew bool) {
	t.Helper()
	want := map[string]string{}
	for _, f := range slices.Concat(p.Changed, p.Removed) {
		if f.Change != unstaged {
			want[f.Path] = strings.ToLower(strings.TrimPrefix(f.Change.String(), "ROLLBACK_FILE_CHANGE_"))
		}
	}
	if deleteNew {
		for _, f := range p.NewFiles {
			want[f.Path] = strings.ToLower(strings.TrimPrefix(f.Change.String(), "ROLLBACK_FILE_CHANGE_"))
		}
	}
	got := map[string]string{}
	for f, b := range before {
		if a, ok := after[f]; !ok {
			got[f] = "deleted"
		} else if a != b {
			got[f] = "reverted"
		}
	}
	for f := range after {
		if _, ok := before[f]; !ok {
			got[f] = "restored"
		}
	}
	if fmt.Sprint(got) != fmt.Sprint(want) {
		t.Fatalf("what the rollback did:\n got %v\nwant %v", got, want)
	}
}

// The files a crashed turn left, which no snapshot holds, survive a
// rollback, staged or not (工单 #310): git clean and git checkout -f would
// delete them.
func TestRollbackKeepsACrashedTurnsFiles(t *testing.T) {
	h := newPreviewed(t, "write a.txt one\nsay 1", "write b.txt two\nsay 2")
	// aided goes down during turn 3: its files are never snapshotted.
	h.send(h.id, "write new/c.txt three\nwrite staged.txt four\nwrite b.txt five\nsleep 60s")
	h.wait(h.id, sessionv1.SessionStatus_SESSION_STATUS_RUNNING)
	waitFor(t, "the turn's files", func() bool {
		b, _ := os.ReadFile(filepath.Join(h.wt, "b.txt"))
		return string(b) == "five\n"
	})
	h.git("add", "staged.txt")
	h.restart()
	h.wait(h.id, sessionv1.SessionStatus_SESSION_STATUS_CRASHED)

	p := h.preview(1)
	same(t, "changed", shown(p.Changed), "deleted b.txt (uncommitted)")
	same(t, "removed", shown(p.Removed))
	same(t, "new", shown(p.NewFiles), "deleted new/c.txt (uncommitted)", "deleted staged.txt (uncommitted)")
	before := h.files()
	if err := h.back(1, "", false); err != nil { // as an app without previews asks
		t.Fatal(err)
	}
	after := h.files()
	asPreviewed(t, p, before, after, false)
	if after["new/c.txt"] != "three\n" || after["staged.txt"] != "four\n" || after["a.txt"] != "one\n" {
		t.Fatalf("after the rollback: %v", after)
	}
	same(t, "git status", strings.Split(h.git("status", "--porcelain", "-uall"), "\n"), "?? new/c.txt", "?? staged.txt")
	// The next turn's fresh conversation is told of them.
	h.finish("say 2")
	if p := h.rec.spec(-1).Prompt; !strings.Contains(p, "untracked files made since, which were kept") {
		t.Fatalf("the next turn's start: %q", p)
	}
}

// restart stops the machine as it is, a turn running, and opens it again.
func (h *previewed) restart() {
	h.t.Helper()
	h.n.Close()
	n, err := Open(Config{DataDir: filepath.Dir(h.s.ws.root), Providers: map[string]provider.Provider{"fake": h.rec}, Limits: DefaultLimits()})
	if err != nil {
		h.t.Fatal(err)
	}
	h.n, h.s = n, n.sessions // closed at the end in the first one's place
	if err := h.s.Recover(); err != nil {
		h.t.Fatal(err)
	}
}

// everyCase puts the worktree in every state a preview tells apart.
func everyCase(t *testing.T) *previewed {
	h := newPreviewed(t,
		"write .gitignore *.log\nwrite a.txt one\nwrite back.txt one\nwrite gone.txt one\nwrite staged.txt one\nwrite same.txt one\nwrite was.txt one\nsay 1",
		"write a.txt two\nwrite b.txt two\nwrite dir/c.txt two\nwrite held.txt two\nwrite edited.txt two\nsay 2")
	h.remove("back.txt")
	h.remove("same.txt")
	h.remove("was.txt")
	h.write("dir/c.txt", "three\n")
	h.git("add", "-A")
	h.finish("write z.txt three\nsay 3")

	h.write("debug.log", "ignored\n")
	h.write("edited.txt", "mine\n") // tracked, changed since
	h.remove("gone.txt")            // tracked, deleted since
	h.write("staged.txt", "staged\n")
	h.git("add", "staged.txt")
	h.write("staged.txt", "one\n") // as the target has it: only the staging is lost
	h.git("rm", "-q", "--cached", "held.txt")
	h.write("same.txt", "one\n") // untracked, as the target has it
	h.write("own.txt", "mine\n")
	h.write("deep/er/own.txt", "mine\n")
	h.write("held-not.txt", "x\n")
	h.git("add", "held-not.txt")
	return h
}

func (h *previewed) finish(message string) {
	h.t.Helper()
	h.send(h.id, message)
	h.wait(h.id, idle)
}

// A preview lists each file with what becomes of it, and that is what the
// rollback does, whether or not the owner has the new files deleted too.
func TestRollbackPreviewIsWhatHappens(t *testing.T) {
	for _, deleteNew := range []bool{false, true} {
		t.Run(fmt.Sprintf("deleteNew=%v", deleteNew), func(t *testing.T) {
			h := everyCase(t)
			before, status := h.files(), h.git("status", "--porcelain")
			p := h.preview(1)
			same(t, "changed", shown(p.Changed),
				"reverted a.txt", "deleted b.txt", "restored back.txt", "deleted dir/c.txt", "deleted edited.txt (uncommitted)",
				"restored gone.txt", "unstaged staged.txt (uncommitted)", "restored was.txt", "deleted z.txt")
			same(t, "removed", shown(p.Removed), "deleted held.txt")
			same(t, "new", shown(p.NewFiles), "deleted deep/er/own.txt (uncommitted)", "deleted held-not.txt (uncommitted)", "deleted own.txt (uncommitted)")
			if p.Turn != 1 || p.ChangedCount != 9 || p.UncommittedCount != 2 || p.RemovedCount != 1 || p.NewCount != 3 || p.InTheWayCount != 0 {
				t.Fatalf("counts: %v", p)
			}
			if fmt.Sprint(h.files()) != fmt.Sprint(before) || h.git("status", "--porcelain") != status {
				t.Fatal("the preview changed the worktree")
			}
			if err := h.back(1, p.Token, deleteNew); err != nil {
				t.Fatal(err)
			}
			after := h.files()
			asPreviewed(t, p, before, after, deleteNew)
			if after["debug.log"] != "ignored\n" {
				t.Fatalf("the ignored file: %v", after)
			}
			if _, err := os.Stat(filepath.Join(h.wt, "deep")); deleteNew != os.IsNotExist(err) {
				t.Fatalf("the folder of a deleted file: %v", err)
			}
		})
	}
}

// Whatever changed since the preview stops the rollback, before anything is
// touched; a new preview goes through (工单 #310).
func TestRollbackPreviewGoesStale(t *testing.T) {
	h := everyCase(t)
	for _, c := range []struct {
		name string
		do   func()
	}{
		{"an untracked file's content, its size kept", func() { h.write("own.txt", "MINE\n") }},
		{"a changed file's content", func() { h.write("edited.txt", "MINE\n") }},
		{"a file no change was listed for", func() { h.write(".gitignore", "*.log\n*.tmp\n") }},
		{"a new file", func() { h.write("another.txt", "x\n") }},
		{"what is staged", func() { h.git("add", "own.txt") }},
		{"a file gone", func() { h.remove("own.txt") }},
		{"HEAD", func() {
			h.git("-c", "user.name=x", "-c", "user.email=x@example.com", "commit", "-q", "--allow-empty", "-m", "x")
		}},
	} {
		p := h.preview(1)
		c.do()
		before := h.files()
		err := h.back(1, p.Token, true)
		if reason.Of(err) != "rollback_preview_stale" || connect.CodeOf(err) != connect.CodeFailedPrecondition {
			t.Fatalf("after %s: %v", c.name, err)
		}
		if fmt.Sprint(h.files()) != fmt.Sprint(before) {
			t.Fatalf("after %s: the refused rollback touched files", c.name)
		}
	}
	p := h.preview(1)
	if h.preview(1).Token != p.Token {
		t.Fatal("two previews of the same worktree differ")
	}
	if h.preview(2).Token == p.Token {
		t.Fatal("previews of two targets have one token")
	}
	if err := h.back(2, p.Token, false); reason.Of(err) != "rollback_preview_stale" {
		t.Fatalf("to a target not previewed: %v", err)
	}
	if err := h.back(1, p.Token, false); err != nil {
		t.Fatal(err)
	}
}

// A file no snapshot holds, where the target has one, is never overwritten
// unasked: the rollback is refused until the owner says so (工单 #310).
func TestRollbackNewFileInTheWay(t *testing.T) {
	h := newPreviewed(t, "write a.txt one\nwrite s.txt one\nwrite d/x.txt one\nwrite f one\nwrite i.txt one\nsay 1", "say 2")
	for _, f := range []string{"a.txt", "s.txt", "d", "f", "i.txt"} {
		h.remove(f)
	}
	h.write(".gitignore", "i.txt\nf/ignored\n")
	h.finish("write other.txt x\nsay 3")
	h.write("a.txt", "mine\n")
	h.write("s.txt", "mine\n")
	h.git("add", "s.txt")
	h.write("d", "a file where the target has a folder\n")
	h.write("f/new.txt", "in a folder where the target has a file\n")
	h.write("f/ignored", "mine\n")
	h.write("i.txt", "ignored now, a file of the target's\n")

	p := h.preview(1)
	same(t, "new", shown(p.NewFiles), "reverted a.txt (uncommitted) (in the way)", "deleted d (uncommitted) (in the way)",
		"deleted f/ignored (uncommitted) (in the way)", "deleted f/new.txt (uncommitted) (in the way)",
		"reverted i.txt (uncommitted) (in the way)", "reverted s.txt (uncommitted) (in the way)")
	same(t, "changed", shown(p.Changed), "deleted .gitignore", "restored d/x.txt", "restored f", "deleted other.txt")
	if p.InTheWayCount != 6 {
		t.Fatalf("in the way: %d", p.InTheWayCount)
	}
	before, branch := h.files(), h.git("rev-parse", "HEAD")
	for _, token := range []string{p.Token, ""} {
		if err := h.back(1, token, false); reason.Of(err) != "rollback_files_in_the_way" || !strings.Contains(err.Error(), `"a.txt" and 5 more`) {
			t.Fatalf("over files in the way: %v", err)
		}
	}
	if fmt.Sprint(h.files()) != fmt.Sprint(before) || h.git("rev-parse", "HEAD") != branch || h.git("diff", "--cached", "--name-only") != "s.txt" {
		t.Fatal("the refused rollback changed something")
	}
	if err := h.back(1, p.Token, true); err != nil {
		t.Fatal(err)
	}
	after := h.files()
	asPreviewed(t, p, before, after, true)
	if after["a.txt"] != "one\n" || after["d/x.txt"] != "one\n" || after["f"] != "one\n" || after["i.txt"] != "one\n" {
		t.Fatalf("after the rollback: %v", after)
	}
}

// A repository of its own is never cleaned, and one where the target has a
// file stops the rollback, whatever the owner says.
func TestRollbackLeavesNestedRepositories(t *testing.T) {
	h := newPreviewed(t, "write a one\nsay 1", "say 2")
	h.remove("a")
	h.finish("write b two\nsay 3")
	h.write("nested/k", "mine\n")
	h.git("init", "-q", "nested")
	p := h.preview(1)
	same(t, "new", shown(p.NewFiles))
	h.write("a/k", "mine\n")
	h.git("init", "-q", "a")
	_, err := h.s.PreviewRollback(context.Background(), h.p, &sessionv1.PreviewRollbackRequest{SessionId: h.id, Turn: 1})
	if reason.Of(err) != "rollback_repository_in_the_way" {
		t.Fatalf("over a repository: %v", err)
	}
	h.remove("a")
	if err := h.back(1, h.preview(1).Token, true); err != nil {
		t.Fatal(err)
	}
	if f := h.files(); f["nested/k"] != "mine\n" || f["a"] != "one\n" {
		t.Fatalf("after the rollback: %v", f)
	}
}

// Names git quotes, and those that look like its options or patterns, are
// listed as they are and handled exactly.
func TestRollbackOddNames(t *testing.T) {
	names := []string{"-rf", "a b.txt", "[a].txt", "中文 名.txt", "空 格/é.txt"}
	if runtime.GOOS != "windows" {
		names = append(names, "\"q\"\t.txt", ":(glob)**", "new\nline.txt", "*")
	}
	slices.Sort(names)
	h := newPreviewed(t, "write keep.txt one\nsay 1", "write x.txt two\nsay 2")
	for _, n := range names {
		h.write(n, "mine\n")
	}
	for _, staged := range []bool{false, true} {
		if staged {
			h.git("add", "-A")
		}
		p := h.preview(1)
		var got []string
		for _, f := range p.NewFiles {
			got = append(got, f.Path)
		}
		same(t, fmt.Sprintf("new, staged %v", staged), got, names...)
	}
	if err := h.back(1, h.preview(1).Token, false); err != nil {
		t.Fatal(err)
	}
	after := h.files()
	for _, n := range names {
		if after[n] != "mine\n" {
			t.Fatalf("%q: %v", n, after)
		}
	}
	h.finish("write x.txt three\nsay 2") // a snapshot holds them now
	p := h.preview(1)
	if len(p.NewFiles) != 0 || int(p.ChangedCount) != len(names)+1 {
		t.Fatalf("once snapshotted: %v", p)
	}
	h.git("rm", "-q", "-r", "--cached", ".")
	p = h.preview(1)
	if int(p.RemovedCount) != len(names)+1 || len(p.NewFiles) != 0 {
		t.Fatalf("held by a snapshot, untracked: %v", p)
	}
	before := h.files()
	if err := h.back(1, p.Token, false); err != nil {
		t.Fatal(err)
	}
	asPreviewed(t, p, before, h.files(), false)
}

// A long list is cut, its count whole; what is not listed is kept all the same.
func TestRollbackPreviewCapped(t *testing.T) {
	h := newPreviewed(t, "write a.txt one\nsay 1", "write a.txt two\nsay 2")
	const n = rollbackListed + 50
	for i := range n {
		h.write(fmt.Sprintf("many/%04d.txt", i), "mine\n")
	}
	p := h.preview(1)
	if len(p.NewFiles) != rollbackListed || p.NewCount != n {
		t.Fatalf("listed %d of %d", len(p.NewFiles), p.NewCount)
	}
	if err := h.back(1, p.Token, false); err != nil {
		t.Fatal(err)
	}
	if f := h.files(); len(f) < n || f["many/0249.txt"] != "mine\n" {
		t.Fatalf("kept %d files", len(f))
	}
}

// Deleting what no snapshot holds is the owner's to say, after a preview;
// a preview is refused where the rollback is; and a snapshot that cannot be
// read stops both before a file is touched.
func TestRollbackPreviewRefused(t *testing.T) {
	h := newPreviewed(t, "write a.txt one-310\nsay 1", "write a.txt two-310\nsay 2")
	ctx := context.Background()
	h.write("own.txt", "mine\n")
	h.write("a.txt", "edited\n")
	p := h.preview(1)
	if err := h.back(1, "", true); connect.CodeOf(err) != connect.CodeInvalidArgument {
		t.Fatalf("without a preview: %v", err)
	}
	client := &Principal{Kind: PrincipalClient, ClientID: "c_test"}
	if _, err := h.s.Rollback(ctx, client, &sessionv1.RollbackSessionRequest{SessionId: h.id, Turn: 1, PreviewToken: p.Token, DeleteNewFiles: true}); connect.CodeOf(err) != connect.CodePermissionDenied {
		t.Fatalf("an agent: %v", err)
	}
	preview := func(turn uint32) error {
		_, err := h.s.PreviewRollback(ctx, h.p, &sessionv1.PreviewRollbackRequest{SessionId: h.id, Turn: turn})
		return err
	}
	if err := preview(2); connect.CodeOf(err) != connect.CodeInvalidArgument {
		t.Fatalf("of the last turn: %v", err)
	}
	blob := h.git("rev-parse", "HEAD~1:a.txt")
	objects := h.git("rev-parse", "--path-format=absolute", "--git-path", "objects")
	if err := os.Remove(filepath.Join(objects, blob[:2], blob[2:])); err != nil {
		t.Fatal(err)
	}
	before := h.files()
	if err := preview(1); reason.Of(err) != "checkpoint_unavailable" {
		t.Fatalf("of a snapshot that cannot be read: %v", err)
	}
	if err := h.back(1, "", false); reason.Of(err) != "checkpoint_unavailable" {
		t.Fatalf("to a snapshot that cannot be read: %v", err)
	}
	if fmt.Sprint(h.files()) != fmt.Sprint(before) {
		t.Fatalf("the failed rollback changed files: %v", h.files())
	}
	h.send(h.id, "sleep 10s")
	h.wait(h.id, sessionv1.SessionStatus_SESSION_STATUS_RUNNING)
	if err := preview(0); reason.Of(err) != "turn_in_progress" {
		t.Fatalf("while a turn runs: %v", err)
	}
	h.s.Interrupt(ctx, h.p, h.id)
	h.wait(h.id, idle)
}

// A partial clone fetches a snapshot's files when the checkout needs them:
// that they are not there yet does not stop a rollback.
func TestReadableInAPartialClone(t *testing.T) {
	repo, clone := testRepo(t), filepath.Join(t.TempDir(), "clone")
	ctx := context.Background()
	if _, err := git(ctx, repo, "config", "uploadpack.allowFilter", "true"); err != nil {
		t.Fatal(err)
	}
	if _, err := git(ctx, repo, "clone", "-q", "--no-checkout", "--filter=blob:none", "file://"+filepath.ToSlash(repo), clone); err != nil {
		t.Fatal(err)
	}
	if missingObjects(ctx, clone, "HEAD") == "" {
		t.Skip("git cloned everything")
	}
	if err := readable(ctx, clone, "HEAD"); err != nil {
		t.Fatal(err)
	}
	if _, err := git(ctx, clone, "config", "--unset", "remote.origin.promisor"); err != nil {
		t.Fatal(err)
	}
	if err := readable(ctx, clone, "HEAD"); err == nil {
		t.Fatal("missing objects of a whole clone")
	}
}

// A checkout that fails once it has begun (here a filter the repository
// requires; the snapshot's objects are all there) leaves the branch, the
// files and the turns where they were (工单 #246), new files included.
func TestRollbackCheckoutFailsMidway(t *testing.T) {
	h := newPreviewed(t, "write a.txt one\nwrite b.txt one\nsay 1", "write a.txt two\nwrite b.txt two\nsay 2")
	h.write("mine.txt", "mine\n")
	h.write("staged.txt", "staged\n")
	h.git("add", "staged.txt")
	attrs := filepath.Join(t.TempDir(), "attributes")
	if err := os.WriteFile(attrs, []byte("b.txt filter=refuses\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	h.git("config", "core.attributesFile", filepath.ToSlash(attrs))
	h.git("config", "filter.refuses.required", "true")
	h.git("config", "filter.refuses.clean", "cat")
	h.git("config", "filter.refuses.smudge", `sh -c 'c=$(cat); case "$c" in one*) exit 1;; esac; printf "%s\n" "$c"'`)
	before, head, branch := h.files(), h.git("rev-parse", "HEAD"), h.git("symbolic-ref", "HEAD")
	p := h.preview(1)
	err := h.back(1, p.Token, false)
	if err == nil {
		t.Fatal("rolled back all the same")
	}
	t.Log(err)
	if got := h.files(); fmt.Sprint(got) != fmt.Sprint(before) {
		t.Fatalf("files: %q, were %q", got, before)
	}
	if got := h.git("rev-parse", "HEAD"); got != head || h.git("symbolic-ref", "HEAD") != branch || h.git("rev-parse", branch) != head {
		t.Fatalf("HEAD: %s, was %s", got, head)
	}
	if s, _ := h.s.st.Session(h.id); s.Progress.GetTurnCount() != 2 {
		t.Fatalf("turns: %d", s.Progress.GetTurnCount())
	}
	// Once it can be written, the rollback goes through.
	h.git("config", "filter.refuses.smudge", "cat")
	if err := h.back(1, h.preview(1).Token, false); err != nil {
		t.Fatal(err)
	}
	if got := h.files(); got["b.txt"] != before["b.txt"] && got["mine.txt"] == "mine\n" && got["staged.txt"] == "staged\n" {
		return
	}
	t.Fatalf("after: %q", h.files())
}
