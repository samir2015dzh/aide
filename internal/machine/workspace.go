package machine

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"github.com/samir2015dzh/aide/internal/legacy"
	"github.com/samir2015dzh/aide/internal/provider"
	"github.com/samir2015dzh/aide/internal/shellenv"
	"github.com/samir2015dzh/aide/pkg/metrics"
	"io"
	"os"
	"path"
	"path/filepath"
	"regexp"
	"runtime"
	"slices"
	"strconv"
	"strings"
	"sync"
	"time"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

// Workspace manages one git worktree per session.
type Workspace struct {
	// none runs sessions in plain empty directories without git (for
	// benchmarking the daemon itself; no snapshots or diffs).
	none  bool
	root  string
	mu    sync.Mutex
	locks map[string]*sync.Mutex
}

func NewWorkspace(root string) *Workspace {
	return &Workspace{root: root, locks: map[string]*sync.Mutex{}}
}

func (w *Workspace) lock(repo string) func() {
	w.mu.Lock()
	l := w.locks[repo]
	if l == nil {
		l = &sync.Mutex{}
		w.locks[repo] = l
	}
	w.mu.Unlock()
	l.Lock()
	return l.Unlock
}

// projectBase is what a new session's worktree starts from: the project's
// default base ref, with HEAD resolved to the branch checked out now (or
// its short commit when detached). In-place projects have none.
func projectBase(ctx context.Context, p Project) string {
	if p.InPlace() {
		return ""
	}
	if p.DefaultBaseRef != "HEAD" {
		return p.DefaultBaseRef
	}
	ctx, cancel := context.WithTimeout(ctx, 5*time.Second)
	defer cancel()
	if b, err := git(ctx, p.Path, "symbolic-ref", "--short", "-q", "HEAD"); err == nil && strings.TrimSpace(b) != "" {
		return strings.TrimSpace(b)
	}
	if c, err := git(ctx, p.Path, "rev-parse", "--short", "HEAD"); err == nil {
		return strings.TrimSpace(c)
	}
	return "HEAD"
}

func git(ctx context.Context, dir string, args ...string) (string, error) {
	ctx, cancel := context.WithTimeout(ctx, 2*time.Minute)
	defer cancel()
	return gitUnlimited(ctx, dir, args...)
}

// gitUnlimited is git without its two minutes, for checkouts: a busy
// machine makes them slow, and stopping one only wastes it. The session's
// start limits them (Limits.StartTimeout).
func gitUnlimited(ctx context.Context, dir string, args ...string) (string, error) {
	out, errb, err := runGit(ctx, dir, os.Environ(), args)
	if err != nil {
		return out, fmt.Errorf("git %s: %w: %s", strings.Join(args, " "), err, errb)
	}
	return out, nil
}

// gitRemote runs a git command that reaches a remote, in the login shell's
// environment (a proxy, an ssh agent). A credential it would prompt for is
// an error, and its error is what git said last.
func gitRemote(ctx context.Context, dir string, args ...string) (string, error) {
	return gitRemoteWithin(ctx, remoteTimeout, dir, args...)
}

// gitRemoteWithin is gitRemote with another limit (0: only ctx's): a clone
// takes as long as the repository is big, and the session's start limits
// it (Limits.StartTimeout).
func gitRemoteWithin(ctx context.Context, limit time.Duration, dir string, args ...string) (string, error) {
	if limit > 0 {
		var cancel context.CancelFunc
		ctx, cancel = context.WithTimeout(ctx, limit)
		defer cancel()
	}
	out, errb, err := runGit(ctx, dir, shellenv.Environ(), args)
	switch {
	case err == nil:
		return out, nil
	case limit > 0 && ctx.Err() == context.DeadlineExceeded:
		return out, fmt.Errorf("no answer in %s", limit)
	case errb != "":
		return out, errors.New(errb[strings.LastIndexByte(errb, '\n')+1:])
	}
	return out, err
}

const remoteTimeout = 2 * time.Minute

var gitOptions = []string{"-c", "core.hooksPath=/dev/null", "-c", "commit.gpgsign=false", "-c", "gc.auto=0", "-c", "maintenance.auto=false"}

// withGitEnv has the git commands run with ctx see env too.
func withGitEnv(ctx context.Context, env ...string) context.Context {
	return context.WithValue(ctx, gitEnvKey{}, env)
}

type gitEnvKey struct{}

func gitEnviron(ctx context.Context, env []string) []string {
	more, _ := ctx.Value(gitEnvKey{}).([]string)
	return append(append(env, more...), "GIT_TERMINAL_PROMPT=0", "GIT_OPTIONAL_LOCKS=0")
}

func runGit(ctx context.Context, dir string, env []string, args []string) (out, errb string, err error) {
	full := append(slices.Clone(gitOptions), args...)
	env = gitEnviron(ctx, env)
	waitStart := time.Now()
	select { // a wait its caller gave up on ends (工单 #239 R-L02)
	case gitSem <- struct{}{}:
	case <-ctx.Done():
		return "", "", ctx.Err()
	}
	mGitWait.Since(waitStart)
	start := time.Now()
	o, e, err := provider.RunCommand(ctx, gitBin(), full, dir, env)
	<-gitSem
	gitHistogram(args).Since(start)
	return string(o), strings.TrimSpace(string(e)), err
}

