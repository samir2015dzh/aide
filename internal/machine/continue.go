package machine

import (
	"cmp"
	"context"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"hash"
	"io"
	"os"
	"path/filepath"
	"regexp"
	"slices"
	"strings"
	"sync"
	"time"

	"connectrpc.com/connect"
	"github.com/oklog/ulid/v2"
	"google.golang.org/protobuf/proto"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/reason"
)

// Continue On (工单 #250, docs/continue-on.md): a session moves from this
// machine to another of the owner's, or comes here from one. Native resume
// does not cross machines (the agents keep their conversations on the
// machine, under its paths), so what moves is the session's worktree, as a
// snapshot in a git bundle, and its events; the session goes on there as a
// new one, its agent told what came before. The owner's device carries both
// between the machines through the relay: they are never in touch.

const (
	// continueRefPrefix holds a move's snapshot in the project's repository,
	// on both machines, while it lasts.
	continueRefPrefix = "refs/aide/continue/"
	// continueChunk is how much of the bundle one message carries.
	continueChunk = 256 << 10
	// continueMaxBundle: a bigger snapshot is refused (it would hold the
	// relay for long); without commits in common the whole history goes.
	continueMaxBundle = 1 << 30
	// continueIdle: a move that has not moved for this long is undone.
	continueIdle = 15 * time.Minute
	// continueKept: how long a machine remembers a session it took, so that
	// the owner's device can ask again whether it did.
	continueKept = 7 * 24 * time.Hour
	// continueCandidates: how many recent commits the other machine is asked
	// about.
	continueCandidates = 256
)

var continueIDRE = regexp.MustCompile(`^[a-z0-9][a-z0-9_-]{0,63}$`)

// continueRec is a move as a machine keeps it, until it is done or undone:
// what to clean up after one cut short, also across a restart.
type continueRec struct {
	// From: the session moves away from here; else it comes here.
	From bool `json:"from,omitempty"`
	// Session: the session moving away, or the one being made here.
	Session string `json:"session"`
	// Repo is the project's repository, where the ref is.
	Repo string `json:"repo"`
	// The snapshot (from): the worktree's HEAD, its index and files.
	Head  string `json:"head,omitempty"`
	Index string `json:"index,omitempty"`
	Tree  string `json:"tree,omitempty"`
	// Made (to): the session was made here.
	Made bool      `json:"made,omitempty"`
	At   time.Time `json:"at"`
}

// continues are the moves under way here, kept in the store too.
type continues struct {
	mu     sync.Mutex
	loaded bool
	recs   map[string]*continueRec
}

const kContinues = "continues"

func (s *Sessions) contLoad() {
	if s.cont.loaded {
		return
	}
	s.cont.loaded, s.cont.recs = true, map[string]*continueRec{}
	if b, err := s.st.Get(kContinues); err == nil && b != nil {
		json.Unmarshal(b, &s.cont.recs)
	}
}

func (s *Sessions) contSave() {
	b, _ := json.Marshal(s.cont.recs)
	if err := s.st.Set(kContinues, b); err != nil {
		s.log.Warn("storing the moves to other machines", "err", err)
	}
}

func (s *Sessions) contGet(id string) *continueRec {
	s.cont.mu.Lock()
	defer s.cont.mu.Unlock()
	s.contLoad()
	if r := s.cont.recs[id]; r != nil {
		c := *r
		return &c
	}
	return nil
}

// contPut stores r as the move id (nil: forgets it).
func (s *Sessions) contPut(id string, r *continueRec) {
	s.cont.mu.Lock()
	defer s.cont.mu.Unlock()
	s.contLoad()
	if r == nil {
		delete(s.cont.recs, id)
	} else {
		c := *r
		c.At = time.Now()
		s.cont.recs[id] = &c
	}
	s.contSave()
}

// contClaim stores r as the move id unless there is one by that id: then
// it is that one, unchanged (a copy), and r is not stored.
func (s *Sessions) contClaim(id string, r *continueRec) *continueRec {
	s.cont.mu.Lock()
	defer s.cont.mu.Unlock()
	s.contLoad()
	if had := s.cont.recs[id]; had != nil {
		c := *had
		return &c
	}
	c := *r
	c.At = time.Now()
	s.cont.recs[id] = &c
	s.contSave()
	return nil
}

func (s *Sessions) contFile(id, ext string) string {
	return filepath.Join(s.dataDir, "continue", id+ext)
}

func badContinueID(id string) error {
	if continueIDRE.MatchString(id) {
		return nil
	}
	return cerr(connect.CodeInvalidArgument, "bad continue id %q", id)
}

// ---------------------------------------------------------------------------
// The session's machine.

