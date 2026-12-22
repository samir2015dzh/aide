package machine

import (
	"context"
	"crypto/sha1"
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"maps"
	"os"
	"path"
	"path/filepath"
	"slices"
	"strings"

	"connectrpc.com/connect"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/reason"
)

// rollbackPlan is what putting a session's worktree at commit does to its
// files (工单 #310), read from the worktree as it stands: the preview shows
// it, and Workspace.Reset does it and nothing else.
type rollbackPlan struct {
	commit string
	was    string // where the session branch is
	token  string // see RollbackPreview.token
	// Tracked files that change; untracked ones a snapshot holds as they
	// are, which go; and those no snapshot holds, kept unless the owner says.
	changed, removed, fresh []planFile
}

// planFile's path is as git gives it: from the worktree's root, with /.
type planFile struct {
	path        string
	change      sessionv1.RollbackFileChange
	uncommitted bool
	inTheWay    bool
	staged      bool // in the index
}

const (
	reverted = sessionv1.RollbackFileChange_ROLLBACK_FILE_CHANGE_REVERTED
	deleted  = sessionv1.RollbackFileChange_ROLLBACK_FILE_CHANGE_DELETED
	restored = sessionv1.RollbackFileChange_ROLLBACK_FILE_CHANGE_RESTORED
	unstaged = sessionv1.RollbackFileChange_ROLLBACK_FILE_CHANGE_UNSTAGED
)

// rollbackListed is how many files each list of a preview sends at most.
const rollbackListed = 200

func (p *rollbackPlan) proto(turn uint32) *sessionv1.RollbackPreview {
	list := func(files []planFile) (out []*sessionv1.RollbackFile) {
		for _, f := range files[:min(len(files), rollbackListed)] {
			out = append(out, &sessionv1.RollbackFile{Path: strings.ToValidUTF8(f.path, "\uFFFD"), Change: f.change, Uncommitted: f.uncommitted, InTheWay: f.inTheWay})
		}
		return out
	}
	r := &sessionv1.RollbackPreview{Token: p.token, Turn: turn,
		Changed: list(p.changed), ChangedCount: uint32(len(p.changed)),
		Removed: list(p.removed), RemovedCount: uint32(len(p.removed)),
		NewFiles: list(p.fresh), NewCount: uint32(len(p.fresh))}
	for _, f := range p.changed {
		if f.uncommitted {
			r.UncommittedCount++
		}
	}
	r.InTheWayCount = uint32(len(p.inTheWay()))
	return r
}

// inTheWay lists the files no snapshot holds that cannot be kept.
func (p *rollbackPlan) inTheWay() (out []string) {
	for _, f := range p.fresh {
		if f.inTheWay {
			out = append(out, f.path)
		}
	}
	return out
}

// rawChange is one entry of git's raw diff: the blobs of a path on each
// side ("" for none, or not known) and its status.
type rawChange struct{ old, new, status string }

// rawDiff is git's raw diff (args) by path. Submodules are left out: a
// checkout leaves their folders alone.
func rawDiff(ctx context.Context, dir string, args ...string) (map[string]rawChange, error) {
	out, err := git(ctx, dir, append([]string{"diff", "--raw", "-z", "--no-abbrev", "--no-renames", "--no-relative", "--no-ext-diff", "--ignore-submodules=all"}, args...)...)
	if err != nil {
		return nil, err
	}
	blob := func(oid string) string {
		if strings.Trim(oid, "0") == "" {
			return ""
		}
		return oid
	}
	m := map[string]rawChange{}
	parts := strings.Split(out, "\x00") // ":oldmode newmode old new status", path, …
	for i := 0; i+1 < len(parts); i += 2 {
		f := strings.Fields(parts[i])
		if len(f) != 5 {
			return nil, fmt.Errorf("git diff: unexpected %q", parts[i])
		}
		m[parts[i+1]] = rawChange{blob(f[2]), blob(f[3]), f[4]}
	}
	return m, nil
}

