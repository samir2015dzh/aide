package machine

import (
	"cmp"
	"context"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"regexp"
	"runtime"
	"slices"
	"strings"
	"time"

	"connectrpc.com/connect"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/provider"
	"github.com/samir2015dzh/aide/internal/reason"
)

// The changes of a session that works in place (工单 #314). Aide snapshots
// nothing there, so they are read from the git repository it works in: what
// differs, in its folder as it stands now, from its last commit before the
// session began. That is the project's repository or, when the project's
// folder is only a container of others, the one the session's own tool
// calls name. Nothing is written in it, not even its index.

// inPlaceDiff is Diff for a session that works in place, for the owner: the
// repository may be outside the project, and hold others' changes too.
func (s *Sessions) inPlaceDiff(ctx context.Context, r *sessionRow, proj *Project, req *sessionv1.GetDiffRequest) (*sessionv1.GetDiffResponse, error) {
	if req.Turn > 0 {
		return nil, cerr(connect.CodeFailedPrecondition, "session %s works in place: Aide takes no per-turn snapshots there, so only its changes as a whole can be read", r.ID)
	}
	dir := cmp.Or(r.Worktree, proj.Path)
	if err := s.w.sync(writeOp{}); err != nil { // the events read below are stored
		return nil, err
	}
	events, err := s.allEvents(r.ID)
	if err != nil {
		return nil, err
	}
	repo, others := workedInRepos(dir, events)
	if repo == "" {
		return nil, reviewErr(dir, nil)
	}
	began := r.CreatedAt
	if len(events) > 0 { // an imported session began before its row
		if t := events[0].Ts.AsTime(); events[0].Ts != nil && t.Before(began) {
			began = t
		}
	}
	resp, err := workingTreeDiff(ctx, repo, began, req)
	if err != nil {
		if ctx.Err() != nil {
			return nil, ctx.Err()
		}
		return nil, reviewErr(repo, err)
	}
	resp.Repository, resp.OtherRepositories = repo, others
	return resp, nil
}

// reviewErr says why a session's changes can't be read in dir, err being
// what git answered there (nil: no repository was found): what no retry
// mends is FAILED_PRECONDITION. An error that has its reason stays as it is.
func reviewErr(dir string, err error) error {
	switch {
	case err != nil && reason.Of(err) != "":
		return err
	case !dirExists(dir):
		return reason.New(connect.CodeFailedPrecondition, "review_folder_gone",
			fmt.Sprintf("the folder %s is not there any more: there are no changes to review", dir), "dir", dir)
	case repoOf(dir) == "":
		return reason.New(connect.CodeFailedPrecondition, "review_not_git",
			fmt.Sprintf("%s is not a git repository, and the session worked in no other: there are no changes to review", dir), "dir", dir)
	}
	detail := strings.TrimSpace(err.Error())
	return reason.New(connect.CodeInternal, "review_git_failed",
		fmt.Sprintf("git could not read the changes in %s: %s", dir, detail), "dir", dir, "detail", detail[strings.LastIndexByte(detail, '\n')+1:])
}