// PrepareContinue says whether session id can move to another machine
// (check_only), or freezes it, waits for its turn to end (or interrupts it),
// and snapshots its worktree for ReadContinue.
func (s *Sessions) PrepareContinue(ctx context.Context, p *Principal, req *machinev1.PrepareContinueRequest) (*machinev1.PrepareContinueResponse, error) {
	id := req.SessionId
	l, r, err := s.find(p, id, true)
	if err != nil {
		return nil, err
	}
	if !req.CheckOnly {
		if err := badContinueID(req.ContinueId); err != nil {
			return nil, err
		}
	}
	if l == nil {
		return nil, reason.New(connect.CodeFailedPrecondition, "continue_archived", fmt.Sprintf("session %s is archived: unarchive it to move it", id), "session", id)
	}
	if r.Workspace == identityv1.Workspace_WORKSPACE_IN_PLACE || s.ws.none {
		return nil, reason.New(connect.CodeFailedPrecondition, "continue_in_place",
			fmt.Sprintf("session %s works in place, in the project's own folder: it has no worktree of its own to move", id), "session", id)
	}
	proj, err := s.st.Project(r.ProjectID)
	if err != nil || proj == nil {
		return nil, reason.New(connect.CodeFailedPrecondition, "project_gone", fmt.Sprintf("project %q no longer exists", r.ProjectID), "project", r.ProjectID)
	}
	if r.Worktree == "" && r.Branch == "" {
		return nil, reason.New(connect.CodeFailedPrecondition, "continue_not_started", fmt.Sprintf("session %s has not started yet: nothing to move", id), "session", id)
	}
	res := &machinev1.PrepareContinueResponse{Agent: r.Agent, Project: projectIdentity(ctx, proj.Path)}
	if req.CheckOnly {
		if err := s.continueRefusal(ctx, proj.Path, r, ""); err != nil {
			return nil, err
		}
		l.mu.Lock()
		res.Busy = !idleForContinue(l)
		l.mu.Unlock()
		head, _ := continueHead(ctx, proj.Path, s.ws, r)
		res.Commits = recentCommits(ctx, proj.Path, head, r.BaseCommit)
		return res, nil
	}
	cid := req.ContinueId
	l.mu.Lock()
	if l.continuing != "" && l.continuing != cid {
		l.mu.Unlock()
		return nil, reason.New(connect.CodeFailedPrecondition, "continue_under_way", fmt.Sprintf("session %s is already moving to another machine", id), "session", id)
	}
	l.continuing = cid
	l.mu.Unlock()
	s.contPut(cid, &continueRec{From: true, Session: id, Repo: proj.Path})
	ok := false
	defer func() {
		if !ok {
			s.abortFrom(context.WithoutCancel(ctx), cid)
		}
	}()
	if err := s.settleForContinue(ctx, l, req.Interrupt, "owner: moving to another machine"); err != nil {
		return nil, err
	}
	l.mu.Lock()
	r = cloneRow(l.row)
	l.mu.Unlock()
	head, index, tree, err := s.continueSnapshot(ctx, proj.Path, r, cid)
	if err != nil {
		return nil, err
	}
	s.contPut(cid, &continueRec{From: true, Session: id, Repo: proj.Path, Head: head, Index: index, Tree: tree})
	res.Commits = recentCommits(ctx, proj.Path, head, r.BaseCommit)
	ok = true
	s.audit.Log(AuditRecord{Kind: "session.continue", Subject: p.ID(), Session: id, Action: "prepare", Decision: "allow", Detail: "continue=" + cid})
	return res, nil
}

// idleForContinue: no turn runs, starts or waits to (l.mu held).
func idleForContinue(l *live) bool {
	st := l.row.Status
	return (st == sessionv1.SessionStatus_SESSION_STATUS_IDLE || st == sessionv1.SessionStatus_SESSION_STATUS_CRASHED) &&
		!l.warming && l.rollback == nil && len(l.followUps) == 0 && l.retryTimer == nil
}

// settleForContinue waits until the session's turn has ended, interrupting
// it when interrupt, for the reason by.
func (s *Sessions) settleForContinue(ctx context.Context, l *live, interrupt bool, by string) error {
	var asked time.Time
	for {
		l.mu.Lock()
		idle := idleForContinue(l)
		l.mu.Unlock()
		if idle {
			return nil
		}
		if interrupt && time.Since(asked) > 2*time.Second {
			s.interrupt(l, by)
			asked = time.Now()
		}
		select {
		case <-ctx.Done():
			return ctx.Err()
		case <-time.After(100 * time.Millisecond):
		}
	}
}

// continueHead is the commit the session's worktree is at: its HEAD, else
// (no worktree any more) its branch.
func continueHead(ctx context.Context, repo string, ws *Workspace, r *sessionRow) (string, error) {
	if ws.Exists(r.ID) {
		out, err := git(ctx, ws.Path(r.ID), "rev-parse", "--verify", "HEAD^{commit}")
		return strings.TrimSpace(out), err
	}
	return resolveRef(ctx, repo, "refs/heads/"+sessionBranch(ctx, repo, r.ID))
}

// continueRefusal says why the session's worktree can't move as it is:
// git in the middle of a merge or rebase, unresolved conflicts, changed
// submodules or Git LFS files (whose contents a bundle does not carry).
// tree, when set, is the snapshot's.
func (s *Sessions) continueRefusal(ctx context.Context, repo string, r *sessionRow, tree string) error {
	wt := s.ws.Path(r.ID)
	if s.ws.Exists(r.ID) {
		for _, f := range []string{"MERGE_HEAD", "rebase-merge", "rebase-apply", "CHERRY_PICK_HEAD", "REVERT_HEAD"} {
			p, err := git(ctx, wt, "rev-parse", "--git-path", f)
			if p = strings.TrimSpace(p); err == nil && p != "" {
				if !filepath.IsAbs(p) {
					p = filepath.Join(wt, p)
				}
				if _, err := os.Stat(p); err == nil {
					return reason.New(connect.CodeFailedPrecondition, "continue_conflict",
						fmt.Sprintf("session %s's worktree is in the middle of a git merge, rebase or cherry-pick: finish or abort it first", r.ID), "session", r.ID)
				}
			}
		}
		if out, err := git(ctx, wt, "ls-files", "-u"); err == nil && strings.TrimSpace(out) != "" {
			return reason.New(connect.CodeFailedPrecondition, "continue_conflict",
				fmt.Sprintf("session %s's worktree has unresolved conflicts: resolve them first", r.ID), "session", r.ID)
		}
	}
	if tree == "" {
		head, err := continueHead(ctx, repo, s.ws, r)
		if err != nil {
			return err
		}
		tree = head
	}
	base := r.BaseCommit
	if base == "" || !isCommit(ctx, repo, base) {
		return nil
	}
	out, err := git(ctx, repo, "diff", "--raw", "-z", "--no-renames", "--no-ext-diff", base, tree)
	if err != nil {
		return err
	}
	var paths []string
	f := strings.Split(out, "\x00")
	for i := 0; i+1 < len(f); i += 2 {
		meta, path := strings.Fields(f[i]), f[i+1]
		if len(meta) >= 2 && (meta[0] == ":160000" || meta[1] == "160000") {
			return reason.New(connect.CodeFailedPrecondition, "continue_submodule",
				fmt.Sprintf("session %s changed submodule %s: a submodule's changes can't move with it", r.ID, path), "session", r.ID)
		}
		paths = append(paths, path)
	}
	for chunk := range slices.Chunk(paths, 200) {
		out, err := git(ctx, repo, append([]string{"check-attr", "-z", "filter", "--source", tree, "--"}, chunk...)...)
		if err != nil {
			// git before 2.40 has no --source: the attributes as checked out.
			if out, err = git(ctx, cmp.Or(dirIf(s.ws.Exists(r.ID), wt), repo), append([]string{"check-attr", "-z", "filter", "--"}, chunk...)...); err != nil {
				return err
			}
		}
		a := strings.Split(out, "\x00")
		for i := 0; i+2 < len(a); i += 3 {
			if a[i+2] == "lfs" {
				return reason.New(connect.CodeFailedPrecondition, "continue_lfs",
					fmt.Sprintf("session %s changed %s, a Git LFS file: its contents can't move with it", r.ID, a[i]), "session", r.ID)
			}
		}
	}
	return nil
}