// planRollback works out what putting sessionID's worktree at commit does.
// snapshots are the commits the session's files were recorded at, its base
// among them: a file no snapshot holds, at its path and as it is, is one
// only the worktree has. Whether a new file was staged makes no difference:
// git's own checkout would delete it.
func (w *Workspace) planRollback(ctx context.Context, repo, sessionID, commit string, snapshots []string) (*rollbackPlan, error) {
	wt := w.Path(sessionID)
	if err := readable(ctx, wt, commit); err != nil {
		return nil, err
	}
	p := &rollbackPlan{commit: commit}
	var err error
	if p.was, err = resolveRef(ctx, repo, "refs/heads/"+sessionBranch(ctx, repo, sessionID)); err != nil {
		return nil, err
	}
	head, err := git(ctx, wt, "rev-parse", "--verify", "-q", "HEAD^{commit}")
	if head = strings.TrimSpace(head); err != nil {
		if ctx.Err() != nil {
			return nil, err
		}
		head = p.was // the agent is on a branch without commits
	}
	toTarget, err := rawDiff(ctx, wt, commit, "--") // what the worktree's tracked files are, against the target
	if err != nil {
		return nil, err
	}
	sinceHead, err := rawDiff(ctx, wt, head, "--")
	if err != nil {
		return nil, err
	}
	stagedSinceHead, err := rawDiff(ctx, wt, "--cached", head, "--")
	if err != nil {
		return nil, err
	}
	stagedToTarget, err := rawDiff(ctx, wt, "--cached", commit, "--")
	if err != nil {
		return nil, err
	}
	index, err := git(ctx, wt, "ls-files", "-s", "-z")
	if err != nil {
		return nil, err
	}
	others, err := git(ctx, wt, "ls-files", "-z", "--others", "--exclude-standard")
	if err != nil {
		return nil, err
	}

	// Files of the owner's or the agent's own: not in the index, or only there.
	fresh := map[string]planFile{}
	for f := range strings.SplitSeq(others, "\x00") {
		if f != "" && !strings.HasSuffix(f, "/") { // a repository of its own ends with /: never cleaned
			fresh[f] = planFile{path: f}
		}
	}
	for f, c := range sinceHead {
		if c.status == "A" {
			fresh[f] = planFile{path: f, staged: true}
		}
	}
	if err := markInTheWay(ctx, wt, toTarget, index, fresh); err != nil {
		return nil, err
	}

	held, err := heldBlobs(ctx, wt, commit, snapshots, len(fresh) > 0)
	if err != nil {
		return nil, err
	}
	content := map[string]string{} // for the token: what each file that is not HEAD's holds
	var known []string
	for f := range fresh {
		if content[f], err = fileContent(ctx, wt, f); err != nil {
			return nil, err
		}
		if held[f] != nil || toTarget[f].old != "" {
			known = append(known, f)
		}
	}
	blobs, err := blobIDs(ctx, wt, known, commit)
	if err != nil {
		return nil, err
	}
	for f, n := range fresh {
		target, differs := toTarget[f]
		switch same := blobs[f] != "" && blobs[f] == target.old; {
		case same, n.staged && !differs: // as the target has it
		case blobs[f] != "" && held[f][blobs[f]] && target.old != "":
			p.changed = append(p.changed, planFile{path: f, change: reverted})
		case blobs[f] != "" && held[f][blobs[f]]:
			n.change = deleted
			p.removed = append(p.removed, n)
		default:
			n.change, n.uncommitted = deleted, true
			if target.old != "" {
				n.change, n.inTheWay = reverted, true
			}
			p.fresh = append(p.fresh, n)
		}
	}
	for f, c := range toTarget {
		if _, ok := fresh[f]; ok {
			continue
		}
		n := planFile{path: f, change: reverted}
		switch c.status {
		case "D":
			n.change = restored
		case "A":
			n.change = deleted
		}
		work, inWork := sinceHead[f]
		staged, inIndex := stagedSinceHead[f]
		n.uncommitted = inWork && work.status != "D" || inIndex && staged.status != "D"
		p.changed = append(p.changed, n)
	}
	for f, c := range stagedSinceHead { // the file is as the target has it, what is staged is not
		_, listed := toTarget[f]
		_, own := fresh[f]
		if t, ok := stagedToTarget[f]; ok && !listed && !own && c.status != "D" && t.status != "D" {
			p.changed = append(p.changed, planFile{path: f, change: unstaged, uncommitted: true})
		}
	}
	for _, l := range [][]planFile{p.changed, p.removed, p.fresh} {
		slices.SortFunc(l, func(a, b planFile) int { return strings.Compare(a.path, b.path) })
	}

	for f := range sinceHead {
		if _, ok := content[f]; !ok {
			if content[f], err = fileContent(ctx, wt, f); err != nil {
				return nil, err
			}
		}
	}
	h := sha256.New()
	fmt.Fprintf(h, "%s %s %s %q\n%q\n%q\n", commit, p.was, head, snapshots, index, others)
	for _, f := range slices.Sorted(maps.Keys(content)) {
		fmt.Fprintf(h, "%q %s\n", f, content[f])
	}
	p.token = hex.EncodeToString(h.Sum(nil))
	return p, nil
}