// workingTreeDiff is what differs in repo's folder, untracked files
// included, from its last commit before since.
func workingTreeDiff(ctx context.Context, repo string, since time.Time, req *sessionv1.GetDiffRequest) (*sessionv1.GetDiffResponse, error) {
	tmp, err := os.MkdirTemp("", "aide-review-")
	if err != nil {
		return nil, err
	}
	defer os.RemoveAll(tmp)
	// A shadow index, a copy of the real one: the untracked files are marked
	// in it (add -N), for git diff to show them.
	shadow := filepath.Join(tmp, "index")
	idx, err := indexFile(ctx, repo)
	if err != nil {
		return nil, err
	}
	if err := copyIndex(idx, shadow); err != nil {
		return nil, err
	}
	ctx = withGitEnv(ctx, "GIT_INDEX_FILE="+shadow)
	// The files it can't mark (a nested repository without a commit, a file
	// locked) are skipped, and git says so by its exit code.
	if _, err := git(ctx, repo, "add", "-N", "--ignore-errors", "--", "."); err != nil && ctx.Err() != nil {
		return nil, err
	}
	base := ""
	head, err := git(ctx, repo, "rev-parse", "--verify", "-q", "HEAD^{commit}")
	if head = strings.TrimSpace(head); err == nil && head != "" {
		b, err := git(ctx, repo, "rev-list", "-1", "--first-parent", fmt.Sprintf("--before=@%d", since.Unix()), head)
		if err != nil {
			return nil, err
		}
		base = strings.TrimSpace(b)
	}
	if base == "" { // no commit is that old: all of it is new
		empty := withGitEnv(ctx, "GIT_INDEX_FILE="+shadow+".empty")
		if _, err := git(empty, repo, "read-tree", "--empty"); err != nil {
			return nil, err
		}
		t, err := git(empty, repo, "write-tree")
		if err != nil {
			return nil, err
		}
		base = strings.TrimSpace(t)
	}
	state, err := workingTreeState(ctx, repo, head, base)
	if err != nil {
		return nil, err
	}
	stat, err := diffStat(ctx, repo, base)
	if err != nil {
		return nil, err
	}
	resp := &sessionv1.GetDiffResponse{Stat: stat, BaseCommit: base, HeadCommit: state}
	if req.StatOnly {
		return resp, nil
	}
	cmds, err := diffCommands(ctx, repo, base)
	if err != nil {
		return nil, err
	}
	d, more, err := gitPages(ctx, repo, req.Offset, maxDiff, cmds...)
	if err != nil {
		return nil, err
	}
	if more {
		resp.Truncated, resp.NextOffset = true, req.Offset+uint64(len(d))
	}
	resp.Diff = d
	return resp, nil
}

// workingTreeState identifies the files as they stand: the size and time of
// each that differs from base. A page of a diff read from other files than
// the page before is not its next one.
func workingTreeState(ctx context.Context, repo, head, base string) (string, error) {
	out, err := git(ctx, repo, "diff", "--no-renames", "--name-only", "-z", base)
	if err != nil {
		return "", err
	}
	h := sha256.New()
	fmt.Fprintln(h, head, base)
	for p := range strings.SplitSeq(out, "\x00") {
		if p == "" {
			continue
		}
		fmt.Fprint(h, p, "\x00")
		if st, err := os.Lstat(filepath.Join(repo, filepath.FromSlash(p))); err == nil {
			fmt.Fprint(h, st.Size(), " ", st.ModTime().UnixNano())
		}
		fmt.Fprint(h, "\x00")
	}
	return hex.EncodeToString(h.Sum(nil)[:20]), nil
}

// repoOf is the top folder of the git repository that path, or where it
// was, is in; "" when in none.
func repoOf(path string) string {
	for dir := filepath.Clean(path); ; {
		if _, err := os.Lstat(filepath.Join(dir, ".git")); err == nil {
			return dir
		}
		up := filepath.Dir(dir)
		if up == dir {
			return ""
		}
		dir = up
	}
}