func dirIf(ok bool, dir string) string {
	if ok {
		return dir
	}
	return ""
}

// continueSnapshot commits the session's worktree as it stands, leaving the
// worktree and its index untouched: its index (staged changes) as a commit
// on HEAD, and its files (unstaged changes and untracked files, ignored ones
// not) on that, held by continueRefPrefix+cid. A session without a worktree
// any more is its branch.
func (s *Sessions) continueSnapshot(ctx context.Context, repo string, r *sessionRow, cid string) (head, index, tree string, err error) {
	head, err = continueHead(ctx, repo, s.ws, r)
	if err != nil {
		return "", "", "", fmt.Errorf("the session's commit: %w", err)
	}
	index, tree = head, head
	if s.ws.Exists(r.ID) {
		wt := s.ws.Path(r.ID)
		idx, err := git(ctx, wt, "rev-parse", "--git-path", "index")
		if err != nil {
			return "", "", "", err
		}
		if idx = strings.TrimSpace(idx); !filepath.IsAbs(idx) {
			idx = filepath.Join(wt, idx)
		}
		if err := os.MkdirAll(filepath.Dir(s.contFile(cid, "")), 0o700); err != nil {
			return "", "", "", err
		}
		// A shadow index: a copy of the real one, which stays as it is.
		shadow := s.contFile(cid, ".index")
		defer os.Remove(shadow)
		writeTree := func(add bool) (string, error) {
			os.Remove(shadow)
			if b, err := os.ReadFile(idx); err == nil {
				if err := os.WriteFile(shadow, b, 0o600); err != nil {
					return "", err
				}
			}
			env := []string{"GIT_INDEX_FILE=" + shadow}
			if add {
				if _, err := gitEnv(ctx, wt, env, "add", "-A"); err != nil {
					return "", err
				}
			}
			t, err := gitEnv(ctx, wt, env, "write-tree")
			return strings.TrimSpace(t), err
		}
		staged, err := writeTree(false)
		if err != nil {
			return "", "", "", reason.New(connect.CodeFailedPrecondition, "continue_conflict", fmt.Sprintf("session %s's staged changes can't be read: %v", r.ID, err), "session", r.ID)
		}
		files, err := writeTree(true)
		if err != nil {
			return "", "", "", fmt.Errorf("the worktree's files: %w", err)
		}
		commit := func(tree, parent, what string) (string, error) {
			c, err := git(ctx, wt, "-c", "user.name=Aide", "-c", "user.email=aide@localhost", "commit-tree", tree, "-p", parent, "-m", fmt.Sprintf("aide %s continue %s: %s", r.ID, cid, what))
			return strings.TrimSpace(c), err
		}
		if index, err = commit(staged, head, "index"); err != nil {
			return "", "", "", err
		}
		if tree, err = commit(files, index, "worktree"); err != nil {
			return "", "", "", err
		}
	}
	for _, t := range []string{index, tree} {
		if err := s.continueRefusal(ctx, repo, r, t); err != nil {
			return "", "", "", err
		}
	}
	if _, err := git(ctx, repo, "update-ref", continueRefPrefix+cid, tree); err != nil {
		return "", "", "", err
	}
	return head, index, tree, nil
}

// gitEnv is git with env added to the process's environment.
func gitEnv(ctx context.Context, dir string, env []string, args ...string) (string, error) {
	ctx, cancel := context.WithTimeout(ctx, 2*time.Minute)
	defer cancel()
	out, errb, err := runGit(ctx, dir, append(os.Environ(), env...), args)
	if err != nil {
		return out, fmt.Errorf("git %s: %w: %s", strings.Join(args, " "), err, errb)
	}
	return out, nil
}

// recentCommits are the commits the other machine is asked whether it has:
// head's latest, and base.
func recentCommits(ctx context.Context, repo, head, base string) []string {
	var out []string
	if head != "" {
		if s, err := git(ctx, repo, "rev-list", fmt.Sprintf("--max-count=%d", continueCandidates), head); err == nil {
			out = strings.Fields(s)
		}
	}
	if base != "" && len(base) >= 40 && !slices.Contains(out, base) {
		out = append(out, base)
	}
	return out
}

// projectIdentity is how another machine tells repo's project is the same.
func projectIdentity(ctx context.Context, repo string) *machinev1.ContinueProject {
	p := &machinev1.ContinueProject{}
	if u, err := git(ctx, repo, "config", "--get", "remote.origin.url"); err == nil {
		p.Origin = normalizeOrigin(u)
	}
	if roots, err := git(ctx, repo, "rev-list", "--max-parents=0", "HEAD"); err == nil {
		p.Roots = strings.Fields(roots)
	}
	return p
}