// gitPage is git's output from byte skip on, at most max bytes of it
// (ended between characters, diffPage), and whether more follows. No more
// than that is ever held (工单 #297 #3): what comes before skip is dropped
// as it comes, and git is stopped once the page and a byte more are in.
func gitPage(ctx context.Context, dir string, skip uint64, max int, args ...string) (string, bool, error) {
	return gitPages(ctx, dir, skip, max, args)
}

// gitPages is gitPage over the output of several git commands, one after
// the other, as if it were one: a page may end in one and the next start
// in another.
func gitPages(ctx context.Context, dir string, skip uint64, max int, cmds ...[]string) (string, bool, error) {
	ctx, cancel := context.WithTimeout(ctx, 2*time.Minute)
	defer cancel()
	select {
	case gitSem <- struct{}{}:
	case <-ctx.Done():
		return "", false, ctx.Err()
	}
	defer func() { <-gitSem }()
	w := &pageWriter{skip: skip, max: max}
	for _, args := range cmds {
		var errb bytes.Buffer
		err := provider.RunCommandTo(ctx, gitBin(), append(slices.Clone(gitOptions), args...), dir,
			gitEnviron(ctx, os.Environ()), w, &errb)
		if w.full {
			break
		}
		if err != nil {
			return "", false, fmt.Errorf("git %s: %w: %s", strings.Join(args, " "), err, strings.TrimSpace(errb.String()))
		}
	}
	if w.buf.Len() > max {
		return diffPage(w.buf.String(), max), true, nil
	}
	return w.buf.String(), false, nil
}

// pageWriter keeps what is written to it from byte skip on, max bytes and
// one more; then it is full, and takes no more.
type pageWriter struct {
	skip uint64
	max  int
	buf  bytes.Buffer // grows by doubling: what it held before is little
	full bool
}

var errPageFull = errors.New("the page is in")

func (w *pageWriter) Write(p []byte) (int, error) {
	n := len(p)
	k := min(w.skip, uint64(len(p)))
	w.skip -= k
	p = p[k:]
	if room := w.max + 1 - w.buf.Len(); len(p) >= room {
		w.buf.Write(p[:room])
		w.full = true
		return n, errPageFull
	}
	w.buf.Write(p)
	return n, nil
}

// indexFile is the index of the worktree dir is in.
func indexFile(ctx context.Context, dir string) (string, error) {
	idx, err := git(ctx, dir, "rev-parse", "--git-path", "index")
	if err != nil {
		return "", err
	}
	if idx = strings.TrimSpace(idx); !filepath.IsAbs(idx) {
		idx = filepath.Join(dir, idx)
	}
	return idx, nil
}

// copyIndex copies the index idx (none yet: nothing) to to, with its time:
// by that git tells the files changed in the moment the index was written,
// whose size and time alone say they did not.
func copyIndex(idx, to string) error {
	st, err := os.Stat(idx)
	if errors.Is(err, os.ErrNotExist) {
		return nil
	}
	if err != nil {
		return err
	}
	b, err := os.ReadFile(idx)
	if err != nil {
		return err
	}
	if err := os.WriteFile(to, b, 0o600); err != nil {
		return err
	}
	return os.Chtimes(to, st.ModTime(), st.ModTime())
}

// gitBin is the git binary itself: on macOS /usr/bin/git is an xcrun shim
// that execs the real one, which doubles the cost of every git command
// (7.8 ms vs 3.8 ms here).
var gitBin = sync.OnceValue(func() string {
	out, _, err := provider.RunCommand(context.Background(), "git", []string{"--exec-path"}, "", os.Environ())
	if err != nil {
		return "git"
	}
	p := filepath.Join(strings.TrimSpace(string(out)), "git")
	if st, err := os.Stat(p); err == nil && !st.IsDir() && st.Mode()&0o111 != 0 {
		return p
	}
	return "git"
})

// ValidateDir checks that path is a directory and resolves it.
func ValidateDir(path string) (string, error) {
	abs, err := filepath.Abs(path)
	if err != nil {
		return "", err
	}
	if abs, err = filepath.EvalSymlinks(abs); err != nil {
		return "", fmt.Errorf("path does not exist: %w", err)
	}
	if fi, err := os.Stat(abs); err != nil || !fi.IsDir() {
		return "", fmt.Errorf("%s is not a directory", path)
	}
	return abs, nil
}

// ValidateRepo checks that path is the top level of a git repository.
func ValidateRepo(ctx context.Context, path string) (string, error) {
	abs, err := filepath.Abs(path)
	if err != nil {
		return "", err
	}
	if abs, err = filepath.EvalSymlinks(abs); err != nil {
		return "", fmt.Errorf("path does not exist: %w", err)
	}
	top, err := git(ctx, abs, "rev-parse", "--show-toplevel")
	if err != nil {
		return "", fmt.Errorf("%s is not a git repository", path)
	}
	top = strings.TrimSpace(top)
	if t, err := filepath.EvalSymlinks(top); err == nil {
		top = t
	}
	if top != abs {
		return "", fmt.Errorf("%s is inside repository %s; register the repository root", path, top)
	}
	return abs, nil
}

func (w *Workspace) Path(sessionID string) string { return filepath.Join(w.root, sessionID) }