// workedInRepos is the repository of a session that works in dir, and the
// others it edited files in: dir's own unless its edits were all elsewhere;
// else the one it edited last; else, with no edit seen, the one its commands
// last went to. "" for none.
func workedInRepos(dir string, events []*sessionv1.SessionEvent) (repo string, others []string) {
	own := repoOf(dir)
	var edited, visited []string // latest first
	add := func(list *[]string, path string) {
		if path = nativePath(path); !filepath.IsAbs(path) {
			path = filepath.Join(dir, path)
		}
		if r := repoOf(path); r != "" && !slices.ContainsFunc(*list, func(x string) bool { return samePath(x, r) }) {
			*list = append(*list, r)
		}
	}
	for _, e := range slices.Backward(events) {
		tc := e.GetToolCall()
		if tc == nil || tc.Decision == "deny" {
			continue
		}
		edits, dirs := toolPlaces(tc)
		for _, p := range edits {
			add(&edited, p)
		}
		for _, p := range slices.Backward(dirs) {
			add(&visited, p)
		}
	}
	isOwn := func(r string) bool { return samePath(r, own) }
	switch {
	case own != "" && (len(edited) == 0 || slices.ContainsFunc(edited, isOwn)):
		repo = own
	case len(edited) > 0:
		repo = edited[0]
	case len(visited) > 0:
		repo = visited[0]
	}
	for _, r := range edited {
		if !samePath(r, repo) {
			others = append(others, r)
		}
	}
	return repo, others
}

// toolPlaces are the files a tool call edits, and the folders its command
// goes to, as the call names them. Its summary is the path (Claude Code), the
// paths joined (Codex), a line that names one (ACP), the command, or the raw
// arguments (DSH).
func toolPlaces(tc *sessionv1.ToolCall) (edits, dirs []string) {
	sum := strings.TrimSpace(tc.Summary)
	var in map[string]any
	if strings.HasPrefix(sum, "{") && json.Unmarshal([]byte(sum), &in) == nil {
		str := func(keys ...string) string {
			for _, k := range keys {
				if v, ok := in[k].(string); ok && v != "" {
					return v
				}
			}
			return ""
		}
		if cmd := str("command", "cmd", "script"); cmd != "" {
			if d := str("cwd", "workdir", "working_directory"); d != "" {
				dirs = append(dirs, d)
			}
			return nil, append(dirs, commandDirs(cmd)...)
		}
		_, write := in["content"]
		_, replace := in["old_string"]
		_, many := in["edits"]
		if p := str("file_path", "filePath", "path", "notebook_path"); p != "" && (write || replace || many) {
			edits = append(edits, p)
		}
		return edits, nil
	}
	switch provider.ToolKind(tc.Kind) {
	case provider.ToolShell:
		return nil, commandDirs(sum)
	case provider.ToolEdit:
		for p := range strings.SplitSeq(sum, ", ") {
			if p = strings.Trim(p, "`\"' "); filepath.IsAbs(nativePath(p)) || !strings.ContainsAny(p, " \t\n") && p != "" {
				edits = append(edits, p)
			} else if m := absPathRE.FindString(p); m != "" {
				edits = append(edits, strings.TrimRight(m, "`\"'"))
			}
		}
	}
	return edits, nil
}

var (
	// absPathRE finds an absolute path in a line of words, to its end.
	absPathRE = regexp.MustCompile("(?:[A-Za-z]:[\\\\/]|/).*$")
	// goToRE finds the folder a command goes to: cd, pushd, Set-Location, or
	// git's -C.
	goToRE = regexp.MustCompile(`(?:^|[;&|(]|\s)(?:(?i:cd(?:\s+/d)?|pushd|chdir|set-location(?:\s+-(?:literal)?path)?)|git\s+-C)\s+("[^"\n]+"|'[^'\n]+'|[^\s;&|)]+)`)
)

func commandDirs(cmd string) []string {
	var dirs []string
	for _, m := range goToRE.FindAllStringSubmatch(cmd, -1) {
		if d := strings.Trim(m[1], `"'`); d != "" && d != "-" && !strings.HasPrefix(d, "~") && !strings.Contains(d, "$") {
			dirs = append(dirs, d)
		}
	}
	return dirs
}

// nativePath is a path as Git Bash on Windows writes it, /d/work, as
// Windows does; any other as it is.
func nativePath(p string) string {
	if runtime.GOOS == "windows" && len(p) >= 2 && p[0] == '/' && (len(p) == 2 || p[2] == '/') {
		return p[1:2] + `:\` + filepath.FromSlash(strings.TrimPrefix(p[2:], "/"))
	}
	return p
}