// normalizeOrigin makes the addresses one repository is cloned from alike:
// https://host/owner/repo.git, git@host:owner/repo and ssh://git@host:22/owner/repo
// are all host/owner/repo.
func normalizeOrigin(u string) string {
	u = strings.ToLower(strings.TrimSpace(u))
	if u == "" {
		return ""
	}
	if i := strings.Index(u, "://"); i >= 0 {
		u = u[i+3:]
		host, path, _ := strings.Cut(u, "/")
		if at := strings.LastIndex(host, "@"); at >= 0 {
			host = host[at+1:]
		}
		if h, _, ok := strings.Cut(host, ":"); ok {
			host = h
		}
		u = host + "/" + path
	} else {
		if at := strings.Index(u, "@"); at >= 0 && at < strings.IndexAny(u+":", ":/") {
			u = u[at+1:]
		}
		if c := strings.Index(u, ":"); c >= 0 && (strings.Index(u, "/") < 0 || c < strings.Index(u, "/")) {
			u = u[:c] + "/" + u[c+1:]
		}
	}
	u = strings.TrimSuffix(strings.TrimRight(u, "/"), ".git")
	return strings.TrimRight(u, "/")
}

// ReadContinue sends the move's snapshot as a git bundle without the
// commits the other machine has, then the session's events.
func (s *Sessions) ReadContinue(ctx context.Context, req *machinev1.ReadContinueBundleRequest, send func(*machinev1.ContinueChunk) error) error {
	cid := req.ContinueId
	if err := badContinueID(cid); err != nil {
		return err
	}
	rec := s.contGet(cid)
	if rec == nil || !rec.From || rec.Tree == "" {
		return reason.New(connect.CodeNotFound, "continue_unknown", fmt.Sprintf("no move %s under way here", cid))
	}
	s.mu.Lock()
	l := s.live[rec.Session]
	s.mu.Unlock()
	if l == nil {
		return reason.New(connect.CodeFailedPrecondition, "continue_unknown", fmt.Sprintf("session %s is no longer here", rec.Session))
	}
	l.mu.Lock()
	r := cloneRow(l.row)
	frozen := l.continuing == cid
	l.mu.Unlock()
	if !frozen {
		return reason.New(connect.CodeFailedPrecondition, "continue_unknown", fmt.Sprintf("the move of session %s was undone", rec.Session))
	}
	s.contPut(cid, rec) // still moving
	file := s.contFile(cid, ".bundle")
	args := []string{"bundle", "create", "-q", file + ".part", continueRefPrefix + cid}
	for _, h := range req.Have {
		if len(h) >= 40 && !strings.HasPrefix(h, "-") {
			args = append(args, "^"+h)
		}
	}
	if _, err := gitUnlimited(ctx, rec.Repo, args...); err != nil {
		os.Remove(file + ".part")
		return fmt.Errorf("making the bundle: %w", err)
	}
	if err := os.Rename(file+".part", file); err != nil {
		return err
	}
	f, err := os.Open(file)
	if err != nil {
		return err
	}
	defer f.Close()
	h := sha256.New()
	size, err := io.Copy(h, f)
	if err != nil {
		return err
	}
	if size > continueMaxBundle {
		return reason.New(connect.CodeFailedPrecondition, "continue_too_big",
			fmt.Sprintf("session %s's snapshot is %d MiB, more than the %d MiB a move carries", r.ID, size>>20, continueMaxBundle>>20), "session", r.ID)
	}
	maxSeq, err := s.st.MaxSeq(r.ID)
	if err != nil {
		return err
	}
	count, err := s.st.CountEvents(r.ID, maxSeq)
	if err != nil {
		return err
	}
	hdr := &machinev1.ContinueHeader{ContinueId: cid, Session: s.toProto(r), FromMachineId: s.machineID, FromWorktree: r.Worktree,
		BundleSize: uint64(size), BundleSha256: hex.EncodeToString(h.Sum(nil)), Ref: continueRefPrefix + cid,
		Head: rec.Head, Index: rec.Index, Worktree: rec.Tree, Base: r.BaseCommit, Events: count, QuestionTimeout: int32(r.QuestionTimeout)}
	for t := uint32(1); t <= r.Progress.GetTurnCount(); t++ {
		if c, _ := s.st.TurnCommit(r.ID, t); c != "" {
			hdr.Turns = append(hdr.Turns, &machinev1.ContinueTurn{Turn: t, Commit: c})
		}
	}
	if err := send(&machinev1.ContinueChunk{Kind: &machinev1.ContinueChunk_Header{Header: hdr}}); err != nil {
		return err
	}
	if _, err := f.Seek(0, io.SeekStart); err != nil {
		return err
	}
	for {
		buf := make([]byte, continueChunk) // each its own: in process, it is read after send returns
		n, err := io.ReadFull(f, buf)
		if n > 0 {
			if err := send(&machinev1.ContinueChunk{Kind: &machinev1.ContinueChunk_Bundle{Bundle: buf[:n]}}); err != nil {
				return err
			}
		}
		if err == io.EOF || err == io.ErrUnexpectedEOF {
			break
		}
		if err != nil {
			return err
		}
	}
	var after uint64
	for after < maxSeq {
		evs, err := s.st.Events(r.ID, after, 500)
		if err != nil {
			return err
		}
		if len(evs) == 0 {
			break
		}
		batch := &machinev1.ContinueEvents{}
		size := 0
		for _, e := range evs {
			if e.Seq > maxSeq {
				break
			}
			after = e.Seq
			batch.Events = append(batch.Events, e)
			if size += proto.Size(e); size > 1<<20 {
				if err := send(&machinev1.ContinueChunk{Kind: &machinev1.ContinueChunk_Events{Events: batch}}); err != nil {
					return err
				}
				batch, size = &machinev1.ContinueEvents{}, 0
			}
		}
		if len(batch.Events) > 0 {
			if err := send(&machinev1.ContinueChunk{Kind: &machinev1.ContinueChunk_Events{Events: batch}}); err != nil {
				return err
			}
		}
		if evs[len(evs)-1].Seq > maxSeq {
			break
		}
	}
	s.contPut(cid, rec)
	return nil
}