// gitSem bounds concurrent git processes: beyond the core count they only
// thrash the CPU and slow the daemon's own RPCs.
var (
	gitSem   = make(chan struct{}, max(2, runtime.NumCPU()))
	mGitWait = metrics.Default.Histogram("aide_machine_git_wait_seconds")
)

// readRef reads a loose ref straight from the repository (saving a git
// process); "" means fall back to git rev-parse.
func readRef(repo, ref string) string {
	d := filepath.Join(repo, ".git")
	if st, err := os.Stat(d); err != nil || !st.IsDir() {
		return ""
	}
	b, err := os.ReadFile(filepath.Join(d, filepath.FromSlash(ref)))
	if err != nil {
		return ""
	}
	if h := strings.TrimSpace(string(b)); len(h) == 40 || len(h) == 64 {
		return h
	}
	return ""
}

func resolveRef(ctx context.Context, repo, ref string) (string, error) {
	if h := readRef(repo, ref); h != "" {
		return h, nil
	}
	out, err := git(ctx, repo, "rev-parse", "--verify", ref+"^{commit}")
	return strings.TrimSpace(out), err
}

type baseRefError struct {
	ref     string
	looked  bool     // FetchRef looked for it on the remotes
	remotes []string // the remotes it asked
	fetch   error    // why some of them could not be asked
}

func (e *baseRefError) Error() string {
	return fmt.Sprintf("base ref %q does not resolve to a commit in the local repository%s", e.ref, e.upstream())
}

// upstream says what the remotes had to say, after "in the local repository".
func (e *baseRefError) upstream() string {
	switch {
	case !e.looked:
		return ""
	case e.fetch != nil:
		return ", and fetching it failed: " + strings.ReplaceAll(e.fetch.Error(), "\n", "; ")
	case len(e.remotes) == 0:
		return ", which has no remote to fetch it from"
	case len(e.remotes) == 1:
		return " or on its remote " + e.remotes[0]
	}
	return " or on its remotes " + strings.Join(e.remotes, ", ")
}

// Create adds a worktree for sessionID at baseRef and returns the base
// commit and branch name. Sessions write disjoint paths and refs, so
// concurrent adds are safe; git's own lock files guard the shared bits and
// a contended lock is retried.
func (w *Workspace) Create(ctx context.Context, repo, baseRef, sessionID string) (base, branch string, err error) {
	if w.none {
		return "", "", os.MkdirAll(w.Path(sessionID), 0o700)
	}
	if baseRef == "" {
		baseRef = "HEAD"
	}
	if strings.HasPrefix(baseRef, "-") {
		return "", "", fmt.Errorf("invalid base ref %q", baseRef)
	}
	// Resolve before creating anything, then use this commit in both paths
	// so a moving branch cannot change the requested base during checkout.
	base, err = git(ctx, repo, "rev-parse", "--verify", "--quiet", "--end-of-options", baseRef+"^{commit}")
	if err != nil {
		var exit interface{ ExitCode() int }
		if errors.As(err, &exit) && exit.ExitCode() == 1 {
			return "", "", &baseRefError{ref: baseRef}
		}
		return "", "", fmt.Errorf("resolve base ref %q: %w", baseRef, err)
	}
	base = strings.TrimSpace(base)
	branch = sessionBranchPrefix + sessionID
	if err := os.MkdirAll(w.root, 0o700); err != nil {
		return "", "", err
	}
	if common := plainGitDir(repo); common != "" {
		err = w.addWorktree(ctx, repo, common, base, branch, sessionID, false)
	} else {
		err = w.gitWorktreeAdd(ctx, repo, base, branch, sessionID, false)
	}
	if err != nil {
		return "", "", fmt.Errorf("create worktree at %q: %w", baseRef, err)
	}
	base, err = resolveRef(ctx, repo, "refs/heads/"+branch)
	return base, branch, err
}

// sessionBranchPrefix starts a session's branch: aide/<session>.
const sessionBranchPrefix = "aide/"

// sessionBranch is the session's branch in repo: aide/<session>, or the
// branch a session started before the rename has (internal/legacy), while
// only that one exists.
func sessionBranch(ctx context.Context, repo, sessionID string) string {
	branch := sessionBranchPrefix + sessionID
	if _, err := resolveRef(ctx, repo, "refs/heads/"+branch); err == nil {
		return branch
	}
	old := legacy.Branch + sessionID
	if _, err := resolveRef(ctx, repo, "refs/heads/"+old); err == nil {
		return old
	}
	return branch
}