// readable is an error when the repository lacks objects of commit: nothing
// is touched then. A partial clone's are fetched as the checkout needs them.
func readable(ctx context.Context, repo, commit string) error {
	missing := missingObjects(ctx, repo, commit)
	if missing == "" {
		return nil
	}
	if out, err := git(ctx, repo, "config", "--get-regexp", `^remote\..*\.promisor$`); err == nil && strings.Contains(out, "true") {
		return nil
	}
	return errors.New(missing)
}

// markInTheWay marks in fresh what is on disk, but not in the index, where
// the target puts files that are not there now: the file itself, a file
// where it needs a folder, or the files of a folder where it needs a file.
// Ignored files are added to fresh: a checkout overwrites them as well. A
// repository of its own there is refused outright, as a checkout would
// delete it whole.
func markInTheWay(ctx context.Context, wt string, toTarget map[string]rawChange, index string, fresh map[string]planFile) error {
	key := func(f string) string { return f }
	var tracked map[string]bool
	names := map[string]string{} // fresh's own spelling of them
	add := func(f string) error {
		if tracked == nil {
			out, err := git(ctx, wt, "config", "--type=bool", "--get", "core.ignorecase") // an error: not set
			if ctx.Err() != nil {
				return err
			}
			if strings.TrimSpace(out) == "true" {
				key = strings.ToLower
			}
			tracked = map[string]bool{}
			for e := range strings.SplitSeq(index, "\x00") {
				if _, name, ok := strings.Cut(e, "\t"); ok {
					tracked[key(name)] = true
				}
			}
			for name := range fresh {
				names[key(name)] = name
			}
		}
		name, ok := names[key(f)]
		if !ok {
			if tracked[key(f)] {
				return nil
			}
			name = f
		}
		n := fresh[name]
		n.path, n.inTheWay = name, true
		fresh[name] = n
		return nil
	}
	dirs := map[string]bool{} // folders already looked at: true, there
	for f, c := range toTarget {
		if c.status != "D" && c.status != "T" {
			continue
		}
		if err := ctx.Err(); err != nil {
			return err
		}
		there := true
		for i := 0; there && i < len(f); i++ { // the folders it is in, from the root
			if f[i] != '/' {
				continue
			}
			d := f[:i]
			seen, ok := dirs[d]
			if !ok {
				st, err := os.Lstat(filepath.Join(wt, filepath.FromSlash(d)))
				if seen = err == nil && st.IsDir(); err == nil && !seen {
					if err := add(d); err != nil {
						return err
					}
				}
				dirs[d] = seen
			}
			there = seen
		}
		if !there {
			continue
		}
		abs := filepath.Join(wt, filepath.FromSlash(f))
		st, err := os.Lstat(abs)
		if err != nil {
			continue
		}
		if !st.IsDir() {
			if err := add(f); err != nil {
				return err
			}
			continue
		}
		err = filepath.WalkDir(abs, func(name string, d fs.DirEntry, err error) error {
			if err != nil {
				return err
			}
			rel, err := filepath.Rel(wt, name)
			if err != nil {
				return err
			}
			rel = filepath.ToSlash(rel)
			if path.Base(rel) == ".git" {
				return reason.New(connect.CodeFailedPrecondition, "rollback_repository_in_the_way",
					fmt.Sprintf("%s is a git repository of its own, where the target has a file: rolling back would delete it; move it out of the worktree first", path.Dir(rel)), "path", path.Dir(rel))
			}
			if d.IsDir() {
				return ctx.Err()
			}
			return add(rel)
		})
		if err != nil {
			return err
		}
	}
	return nil
}