// FinishContinue archives the session that went on on another machine as
// to, saying so. Asked again, it does nothing more.
func (s *Sessions) FinishContinue(ctx context.Context, p *Principal, req *machinev1.FinishContinueRequest) (*sessionv1.Session, error) {
	cid, id := req.ContinueId, req.SessionId
	if err := badContinueID(cid); err != nil {
		return nil, err
	}
	if rec := s.contGet(cid); rec != nil && rec.From && rec.Session != id {
		return nil, cerr(connect.CodeInvalidArgument, "move %s is of session %s, not %s", cid, rec.Session, id)
	}
	l, r, err := s.find(p, id, false)
	if err != nil {
		return nil, err
	}
	meta := s.metaOfRow(r)
	meta.ContinuedToSessionID, meta.ContinuedToMachineID = req.ToSessionId, req.ToMachineId
	var dropped []message
	if l != nil {
		l.mu.Lock()
		if !l.row.metaLoaded {
			l.row.meta, l.row.metaLoaded = s.loadSessionMeta(id), true
		}
		l.row.meta.ContinuedToSessionID, l.row.meta.ContinuedToMachineID = req.ToSessionId, req.ToMachineId
		s.saveSessionMeta(id, l.row.meta)
		l.continuing = ""
		// What other agents asked of it goes nowhere now: it went on elsewhere.
		dropped, l.asked = l.asked, nil
		s.saveAsked(l)
		l.mu.Unlock()
	} else {
		s.saveSessionMeta(id, meta)
	}
	s.dropQueuedMessages(id, dropped...)
	var out *sessionv1.Session
	if l != nil {
		if out, err = s.Archive(ctx, p, id); err != nil {
			return nil, err
		}
	} else {
		r.meta, r.metaLoaded = meta, true
		out = s.toProto(r)
		s.changed(id)
	}
	s.dropContinue(ctx, cid)
	s.audit.Log(AuditRecord{Kind: "session.continue", Subject: p.ID(), Session: id, Action: "finish", Decision: "allow",
		Detail: fmt.Sprintf("continue=%s to=%s machine=%s", cid, req.ToSessionId, req.ToMachineId)})
	return out, nil
}

// AbortContinue undoes the move cid here: the session moving away takes
// turns again; one not made here yet is not made. It returns the session
// made here when it was.
func (s *Sessions) AbortContinue(ctx context.Context, cid string) (string, error) {
	if err := badContinueID(cid); err != nil {
		return "", err
	}
	rec := s.contGet(cid)
	if rec != nil && !rec.From {
		if rec.Made {
			return rec.Session, nil
		}
		return "", nil // ReceiveContinue undoes its own when its stream ends
	}
	s.abortFrom(ctx, cid)
	return "", nil
}

// abortFrom unfreezes the session moving away as cid and drops its snapshot.
func (s *Sessions) abortFrom(ctx context.Context, cid string) {
	s.mu.Lock()
	var ls []*live
	for _, l := range s.live {
		ls = append(ls, l)
	}
	s.mu.Unlock()
	for _, l := range ls {
		l.mu.Lock()
		was := l.continuing == cid
		if was {
			l.continuing = ""
		}
		l.mu.Unlock()
		if was {
			s.log.Info("move to another machine undone", "session", l.id, "continue", cid)
			go s.startAsked(l)
		}
	}
	s.dropContinue(ctx, cid)
}

// dropContinue forgets the move cid here: its ref, bundle and record.
func (s *Sessions) dropContinue(ctx context.Context, cid string) {
	if rec := s.contGet(cid); rec != nil && rec.Repo != "" {
		git(ctx, rec.Repo, "update-ref", "-d", continueRefPrefix+cid)
	}
	os.Remove(s.contFile(cid, ".bundle"))
	os.Remove(s.contFile(cid, ".bundle.part"))
	os.Remove(s.contFile(cid, ".index"))
	s.contPut(cid, nil)
}

// sweepContinues undoes the moves that stopped moving (the owner's device
// went away mid-way, or this machine restarted: nothing is frozen then), and
// forgets, after a while, the sessions it took.
func (s *Sessions) sweepContinues(ctx context.Context, now time.Time) {
	s.cont.mu.Lock()
	s.contLoad()
	type stale struct {
		id  string
		rec continueRec
	}
	var old []stale
	for id, r := range s.cont.recs {
		limit := continueIdle
		if r.Made {
			limit = continueKept
		}
		if now.Sub(r.At) > limit {
			old = append(old, stale{id, *r})
		}
	}
	s.cont.mu.Unlock()
	for _, o := range old {
		if o.rec.From {
			s.abortFrom(ctx, o.id)
		} else if !o.rec.Made {
			s.undoReceive(ctx, o.id, &o.rec)
		} else {
			s.contPut(o.id, nil)
		}
	}
}

// RecoverContinues, as aided starts, undoes the moves a restart cut short:
// nothing is frozen any more, and a session half made here is removed (one
// made all the way, its record not updated yet, is kept).
func (s *Sessions) RecoverContinues(ctx context.Context) {
	s.cont.mu.Lock()
	s.contLoad()
	recs := map[string]continueRec{}
	for id, r := range s.cont.recs {
		recs[id] = *r
	}
	s.cont.mu.Unlock()
	for id, r := range recs {
		switch {
		case r.From:
			s.dropContinue(ctx, id)
		case r.Made:
		case r.Session != "":
			if row, _ := s.st.Session(r.Session); row != nil {
				r.Made = true
				s.contPut(id, &r)
				git(ctx, r.Repo, "update-ref", "-d", continueRefPrefix+id)
				os.Remove(s.contFile(id, ".bundle"))
				continue
			}
			fallthrough
		default:
			s.undoReceive(ctx, id, &r)
		}
	}
}

// ---------------------------------------------------------------------------
// The machine it moves to.

// CheckContinue finds the project here that is the same as req's (by its
// origin, else a root commit) and says which of req's commits are here; it
// refuses when there is none, or the agent can't run here.
func (s *Sessions) CheckContinue(ctx context.Context, req *machinev1.CheckContinueRequest) (*machinev1.CheckContinueResponse, error) {
	proj, err := s.sameProject(ctx, req.Project)
	if err != nil {
		return nil, err
	}
	if err := s.agentForContinue(req.Agent, proj); err != nil {
		return nil, err
	}
	res := &machinev1.CheckContinueResponse{ProjectId: proj.ID}
	for chunk := range slices.Chunk(req.Commits, 256) {
		args := []string{"rev-list", "--no-walk", "--ignore-missing"}
		for _, c := range chunk {
			if len(c) >= 40 && !strings.HasPrefix(c, "-") {
				args = append(args, c)
			}
		}
		if out, err := git(ctx, proj.Path, args...); err == nil {
			res.Have = append(res.Have, strings.Fields(out)...)
		}
	}
	return res, nil
}