// FetchRef fetches a base ref the local repository lacks from its remotes,
// origin first: a ref that exists upstream only, as a release tag CI
// pushed or a branch pushed from another computer. It looks for a tag or
// a branch of that name, a <remote>/<branch>, or a full commit id, and
// fetches that ref alone (no other tags, no submodules). It returns what a
// worktree can start from and the remote it came from, or a *baseRefError
// naming the remotes it asked and why any of them could not be.
func (w *Workspace) FetchRef(ctx context.Context, repo, baseRef string) (local, remote string, err error) {
	if w.none || strings.HasPrefix(baseRef, "-") {
		return "", "", &baseRefError{ref: baseRef}
	}
	// One fetch per repository at a time, apart from the checkout lock (a
	// fetch can take long). A start that waited may find the ref here now.
	unlock := w.lock("fetch " + repo)
	defer unlock()
	if isCommit(ctx, repo, baseRef) {
		return baseRef, "", nil
	}
	if _, err := git(ctx, repo, "rev-parse", "--verify", "--quiet", "--end-of-options", baseRef+"^{object}"); err == nil {
		return "", "", &baseRefError{ref: baseRef} // here, but not a commit
	}
	out, err := git(ctx, repo, "remote")
	if err != nil {
		return "", "", err
	}
	remotes := strings.Fields(out)
	if i := slices.Index(remotes, "origin"); i > 0 {
		remotes = append([]string{"origin"}, slices.Delete(remotes, i, i+1)...)
	}
	missing := &baseRefError{ref: baseRef, looked: true, remotes: remotes}
	var failed []error
	fetch := func(r string, refspec string) bool {
		_, err := gitRemote(ctx, repo, "fetch", "--quiet", "--no-tags", "--no-recurse-submodules", r, refspec)
		if err != nil {
			failed = append(failed, fmt.Errorf("%s: %w", r, err))
		}
		return err == nil
	}
	for _, r := range remotes {
		wants := slices.DeleteFunc(upstreamRefs(baseRef, r, remotes), func(u upstreamRef) bool {
			return u.dst != "" && !validRefs(ctx, repo, u.src, u.dst)
		})
		switch {
		case len(wants) == 0:
			continue
		case wants[0].dst == "": // a commit id, which most servers serve
			if fetch(r, baseRef) && isCommit(ctx, repo, baseRef) {
				return baseRef, r, nil
			}
			continue
		}
		args := []string{"ls-remote", r}
		for _, u := range wants {
			args = append(args, u.src)
		}
		out, err := gitRemote(ctx, repo, args...)
		if err != nil {
			failed = append(failed, fmt.Errorf("%s: %w", r, err))
			continue
		}
		there := map[string]bool{}
		for _, line := range strings.Split(out, "\n") {
			if _, name, ok := strings.Cut(line, "\t"); ok {
				there[strings.TrimSpace(name)] = true
			}
		}
		for _, u := range wants {
			if !there[u.src] {
				continue
			}
			refspec := u.src + ":" + u.dst
			if strings.HasPrefix(u.dst, "refs/remotes/") { // follows the remote, as git fetch's own refspec does
				refspec = "+" + refspec
			}
			if fetch(r, refspec) && isCommit(ctx, repo, u.dst) {
				return u.dst, r, nil
			}
			break
		}
	}
	missing.fetch = errors.Join(failed...)
	return "", "", missing
}

// upstreamRef is a ref FetchRef looks for: src on the remote, kept as dst
// here ("" for a commit id, which needs no ref).
type upstreamRef struct{ src, dst string }

var commitID = regexp.MustCompile(`^([0-9a-f]{40}|[0-9a-f]{64})$`)

// upstreamRefs are where baseRef may be on remote r, as git would resolve
// it here: a tag before a branch.
func upstreamRefs(baseRef, r string, remotes []string) []upstreamRef {
	switch {
	case commitID.MatchString(baseRef):
		return []upstreamRef{{baseRef, ""}}
	case strings.HasPrefix(baseRef, "refs/tags/"):
		return []upstreamRef{{baseRef, baseRef}}
	case strings.HasPrefix(baseRef, "refs/heads/"):
		return []upstreamRef{{baseRef, "refs/remotes/" + r + "/" + strings.TrimPrefix(baseRef, "refs/heads/")}}
	case strings.HasPrefix(baseRef, "refs/"):
		return nil
	}
	for _, other := range remotes {
		if b, ok := strings.CutPrefix(baseRef, other+"/"); ok { // a branch of that remote only
			if other != r {
				return nil
			}
			return []upstreamRef{{"refs/heads/" + b, "refs/remotes/" + r + "/" + b}}
		}
	}
	return []upstreamRef{{"refs/tags/" + baseRef, "refs/tags/" + baseRef}, {"refs/heads/" + baseRef, "refs/remotes/" + r + "/" + baseRef}}
}

// validRefs reports whether every name is a well-formed ref (so none can
// be read as a refspec or an option).
func validRefs(ctx context.Context, repo string, names ...string) bool {
	for _, n := range names {
		if _, err := git(ctx, repo, "check-ref-format", n); err != nil {
			return false
		}
	}
	return true
}

func isCommit(ctx context.Context, repo, ref string) bool {
	_, err := git(ctx, repo, "rev-parse", "--verify", "--quiet", "--end-of-options", ref+"^{commit}")
	return err == nil
}

// Restore checks the session's branch out again at its worktree path,
// after Remove or a missing directory: every turn's work is in the branch.
func (w *Workspace) Restore(ctx context.Context, repo, sessionID string) error {
	if w.none {
		return os.MkdirAll(w.Path(sessionID), 0o700)
	}
	if err := os.MkdirAll(w.root, 0o700); err != nil {
		return err
	}
	// One restore at a time in a repository, and none of a session restored
	// meanwhile (two unarchives at once): the second would otherwise fail
	// on the directory and remove what the first made (工单 #239 M-03).
	unlock := w.lock("restore " + repo)
	defer unlock()
	if w.Exists(sessionID) {
		return nil
	}
	branch := sessionBranch(ctx, repo, sessionID)
	// A removed directory may still be registered with git. Prune its stale
	// metadata before either checkout path tries to register it again.
	w.Prune(ctx, repo)
	if common := plainGitDir(repo); common != "" {
		return w.addWorktree(ctx, repo, common, branch, branch, sessionID, true)
	}
	return w.gitWorktreeAdd(ctx, repo, branch, branch, sessionID, true)
}

