package machine

import (
	"context"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"unicode/utf8"

	"connectrpc.com/connect"

	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	"github.com/samir2015dzh/aide/internal/agyignore"
)

func (s *adminService) GetProjectIgnore(ctx context.Context, req *machinev1.GetProjectIgnoreRequest) (*machinev1.GetProjectIgnoreResponse, error) {
	if principalFrom(ctx).Kind != PrincipalOwner {
		return nil, connect.NewError(connect.CodePermissionDenied, errors.New("owner only"))
	}
	return s.n.GetProjectIgnore(req.GetProjectId())
}

func (s *adminService) SetProjectIgnore(ctx context.Context, req *machinev1.SetProjectIgnoreRequest) (*machinev1.SetProjectIgnoreResponse, error) {
	if principalFrom(ctx).Kind != PrincipalOwner {
		return nil, connect.NewError(connect.CodePermissionDenied, errors.New("owner only"))
	}
	return s.n.SetProjectIgnore(req.GetProjectId(), req.GetContent())
}

// GetProjectIgnore reads <proj.Path>/.antigravityignore (工单 #216).
func (n *Machine) GetProjectIgnore(projectID string) (*machinev1.GetProjectIgnoreResponse, error) {
	if strings.TrimSpace(projectID) == "" {
		return nil, cerr(connect.CodeInvalidArgument, "which project?")
	}
	proj, err := n.st.Project(projectID)
	if err != nil {
		return nil, err
	}
	if proj == nil {
		return nil, cerr(connect.CodeNotFound, "no project %q here", projectID)
	}
	ignorePath := filepath.Join(proj.Path, agyignore.FileName)
	lst, err := os.Lstat(ignorePath)
	if os.IsNotExist(err) {
		return &machinev1.GetProjectIgnoreResponse{
			ProjectId: proj.ID,
			Path:      ignorePath,
			Exists:    false,
		}, nil
	}
	if err != nil {
		return nil, err
	}
	if lst.Mode()&os.ModeSymlink != 0 || !lst.Mode().IsRegular() {
		return nil, cerr(connect.CodeFailedPrecondition, "%s is not a regular file", agyignore.FileName)
	}
	if lst.Size() > agyignore.MaxBytes {
		return nil, cerr(connect.CodeInvalidArgument, "%s exceeds %d bytes", agyignore.FileName, agyignore.MaxBytes)
	}
	raw, err := os.ReadFile(ignorePath)
	if err != nil {
		return nil, err
	}
	return &machinev1.GetProjectIgnoreResponse{
		ProjectId: proj.ID,
		Path:      ignorePath,
		Exists:    true,
		Content:   string(raw),
	}, nil
}

// SetProjectIgnore writes or removes <proj.Path>/.antigravityignore (工单 #216).
func (n *Machine) SetProjectIgnore(projectID, content string) (*machinev1.SetProjectIgnoreResponse, error) {
	if strings.TrimSpace(projectID) == "" {
		return nil, cerr(connect.CodeInvalidArgument, "which project?")
	}
	if !utf8.ValidString(content) {
		return nil, cerr(connect.CodeInvalidArgument, "%s must be valid UTF-8", agyignore.FileName)
	}
	if len(content) > agyignore.MaxBytes {
		return nil, cerr(connect.CodeInvalidArgument, "%s exceeds %d bytes", agyignore.FileName, agyignore.MaxBytes)
	}
	proj, err := n.st.Project(projectID)
	if err != nil {
		return nil, err
	}
	if proj == nil {
		return nil, cerr(connect.CodeNotFound, "no project %q here", projectID)
	}
	ignorePath := filepath.Join(proj.Path, agyignore.FileName)
	if lst, err := os.Lstat(ignorePath); err == nil {
		if lst.Mode()&os.ModeSymlink != 0 || lst.IsDir() {
			return nil, cerr(connect.CodeFailedPrecondition, "%s is not a regular file", agyignore.FileName)
		}
	}
	if strings.TrimSpace(content) == "" {
		if err := os.Remove(ignorePath); err != nil && !os.IsNotExist(err) {
			return nil, err
		}
		n.sessions.changes().project(proj.ID)
		n.audit.Log(AuditRecord{Kind: "project.ignore", Subject: "owner", Action: proj.ID, Decision: "allow", Detail: "removed"})
		return &machinev1.SetProjectIgnoreResponse{Path: ignorePath, Exists: false}, nil
	}
	if err := os.WriteFile(ignorePath, []byte(content), 0o644); err != nil {
		return nil, err
	}
	n.sessions.changes().project(proj.ID)
	n.audit.Log(AuditRecord{Kind: "project.ignore", Subject: "owner", Action: proj.ID, Decision: "allow", Detail: fmt.Sprintf("bytes=%d", len(content))})
	return &machinev1.SetProjectIgnoreResponse{Path: ignorePath, Exists: true}, nil
}