func (s *Sessions) sameProject(ctx context.Context, want *machinev1.ContinueProject) (*Project, error) {
	projects, err := s.st.Projects()
	if err != nil {
		return nil, err
	}
	var byRoot *Project
	for i := range projects {
		p := &projects[i]
		if p.InPlace() || p.ID == aideBridgeProject {
			continue
		}
		id := projectIdentity(ctx, p.Path)
		if want.GetOrigin() != "" && id.Origin == want.GetOrigin() {
			return p, nil
		}
		if byRoot == nil && slices.ContainsFunc(id.Roots, func(r string) bool { return slices.Contains(want.GetRoots(), r) }) {
			byRoot = p
		}
	}
	if byRoot != nil {
		return byRoot, nil
	}
	return nil, reason.New(connect.CodeFailedPrecondition, "continue_no_project",
		"this machine has no project of the same repository (with a worktree of its own): add one here first")
}

func (s *Sessions) agentForContinue(agent string, proj *Project) error {
	if s.provider(agent) == nil {
		return reason.New(connect.CodeFailedPrecondition, "continue_no_agent", fmt.Sprintf("%s is not on this machine", agent), "agent", agent)
	}
	if info := s.info(agent); !info.Available {
		return reason.New(connect.CodeFailedPrecondition, "continue_no_agent", unavailable(agent, info), "agent", agent)
	}
	if !proj.AllowsAgent(agent) {
		return reason.New(connect.CodeFailedPrecondition, "continue_no_agent",
			fmt.Sprintf("project %q here is not set up for %s", proj.ID, agent), "agent", agent)
	}
	return nil
}