// plainGitDir returns repo's .git directory when a worktree can be laid out
// directly (see addWorktree), or "" to leave it to git worktree add: .git
// is a file (repo is itself a worktree or submodule), or the config uses
// per-worktree config or sparse checkout, which git copies to new
// worktrees.
func plainGitDir(repo string) string {
	d := filepath.Join(repo, ".git")
	if st, err := os.Stat(d); err != nil || !st.IsDir() {
		return ""
	}
	cfg, err := os.ReadFile(filepath.Join(d, "config"))
	if err != nil {
		return ""
	}
	if c := strings.ToLower(string(cfg)); strings.Contains(c, "worktreeconfig") || strings.Contains(c, "sparsecheckout") {
		return ""
	}
	return d
}

// addWorktree does what git worktree add does, in the documented on-disk
// layout (gitrepository-layout(5), "worktrees/<id>"): git worktree add
// reads every existing worktree's metadata first, so with a thousand
// sessions on one repository each add cost ~0.3 s and all of them O(n^2).
func (w *Workspace) addWorktree(ctx context.Context, repo, common, baseRef, branch, id string, existing bool) error {
	base, err := resolveCommit(ctx, repo, baseRef)
	if err != nil {
		return err
	}
	wt := w.Path(id)
	admin := filepath.Join(common, "worktrees", id)
	err = func() error {
		if err := os.Mkdir(wt, 0o700); err != nil {
			return err
		}
		real, err := filepath.EvalSymlinks(wt)
		if err != nil {
			return err
		}
		realCommon, err := filepath.EvalSymlinks(common)
		if err != nil {
			return err
		}
		admin = filepath.Join(realCommon, "worktrees", id)
		if err := os.MkdirAll(filepath.Dir(admin), 0o755); err != nil {
			return err
		}
		if err := os.Mkdir(admin, 0o755); err != nil {
			return err
		}
		// "locked" keeps git worktree prune off a half-made worktree. Paths
		// as git writes them, with forward slashes on Windows too: git
		// takes "/.git" off gitdir to know the worktree's path.
		for _, f := range [][2]string{
			{filepath.Join(admin, "locked"), "initializing\n"},
			{filepath.Join(admin, "gitdir"), filepath.ToSlash(filepath.Join(real, ".git")) + "\n"},
			{filepath.Join(admin, "commondir"), "../..\n"},
			{filepath.Join(admin, "HEAD"), "ref: refs/heads/" + branch + "\n"},
			{filepath.Join(wt, ".git"), "gitdir: " + filepath.ToSlash(admin) + "\n"},
		} {
			if err := os.WriteFile(f[0], []byte(f[1]), 0o644); err != nil {
				return err
			}
		}
		// HEAD names the (unborn) session branch, so this creates it at
		// base and checks it out in one git process.
		if _, err := gitUnlimited(ctx, wt, "reset", "--hard", "-q", "--no-recurse-submodules", base, "--"); err != nil {
			return err
		}
		return os.Remove(filepath.Join(admin, "locked"))
	}()
	if err != nil {
		os.RemoveAll(wt)
		os.RemoveAll(admin)
		ref := filepath.Join(common, "refs", "heads", filepath.FromSlash(branch))
		// A stop kills git outright, so the lock it held while moving the
		// branch stays and would fail the retry.
		os.Remove(ref + ".lock")
		if !existing { // an existing branch holds the session's work
			os.Remove(ref)
		}
	}
	return err
}

// resolveCommit resolves ref in repo to a commit id, reading loose refs
// directly when it can.
func resolveCommit(ctx context.Context, repo, ref string) (string, error) {
	if ref == "HEAD" {
		if b, err := os.ReadFile(filepath.Join(repo, ".git", "HEAD")); err == nil {
			if t, ok := strings.CutPrefix(strings.TrimSpace(string(b)), "ref: "); ok {
				if h := readRef(repo, t); h != "" {
					return h, nil
				}
			}
		}
	} else if h := readRef(repo, "refs/heads/"+ref); h != "" {
		return h, nil
	}
	out, err := git(ctx, repo, "rev-parse", "--verify", "--end-of-options", ref+"^{commit}")
	return strings.TrimSpace(out), err
}

func (w *Workspace) gitWorktreeAdd(ctx context.Context, repo, baseRef, branch, id string, existing bool) error {
	// The branch first, so that retrying the add is idempotent.
	if !existing {
		if _, err := git(ctx, repo, "branch", "--no-track", branch, baseRef); err != nil {
			return err
		}
	}
	var err error
	for attempt := 0; ; attempt++ {
		_, err = gitUnlimited(ctx, repo, "worktree", "add", "-q", w.Path(id), branch)
		// Concurrent adds can see each other's lock files or half-created
		// metadata; both are transient.
		if err == nil || attempt >= 4 || !(strings.Contains(err.Error(), ".lock") || strings.Contains(err.Error(), "failed to read .git/worktrees")) {
			break
		}
		time.Sleep(time.Duration(20*(attempt+1)) * time.Millisecond)
	}
	if err != nil {
		// A stopped or failed add leaves a half checkout (locked, maybe
		// without an index) and the branch, which would fail the retry.
		bg := context.WithoutCancel(ctx)
		w.Remove(bg, repo, id)
		os.RemoveAll(w.Path(id))
		if !existing { // a restored branch holds earlier turns
			git(bg, repo, "branch", "-D", branch)
		}
	}
	return err
}