// CopyAntigravityIgnore copies an untracked <repo>/.antigravityignore into a
// session's git worktree and registers .antigravityignore in git's info/exclude
// so it never pollutes `git status` or gets committed by Snapshot (工单 #216).
func (w *Workspace) CopyAntigravityIgnore(ctx context.Context, repo, sessionID string) error {
	if w.none {
		return nil
	}
	src := filepath.Join(repo, agyignore.FileName)
	lst, err := os.Lstat(src)
	if os.IsNotExist(err) {
		return nil
	}
	if err != nil {
		return err
	}
	if lst.Mode()&os.ModeSymlink != 0 || !lst.Mode().IsRegular() || lst.Size() > agyignore.MaxBytes {
		return nil
	}
	wt := w.Path(sessionID)
	// If .antigravityignore is already tracked by git in the worktree commit,
	// leave the tracked file untouched so git status stays clean.
	if _, err := git(ctx, wt, "ls-files", "--error-unmatch", "--", agyignore.FileName); err == nil {
		return nil
	}
	data, err := os.ReadFile(src)
	if err != nil {
		return err
	}
	dst := filepath.Join(wt, agyignore.FileName)
	if dlst, err := os.Lstat(dst); err == nil && (dlst.Mode()&os.ModeSymlink != 0 || dlst.IsDir()) {
		return nil
	}
	// Ensure .antigravityignore is excluded in both git's effective info/exclude
	// (common dir for linked worktrees) and <worktree-gitdir>/info/exclude.
	var excludePaths []string
	if gp, err := git(ctx, wt, "rev-parse", "--git-path", "info/exclude"); err == nil {
		p := strings.TrimSpace(gp)
		if p != "" {
			if !filepath.IsAbs(p) {
				p = filepath.Join(wt, filepath.FromSlash(p))
			}
			excludePaths = append(excludePaths, filepath.Clean(p))
		}
	}
	if gd, err := git(ctx, wt, "rev-parse", "--git-dir"); err == nil {
		d := strings.TrimSpace(gd)
		if d != "" {
			if !filepath.IsAbs(d) {
				d = filepath.Join(wt, filepath.FromSlash(d))
			}
			p := filepath.Clean(filepath.Join(d, "info", "exclude"))
			if !slices.Contains(excludePaths, p) {
				excludePaths = append(excludePaths, p)
			}
		}
	}
	unlock := w.lock(repo)
	for _, exPath := range excludePaths {
		_ = ensureGitExcludeEntry(exPath, agyignore.FileName)
	}
	unlock()
	return os.WriteFile(dst, data, 0o644)
}

func ensureGitExcludeEntry(excludePath, entry string) error {
	if err := os.MkdirAll(filepath.Dir(excludePath), 0o755); err != nil {
		return err
	}
	existing, _ := os.ReadFile(excludePath)
	for _, line := range strings.Split(string(existing), "\n") {
		trimmed := strings.TrimSpace(line)
		if trimmed == entry || trimmed == "/"+entry {
			return nil
		}
	}
	var b strings.Builder
	b.Write(existing)
	if len(existing) > 0 && existing[len(existing)-1] != '\n' {
		b.WriteByte('\n')
	}
	b.WriteString(entry)
	b.WriteByte('\n')
	return os.WriteFile(excludePath, []byte(b.String()), 0o644)
}