// ReceiveContinue takes a session another machine sends (header, bundle,
// events, from next until io.EOF) and makes it here: the snapshot checked
// and fetched, a worktree of its own with the files and index the snapshot
// holds, the events as they were, and its next turn's agent told what came
// before (continueNotice). Anything short of that leaves nothing behind.
func (s *Sessions) ReceiveContinue(ctx context.Context, p *Principal, next func() (*machinev1.ContinueChunk, error)) (*sessionv1.Session, error) {
	first, err := next()
	if err != nil {
		return nil, err
	}
	h := first.GetHeader()
	if h == nil {
		return nil, cerr(connect.CodeInvalidArgument, "the header comes first")
	}
	cid := h.ContinueId
	if err := badContinueID(cid); err != nil {
		return nil, err
	}
	again := func(rec *continueRec) (*sessionv1.Session, error) {
		if !rec.From && rec.Made { // asked again: made already
			return s.Get(p, rec.Session)
		}
		return nil, reason.New(connect.CodeFailedPrecondition, "continue_under_way", fmt.Sprintf("move %s is under way here already", cid))
	}
	if rec := s.contGet(cid); rec != nil {
		return again(rec)
	}
	src := h.Session
	if src == nil || h.BundleSize == 0 || len(h.Head) < 40 || len(h.Index) < 40 || len(h.Worktree) < 40 {
		return nil, cerr(connect.CodeInvalidArgument, "an incomplete header")
	}
	if h.BundleSize > continueMaxBundle {
		return nil, reason.New(connect.CodeFailedPrecondition, "continue_too_big", fmt.Sprintf("the snapshot is %d MiB, more than %d MiB", h.BundleSize>>20, continueMaxBundle>>20))
	}
	if s.paused() {
		return nil, reason.New(connect.CodeUnavailable, "machine_paused", "this machine is paused by its owner")
	}
	proj, err := s.st.Project(h.ProjectId)
	if err != nil {
		return nil, err
	}
	if proj == nil || proj.InPlace() {
		return nil, reason.New(connect.CodeFailedPrecondition, "continue_no_project", fmt.Sprintf("project %q is not here, with a worktree of its own", h.ProjectId))
	}
	if err := s.agentForContinue(src.Agent, proj); err != nil {
		return nil, err
	}
	id := "s_" + strings.TrimPrefix(s.machineID, "m_")[:8] + "_" + strings.ToLower(ulid.Make().String())
	rec := &continueRec{Session: id, Repo: proj.Path}
	// Looked for and kept at once (工单 #297 #22): the same move asked
	// twice at a time (a client's retry) makes one session.
	if had := s.contClaim(cid, rec); had != nil {
		return again(had)
	}
	made := false
	defer func() {
		if !made {
			s.undoReceive(context.WithoutCancel(ctx), cid, rec)
		}
	}()

	// The bundle, checked as it comes.
	if err := os.MkdirAll(filepath.Dir(s.contFile(cid, "")), 0o700); err != nil {
		return nil, err
	}
	file := s.contFile(cid, ".bundle")
	f, err := os.Create(file)
	if err != nil {
		return nil, err
	}
	sum := sha256.New()
	var got, events uint64
	var lastSeq uint64
	var c *machinev1.ContinueChunk
	for {
		if c, err = next(); err != nil {
			break
		}
		switch k := c.Kind.(type) {
		case *machinev1.ContinueChunk_Bundle:
			if events > 0 {
				err = cerr(connect.CodeInvalidArgument, "the bundle comes before the events")
				break
			}
			if got += uint64(len(k.Bundle)); got > h.BundleSize {
				err = reason.New(connect.CodeDataLoss, "continue_corrupt", "the snapshot came longer than said")
				break
			}
			sum.Write(k.Bundle)
			_, err = f.Write(k.Bundle)
		case *machinev1.ContinueChunk_Events:
			for _, e := range k.Events.GetEvents() {
				if e.Seq <= lastSeq {
					err = cerr(connect.CodeInvalidArgument, "events out of order")
					break
				}
				lastSeq = e.Seq
			}
			if err == nil {
				events += uint64(len(k.Events.GetEvents()))
				err = s.st.ImportEvents(id, k.Events.GetEvents())
			}
		default:
			err = cerr(connect.CodeInvalidArgument, "a second header")
		}
		if err != nil {
			break
		}
		s.contPut(cid, rec) // still moving
	}
	if closeErr := f.Close(); err == io.EOF {
		err = closeErr
	}
	if err != nil {
		return nil, err
	}
	if got != h.BundleSize || !sumIs(sum, h.BundleSha256) {
		return nil, reason.New(connect.CodeDataLoss, "continue_corrupt", fmt.Sprintf("the snapshot came damaged (%d of %d bytes, or not the SHA-256 it was sent with): nothing was made, try again", got, h.BundleSize))
	}
	if events != h.Events {
		return nil, reason.New(connect.CodeDataLoss, "continue_corrupt", fmt.Sprintf("%d of the session's %d events came: nothing was made, try again", events, h.Events))
	}
	if _, err := gitUnlimited(ctx, proj.Path, "bundle", "verify", "-q", file); err != nil {
		return nil, reason.New(connect.CodeFailedPrecondition, "continue_corrupt", fmt.Sprintf("the snapshot does not fit project %q's repository here: %v", proj.ID, err))
	}
	if _, err := gitUnlimited(ctx, proj.Path, "fetch", "-q", "--no-tags", "--no-write-fetch-head", file, h.Ref+":"+continueRefPrefix+cid); err != nil {
		return nil, fmt.Errorf("fetching the snapshot: %w", err)
	}
	for _, c := range []string{h.Head, h.Index, h.Worktree} {
		if !isCommit(ctx, proj.Path, c) {
			return nil, reason.New(connect.CodeDataLoss, "continue_corrupt", "the snapshot lacks its commit "+short(c))
		}
	}

	// Its worktree: HEAD as there, the files and the index as they were.
	_, branch, err := s.ws.Create(ctx, proj.Path, h.Head, id)
	if err != nil {
		return nil, fmt.Errorf("its worktree: %w", err)
	}
	wt := s.ws.Path(id)
	if _, err := gitUnlimited(ctx, wt, "read-tree", "-u", "--reset", h.Worktree); err != nil {
		return nil, fmt.Errorf("its files: %w", err)
	}
	if _, err := git(ctx, wt, "read-tree", h.Index); err != nil {
		return nil, fmt.Errorf("its staged changes: %w", err)
	}
	if err := s.ws.CopyIncluded(ctx, proj.Path, id); err != nil {
		s.log.Warn("copying .worktreeinclude files", "session", id, "err", err)
	}
	if err := s.ws.CopyAntigravityIgnore(ctx, proj.Path, id); err != nil {
		s.log.Warn("copying .antigravityignore", "session", id, "err", err)
	}
	for _, t := range h.Turns {
		if len(t.Commit) >= 40 && isCommit(ctx, proj.Path, t.Commit) {
			if err := s.st.PutTurn(id, t.Turn, t.Commit); err != nil {
				return nil, err
			}
			if err := s.ws.WriteCheckpoint(ctx, proj.Path, id, t.Turn, t.Commit); err != nil {
				s.log.Warn("checkpoint of a moved turn", "session", id, "turn", t.Turn, "err", err)
			}
		}
	}

	// The session.
	evs, err := s.allEvents(id)
	if err != nil {
		return nil, err
	}
	turns := src.Progress.GetTurnCount()
	base := h.Base
	if len(base) < 40 || !isCommit(ctx, proj.Path, base) {
		base = h.Head
	}
	now := time.Now()
	prog := proto.CloneOf(src.Progress)
	if prog == nil {
		prog = &sessionv1.SessionProgress{}
	}
	prog.Phase, prog.CurrentTool, prog.PendingQuestion, prog.TurnStartedAt = "idle", "", nil, nil
	targetAgent := cmp.Or(strings.TrimSpace(h.TargetAgent), src.Agent)
	targetModel := cmp.Or(strings.TrimSpace(h.TargetModel), src.Model)
	if targetAgent != src.Agent && strings.TrimSpace(h.TargetModel) == "" {
		targetModel = ""
	}
	meta := sessionMeta{AcpAutoAllow: src.AcpAutoAllow, ContinuedFromSessionID: src.SessionId, ContinuedFromMachineID: h.FromMachineId}
	if targetAgent != src.Agent {
		meta.HandedOffFromSessionID = src.SessionId
		meta.HandedOffFromAgent = src.Agent
	}
	r := &sessionRow{ID: id, ProjectID: proj.ID, Agent: targetAgent, Status: sessionv1.SessionStatus_SESSION_STATUS_IDLE, CreatedBy: p.ID(),
		Model: targetModel, Effort: src.Effort, Mode: src.Mode, BaseCommit: base, Branch: branch, Worktree: wt,
		Workspace: identityv1.Workspace_WORKSPACE_WORKTREE, QuestionTimeout: int(h.QuestionTimeout), Progress: prog,
		Result: src.Result, Title: src.Title, CreatedAt: now, UpdatedAt: now, metaLoaded: true, meta: meta}
	if s.account != nil {
		r.Account = s.account(targetAgent)
	}
	notice := continueNotice(h, turns, evs)
	if h.Handoff != nil {
		notice = FormatHandoffPrompt(src.Title, src.Agent, targetAgent, h.Handoff) + "\n\n"
	}
	l := &live{id: id, row: r, seq: lastSeq, persistedSeq: lastSeq, turn: turns, subs: map[chan *sessionv1.SessionEvent]bool{}, tools: map[string]string{},
		idleSince: now, lastUserAt: now, rollbackNotice: notice, repo: proj.Path}
	l.mu.Lock()
	s.saveStartNotes(l)
	l.mu.Unlock()
	s.saveSessionMeta(id, meta)
	s.count(r.Status, 1)
	s.mu.Lock()
	s.live[id] = l
	s.mu.Unlock()
	s.emit(l, &sessionv1.SessionEvent{Kind: &sessionv1.SessionEvent_Status{Status: &sessionv1.StatusChanged{
		Status: sessionv1.SessionStatus_SESSION_STATUS_IDLE, Reason: fmt.Sprintf("continued from %s on %s", src.SessionId, cmp.Or(h.FromMachineName, h.FromMachineId))}}})
	if err := s.w.sync(writeOp{}); err != nil {
		s.mu.Lock()
		delete(s.live, id)
		s.mu.Unlock()
		s.count(r.Status, -1)
		return nil, err
	}
	made = true
	rec.Made = true
	s.contPut(cid, rec)
	git(ctx, proj.Path, "update-ref", "-d", continueRefPrefix+cid)
	os.Remove(file)
	s.audit.Log(AuditRecord{Kind: "session.continue", Subject: p.ID(), Session: id, Action: src.Agent + " " + proj.ID, Decision: "allow",
		Detail: fmt.Sprintf("continue=%s from=%s machine=%s", cid, src.SessionId, h.FromMachineId)})
	l.mu.Lock()
	defer l.mu.Unlock()
	return s.toProto(l.row), nil
}