// Snapshot commits all changes in the worktree and returns HEAD and this
// turn's diff stat (parsed from git commit's own summary).
func (w *Workspace) Snapshot(ctx context.Context, repo, sessionID string, turn uint32) (string, *sessionv1.DiffStat, error) {
	wt := w.Path(sessionID)
	if _, err := git(ctx, wt, "add", "-A"); err != nil {
		return "", nil, err
	}
	msg := fmt.Sprintf("aide %s turn %d", sessionID, turn)
	out, err := git(ctx, wt, "-c", "user.name=Aide", "-c", "user.email=aide@localhost", "commit", "--no-verify", "-m", msg)
	stat := &sessionv1.DiffStat{}
	if err != nil {
		if !strings.Contains(out+err.Error(), "nothing to commit") {
			return "", nil, err
		}
	} else {
		stat = parseShortstat(out)
	}
	branch := "refs/heads/" + sessionBranch(ctx, repo, sessionID)
	head, err := resolveRef(ctx, repo, branch)
	if err != nil {
		return "", nil, err
	}
	// The agent may have moved HEAD off the session branch (checkout,
	// switch, detached HEAD): the commit above went there. The session
	// branch is what is delivered, so record the worktree's state on it.
	cur, err := git(ctx, wt, "rev-parse", "HEAD")
	if err != nil {
		return "", nil, err
	}
	if cur = strings.TrimSpace(cur); cur != head {
		out, err := git(ctx, wt, "rev-parse", cur+"^{tree}", head+"^{tree}")
		if err != nil {
			return "", nil, err
		}
		if trees := strings.Fields(out); len(trees) == 2 && trees[0] != trees[1] {
			c, err := git(ctx, wt, "-c", "user.name=Aide", "-c", "user.email=aide@localhost", "commit-tree", trees[0], "-p", head, "-m", msg+" (from "+short(cur)+")")
			if err != nil {
				return "", nil, err
			}
			c = strings.TrimSpace(c)
			if _, err := git(ctx, wt, "update-ref", branch, c, head); err != nil {
				return "", nil, err
			}
			if stat, err = diffStat(ctx, wt, head, c); err != nil {
				return "", nil, err
			}
			head = c
		}
	}
	return head, stat, nil
}

// Reset puts the worktree and the session branch back at the plan's commit
// (a rollback): tracked files as commit has them, and of the untracked ones
// only those the plan removes gone (工单 #310). The files no snapshot holds
// stay, unless deleteFresh, which the plan's inTheWay files need. Other
// ignored files stay, as snapshots never took them.
func (w *Workspace) Reset(ctx context.Context, repo, sessionID string, p *rollbackPlan, deleteFresh bool) error {
	wt := w.Path(sessionID)
	branch := sessionBranch(ctx, repo, sessionID)
	gone := p.removed
	if deleteFresh {
		gone = slices.Concat(gone, p.fresh)
	} else {
		var staged []string // out of the index, or the checkout deletes them
		for _, f := range p.fresh {
			if f.staged {
				staged = append(staged, f.path)
			}
		}
		if err := inBatches(staged, func(batch []string) error {
			_, err := git(ctx, wt, append([]string{"update-index", "--force-remove", "--"}, batch...)...)
			return err
		}); err != nil {
			return err
		}
	}
	// -B also brings HEAD back to the branch if the agent moved it.
	if _, err := git(ctx, wt, "checkout", "-q", "-f", "-B", branch, p.commit); err != nil {
		// git moves the branch before it writes the files: one it could not
		// write (the snapshot's objects missing, or the checkout cancelled)
		// is undone, the branch and files back where they were (工单 #246).
		if _, uerr := git(context.WithoutCancel(ctx), wt, "checkout", "-q", "-f", "-B", branch, p.was); uerr != nil {
			return fmt.Errorf("%w; putting the branch back at %s failed too: %v", err, short(p.was), uerr)
		}
		return err
	}
	root, err := os.OpenRoot(wt) // never out of the worktree
	if err != nil {
		return err
	}
	defer root.Close()
	for _, f := range gone {
		if f.inTheWay { // the checkout wrote over it
			continue
		}
		if err := root.Remove(filepath.FromSlash(f.path)); err != nil && !errors.Is(err, os.ErrNotExist) {
			return err
		}
		for dir := path.Dir(f.path); dir != "."; dir = path.Dir(dir) {
			if root.Remove(filepath.FromSlash(dir)) != nil { // not empty
				break
			}
		}
	}
	return nil
}

func short(c string) string {
	if len(c) > 10 {
		return c[:10]
	}
	return c
}

var shortstatRE = regexp.MustCompile(`(\d+) files? changed(?:, (\d+) insertions?\(\+\))?(?:, (\d+) deletions?\(-\))?`)

func (w *Workspace) DiffStat(ctx context.Context, sessionID, from, to string) (*sessionv1.DiffStat, error) {
	return diffStat(ctx, w.Path(sessionID), from, to)
}