// heldBlobs is, by path, what the snapshots hold of the paths that are not
// the same in all of them and the target: each one's changes from the one
// before. A snapshot that cannot be read holds nothing.
func heldBlobs(ctx context.Context, wt, target string, snapshots []string, needed bool) (map[string]map[string]bool, error) {
	held := map[string]map[string]bool{}
	if !needed {
		return held, nil
	}
	prev := target
	for _, c := range snapshots {
		if c == prev {
			continue
		}
		diff, err := rawDiff(ctx, wt, prev, c, "--")
		if ctx.Err() != nil {
			return nil, ctx.Err()
		}
		if err != nil {
			continue
		}
		for f, ch := range diff {
			if held[f] == nil {
				held[f] = map[string]bool{}
			}
			for _, b := range []string{ch.old, ch.new} {
				if b != "" {
					held[f][b] = true
				}
			}
		}
		prev = c
	}
	return held, nil
}

// fileContent names what f in the worktree is and holds.
func fileContent(ctx context.Context, wt, f string) (string, error) {
	if err := ctx.Err(); err != nil {
		return "", err
	}
	abs := filepath.Join(wt, filepath.FromSlash(f))
	st, err := os.Lstat(abs)
	switch {
	case err != nil:
		return "gone", nil
	case st.Mode()&fs.ModeSymlink != 0:
		to, _ := os.Readlink(abs)
		return fmt.Sprintf("link %q", to), nil
	case !st.Mode().IsRegular():
		return st.Mode().String(), nil
	}
	h := sha256.New()
	in, err := os.Open(abs)
	if err == nil {
		defer in.Close()
		_, err = io.Copy(h, in)
	}
	if err != nil { // it may not be read: what can be told of it
		return fmt.Sprintf("unreadable %s %d %d", st.Mode(), st.Size(), st.ModTime().UnixNano()), nil
	}
	return fmt.Sprintf("%s %x", st.Mode(), h.Sum(nil)), nil
}

// blobIDs is the blob git would store each file as ("" when it cannot be
// read), with ids as long as commit's.
func blobIDs(ctx context.Context, wt string, files []string, commit string) (map[string]string, error) {
	ids := map[string]string{}
	var regular []string
	for _, f := range files {
		abs := filepath.Join(wt, filepath.FromSlash(f))
		st, err := os.Lstat(abs)
		if err != nil {
			continue
		}
		if st.Mode()&fs.ModeSymlink != 0 {
			to, err := os.Readlink(abs)
			if err != nil {
				continue
			}
			b := fmt.Appendf(nil, "blob %d\x00%s", len(to), to)
			if len(commit) == sha256.Size*2 {
				ids[f] = fmt.Sprintf("%x", sha256.Sum256(b))
			} else {
				ids[f] = fmt.Sprintf("%x", sha1.Sum(b))
			}
			continue
		}
		in, err := os.Open(abs)
		if err != nil || !st.Mode().IsRegular() {
			continue
		}
		in.Close()
		regular = append(regular, f)
	}
	err := inBatches(regular, func(batch []string) error {
		out, err := git(ctx, wt, append([]string{"hash-object", "--"}, batch...)...)
		if err != nil {
			return err
		}
		for i, id := range strings.Fields(out) {
			ids[batch[i]] = id
		}
		return nil
	})
	return ids, err
}

// inBatches gives do the paths in runs that fit a command line anywhere.
func inBatches(paths []string, do func([]string) error) error {
	for len(paths) > 0 {
		n, size := 0, 0
		for n < len(paths) && (n == 0 || size+len(paths[n]) < 16<<10) {
			size += len(paths[n]) + 3
			n++
		}
		if err := do(paths[:n]); err != nil {
			return err
		}
		paths = paths[n:]
	}
	return nil
}