func sumIs(h hash.Hash, want string) bool {
	return hex.EncodeToString(h.Sum(nil)) == strings.ToLower(want)
}

// undoReceive removes what a move here cut short left: the session's
// events, worktree, branch, the snapshot's ref and bundle.
func (s *Sessions) undoReceive(ctx context.Context, cid string, rec *continueRec) {
	if rec.Session != "" {
		if err := s.st.DropEvents(rec.Session); err != nil {
			s.log.Warn("dropping a half-moved session's events", "session", rec.Session, "err", err)
		}
		s.st.db.Exec(`DELETE FROM turns WHERE session_id=?`, rec.Session)
		s.st.db.Exec(`DELETE FROM kv WHERE key IN (?,?)`, sessionMetaKey(rec.Session), startNotesKey(rec.Session))
		if rec.Repo != "" {
			if s.ws.Exists(rec.Session) {
				if err := s.ws.Remove(ctx, rec.Repo, rec.Session); err != nil {
					s.log.Warn("removing a half-moved session's worktree", "session", rec.Session, "err", err)
				}
			}
			git(ctx, rec.Repo, "branch", "-q", "-D", sessionBranchPrefix+rec.Session)
			if refs, err := git(ctx, rec.Repo, "for-each-ref", "--format=%(refname)", checkpointSessionPrefix(rec.Session)); err == nil {
				for _, ref := range strings.Fields(refs) {
					git(ctx, rec.Repo, "update-ref", "-d", ref)
				}
			}
		}
	}
	s.log.Info("move from another machine undone", "continue", cid, "session", rec.Session)
	s.dropContinue(ctx, cid)
}

// continueNotice tells the agent of a session moved here, in its first turn
// here, what the session did on the other machine, and what changed.
func continueNotice(h *machinev1.ContinueHeader, turns uint32, evs []*sessionv1.SessionEvent) string {
	from := cmp.Or(h.FromMachineName, h.FromMachineId)
	var b strings.Builder
	fmt.Fprintf(&b, "[Aide] This session moved here from machine %q (Continue On): it goes on from session %s there, after its turn %d. "+
		"Its conversation does not come along; a summary of it (structured turn summary):\n", from, h.Session.GetSessionId(), turns)
	b.WriteString(turnSummaryLines(turns, evs))
	body := b.String()
	if len(body) > maxForkHistoryBytes-4 {
		body = truncateLinesUTF8(body, maxForkHistoryBytes-4) + "\n"
	}
	to := "another machine"
	if h.ToMachineName != "" {
		to = fmt.Sprintf("machine %q", h.ToMachineName)
	}
	where := ""
	if h.FromWorktree != "" {
		where = " (such as " + h.FromWorktree + ")"
	}
	return body + fmt.Sprintf("The environment changed: you now run on %s, in a new worktree holding the same files "+
		"(its commits, staged and unstaged changes and untracked files; ignored files did not move). "+
		"Paths on %q%s do not exist here, and processes, servers and ports started there did not come along. "+
		"Go on with the request below.\n\n", to, from, where)
}

// ---------------------------------------------------------------------------
// The machine's side of the RPCs.

func (n *Machine) PrepareContinue(ctx context.Context, p *Principal, req *machinev1.PrepareContinueRequest) (*machinev1.PrepareContinueResponse, error) {
	return n.sessions.PrepareContinue(ctx, p, req)
}

func (n *Machine) CheckContinue(ctx context.Context, req *machinev1.CheckContinueRequest) (*machinev1.CheckContinueResponse, error) {
	return n.sessions.CheckContinue(ctx, req)
}

func (n *Machine) ReadContinue(ctx context.Context, req *machinev1.ReadContinueBundleRequest, send func(*machinev1.ContinueChunk) error) error {
	return n.sessions.ReadContinue(ctx, req, send)
}

func (n *Machine) ReceiveContinue(ctx context.Context, p *Principal, next func() (*machinev1.ContinueChunk, error)) (*machinev1.ReceiveContinueResponse, error) {
	sess, err := n.sessions.ReceiveContinue(ctx, p, next)
	if err != nil {
		return nil, err
	}
	return &machinev1.ReceiveContinueResponse{Session: sess}, nil
}

func (n *Machine) FinishContinue(ctx context.Context, p *Principal, req *machinev1.FinishContinueRequest) (*machinev1.FinishContinueResponse, error) {
	sess, err := n.sessions.FinishContinue(ctx, p, req)
	if err != nil {
		return nil, err
	}
	return &machinev1.FinishContinueResponse{Session: sess}, nil
}

func (n *Machine) AbortContinue(ctx context.Context, cid string) (*machinev1.AbortContinueResponse, error) {
	id, err := n.sessions.AbortContinue(ctx, cid)
	if err != nil {
		return nil, err
	}
	return &machinev1.AbortContinueResponse{SessionId: id}, nil
}