// diffStat counts what differs between two commits or, given one, between
// it and dir's files.
func diffStat(ctx context.Context, dir string, revs ...string) (*sessionv1.DiffStat, error) {
	out, err := git(ctx, dir, append([]string{"diff", "--shortstat"}, revs...)...)
	if err != nil {
		return nil, err
	}
	return parseShortstat(out), nil
}

func parseShortstat(out string) *sessionv1.DiffStat {
	m := shortstatRE.FindStringSubmatch(out)
	st := &sessionv1.DiffStat{}
	if m != nil {
		a, _ := strconv.Atoi(m[1])
		b, _ := strconv.Atoi(m[2])
		c, _ := strconv.Atoi(m[3])
		st.FilesChanged, st.Insertions, st.Deletions = uint32(a), uint32(b), uint32(c)
	}
	return st
}

func (w *Workspace) Diff(ctx context.Context, sessionID, from, to string) (string, error) {
	return git(ctx, w.Path(sessionID), "diff", "--binary", from, to)
}

// CopyIncluded copies into the session's worktree the ignored files that
// the repository's .worktreeinclude names (gitignore syntax, as Claude
// Code reads it): local settings such as signing configuration or .env,
// which a checkout cannot bring. A named file that git does not ignore is
// left out, so a snapshot never commits it.
func (w *Workspace) CopyIncluded(ctx context.Context, repo, sessionID string) error {
	if w.none {
		return nil
	}
	include := filepath.Join(repo, ".worktreeinclude")
	b, err := os.ReadFile(include)
	if os.IsNotExist(err) {
		return nil
	}
	if err != nil {
		return err
	}
	// Both listings walk only the named paths when every pattern has one;
	// a bare name such as .env needs the whole tree.
	var specs []string
	if s := includePathspecs(string(b)); s != nil {
		specs = append([]string{"--"}, s...)
	}
	out, err := git(ctx, repo, append([]string{"ls-files", "-z", "--others", "--ignored", "--exclude-standard", "--directory"}, specs...)...)
	if err != nil || out == "" {
		return err
	}
	ignored := strings.Split(strings.TrimSuffix(out, "\x00"), "\x00") // a directory ends with /
	out, err = git(ctx, repo, append([]string{"ls-files", "-z", "--others", "--ignored", "--exclude-from=" + include}, specs...)...)
	if err != nil {
		return err
	}
	var errs []error
	for _, rel := range strings.Split(strings.TrimSuffix(out, "\x00"), "\x00") {
		if rel == "" || !slices.ContainsFunc(ignored, func(p string) bool { return p == rel || strings.HasSuffix(p, "/") && strings.HasPrefix(rel, p) }) {
			continue
		}
		if err := copyIncluded(filepath.Join(repo, filepath.FromSlash(rel)), filepath.Join(w.Path(sessionID), filepath.FromSlash(rel))); err != nil {
			errs = append(errs, err)
		}
	}
	return errors.Join(errs...)
}

// includePathspecs turns .worktreeinclude patterns into the paths they
// can match under, or nil when a pattern can match anywhere.
func includePathspecs(patterns string) []string {
	var specs []string
	for _, l := range strings.Split(patterns, "\n") {
		l = strings.TrimRight(l, " \r")
		if l == "" || l[0] == '#' || l[0] == '!' { // a negation only narrows
			continue
		}
		p := strings.TrimSuffix(l, "/")
		if !strings.Contains(p, "/") {
			return nil
		}
		var dirs []string
		for _, c := range strings.Split(strings.TrimPrefix(p, "/"), "/") {
			if strings.ContainsAny(c, `*?[\`) {
				break
			}
			dirs = append(dirs, c)
		}
		if len(dirs) == 0 {
			return nil
		}
		specs = append(specs, ":(literal)"+strings.Join(dirs, "/"))
	}
	return specs
}

// copyIncluded copies one file or symlink, keeping one already there.
func copyIncluded(src, dst string) error {
	st, err := os.Lstat(src)
	if err != nil {
		return err
	}
	if err := os.MkdirAll(filepath.Dir(dst), 0o755); err != nil {
		return err
	}
	if st.Mode()&os.ModeSymlink != 0 {
		to, err := os.Readlink(src)
		if err != nil {
			return err
		}
		if err := os.Symlink(to, dst); err != nil && !os.IsExist(err) {
			return err
		}
		return nil
	}
	if !st.Mode().IsRegular() {
		return nil
	}
	in, err := os.Open(src)
	if err != nil {
		return err
	}
	defer in.Close()
	out, err := os.OpenFile(dst, os.O_WRONLY|os.O_CREATE|os.O_EXCL, st.Mode().Perm())
	if os.IsExist(err) {
		return nil
	}
	if err != nil {
		return err
	}
	if _, err := io.Copy(out, in); err != nil {
		out.Close()
		return err
	}
	return out.Close()
}

func (w *Workspace) Exists(sessionID string) bool {
	_, err := os.Stat(w.Path(sessionID))
	return err == nil
}

// Remove deletes the worktree but keeps the branch. It deletes the
// worktree and its metadata directly (what git worktree prune does for a
// vanished worktree) because git worktree remove also reads every
// worktree first.
func (w *Workspace) Remove(ctx context.Context, repo, sessionID string) error {
	wt := w.Path(sessionID)
	if w.none {
		return os.RemoveAll(wt)
	}
	b, err := os.ReadFile(filepath.Join(wt, ".git"))
	admin := filepath.FromSlash(strings.TrimSpace(strings.TrimPrefix(string(b), "gitdir:"))) // git writes / on Windows too
	common, cerr := filepath.EvalSymlinks(filepath.Join(repo, ".git"))
	safeAdmin := ""
	if err == nil && cerr == nil && filepath.IsAbs(admin) {
		if realAdmin, aerr := filepath.EvalSymlinks(filepath.Clean(admin)); aerr == nil {
			wtMeta := filepath.Join(common, "worktrees")
			if rel, rerr := filepath.Rel(wtMeta, realAdmin); rerr == nil && rel != "" && rel != "." && rel != ".." &&
				!strings.HasPrefix(rel, ".."+string(filepath.Separator)) && !filepath.IsAbs(rel) {
				safeAdmin = realAdmin
			}
		}
	}
	if safeAdmin == "" {
		unlock := w.lock(repo)
		defer unlock()
		_, err := git(ctx, repo, "worktree", "remove", "--force", filepath.ToSlash(wt)) // see moveWorktree
		return err
	}
	if err := os.RemoveAll(wt); err != nil {
		return err
	}
	return os.RemoveAll(safeAdmin)
}

// CleanupStale removes a leftover worktree or branch from an interrupted
// Create whose result was never persisted (before any turn ran).
func (w *Workspace) CleanupStale(ctx context.Context, repo, sessionID string) {
	branch := sessionBranchPrefix + sessionID
	hasWT := w.Exists(sessionID)
	var adminPath string
	hasAdmin := false
	if !w.none {
		if common := plainGitDir(repo); common != "" {
			adminPath = filepath.Join(common, "worktrees", sessionID)
			if _, err := os.Stat(adminPath); err == nil {
				hasAdmin = true
			}
		}
	}
	hasBranch := !w.none && readRef(repo, "refs/heads/"+branch) != ""
	if !hasWT && !hasAdmin && !hasBranch {
		return
	}
	if hasWT {
		_ = w.Remove(ctx, repo, sessionID)
		_ = os.RemoveAll(w.Path(sessionID))
	}
	if hasAdmin {
		_ = os.RemoveAll(adminPath)
	}
	if !w.none {
		w.Prune(ctx, repo)
		if _, err := resolveRef(ctx, repo, "refs/heads/"+branch); err == nil {
			_, _ = git(ctx, repo, "branch", "-D", branch)
		}
	}
}

// Unsaved lists what the session's worktree holds that its last snapshot
// does not: the paths a snapshot would commit now (tracked and untracked
// files, not ignored ones: what Snapshot takes and Reset puts back), and
// the files where HEAD's tree differs from the session branch's when HEAD
// was moved off it. The session branch's tip is the last turn's snapshot,
// the commit its latest checkpoint names. None: removing the worktree
// loses nothing a turn made. repo may be the worktree itself (its project
// is gone).
func (w *Workspace) Unsaved(ctx context.Context, repo, sessionID string) ([]string, error) {
	wt := w.Path(sessionID)
	out, err := git(ctx, wt, "-c", "core.quotepath=false", "status", "--porcelain=v1", "-z", "--untracked-files=normal", "--ignore-submodules=none")
	if err != nil {
		return nil, err
	}
	var paths []string
	entries := strings.Split(out, "\x00")
	for i := 0; i < len(entries); i++ {
		e := entries[i]
		if len(e) < 4 {
			continue
		}
		paths = append(paths, e[3:])
		if e[0] == 'R' || e[0] == 'C' { // -z puts a rename's source next
			i++
		}
	}
	branch := "refs/heads/" + sessionBranch(ctx, repo, sessionID)
	trees, err := git(ctx, wt, "rev-parse", "HEAD^{tree}", branch+"^{tree}")
	if err != nil {
		return nil, err
	}
	if t := strings.Fields(trees); len(t) == 2 && t[0] != t[1] {
		moved, err := git(ctx, wt, "-c", "core.quotepath=false", "diff", "--name-only", "-z", branch, "HEAD", "--")
		if err != nil {
			return nil, err
		}
		for p := range strings.SplitSeq(moved, "\x00") {
			if p != "" && !slices.Contains(paths, p) {
				paths = append(paths, p)
			}
		}
	}
	return paths, nil
}

func (w *Workspace) Prune(ctx context.Context, repo string) {
	unlock := w.lock(repo)
	defer unlock()
	git(ctx, repo, "worktree", "prune")
}

var gitHists sync.Map

// gitHistogram returns the latency histogram for a git subcommand.
func gitHistogram(args []string) *metrics.Histogram {
	sub := "?"
	for i := 0; i < len(args); i++ {
		if args[i] == "-c" || args[i] == "-C" {
			i++
			continue
		}
		if !strings.HasPrefix(args[i], "-") {
			sub = args[i]
			break
		}
	}
	if h, ok := gitHists.Load(sub); ok {
		return h.(*metrics.Histogram)
	}
	h := metrics.Default.Histogram(`aide_machine_git_seconds{cmd="` + sub + `"}`)
	gitHists.Store(sub, h)
	return h
}
