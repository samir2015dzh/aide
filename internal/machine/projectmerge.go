package machine

import (
	"cmp"
	"fmt"
	"maps"
	"slices"
	"strings"

	"connectrpc.com/connect"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	"github.com/samir2015dzh/aide/internal/paths"
)

// One folder is one project (工单 #297): the coding agents that may work in
// it are the project's. Two projects that are one folder (paths.FolderKey)
// are duplicates, made before AddProject merged them; the oldest is kept,
// and MergeProjects folds the others into it.

// folderKeeps maps each project that is a duplicate to the one kept of its
// folder: the oldest, by id when added together. Aide's own DSH plugin
// project is no one's.
func folderKeeps(projects []Project) map[string]string {
	byFolder := map[string][]Project{}
	for _, p := range projects {
		if p.ID != aideBridgeProject {
			k := paths.FolderKey(p.Path)
			byFolder[k] = append(byFolder[k], p)
		}
	}
	out := map[string]string{}
	for _, g := range byFolder {
		keep := slices.MinFunc(g, func(a, b Project) int { return cmp.Or(cmp.Compare(a.Created, b.Created), cmp.Compare(a.ID, b.ID)) })
		for _, p := range g {
			if p.ID != keep.ID {
				out[p.ID] = keep.ID
			}
		}
	}
	return out
}

// folderIsProject opens what adding a folder that is a project already
// says; the owner reads the project from it (FolderIsProject), since the
// folder as the machine resolved it (symlinks, Windows short names) need
// not read as the path asked.
const folderIsProject = "the folder is project "

// FolderIsProject is the project an AddProject's result says the folder is
// already, if it says so.
func FolderIsProject(result string) (string, bool) {
	rest, ok := strings.CutPrefix(result, folderIsProject)
	if !ok {
		return "", false
	}
	id, _, ok := strings.Cut(rest, " ")
	return id, ok && id != ""
}

// folderProject is the project kept of path's folder, if there is one.
func folderProject(projects []Project, path string) *Project {
	keeps := folderKeeps(projects)
	for i, p := range projects {
		if p.ID != aideBridgeProject && keeps[p.ID] == "" && paths.SameFolder(p.Path, path) {
			return &projects[i]
		}
	}
	return nil
}

// unionAgents is the agents that may work in either of two projects (none:
// all, in either).
func unionAgents(a, b []string) []string {
	if len(a) == 0 || len(b) == 0 {
		return nil
	}
	out := slices.Clone(a)
	for _, x := range b {
		if !slices.Contains(out, x) {
			out = append(out, x)
		}
	}
	return out
}

// mergeProjects folds the projects c drops into the one it keeps: the kept
// one takes their agents, their sessions (and those deleted), the
// automations and agent defaults that name them; then they are removed.
// Their own settings (name, permission preset, auto-allow) go with them.
func (n *Machine) mergeProjects(c *identityv1.MergeProjects) (string, error) {
	projects, err := n.st.Projects()
	if err != nil {
		return "", err
	}
	find := func(id string) *Project {
		if i := slices.IndexFunc(projects, func(p Project) bool { return p.ID == id }); i >= 0 {
			return &projects[i]
		}
		return nil
	}
	keep := find(c.KeepProjectId)
	if keep == nil {
		return "", connect.NewError(connect.CodeNotFound, fmt.Errorf("no project %q here", c.KeepProjectId))
	}
	if len(c.DropProjectIds) == 0 {
		return "", connect.NewError(connect.CodeInvalidArgument, fmt.Errorf("which projects to merge into %q?", keep.ID))
	}
	var drop []string
	agents := keep.Agents
	for _, id := range c.DropProjectIds {
		d := find(id)
		switch {
		case d == nil:
			return "", connect.NewError(connect.CodeNotFound, fmt.Errorf("no project %q here", id))
		case id == keep.ID || id == aideBridgeProject || keep.ID == aideBridgeProject || !paths.SameFolder(d.Path, keep.Path):
			return "", connect.NewError(connect.CodeInvalidArgument, fmt.Errorf("project %q is not the folder of project %q (%s)", id, keep.ID, keep.Path))
		}
		if !slices.Contains(drop, id) {
			drop = append(drop, id)
			agents = unionAgents(agents, d.Agents)
		}
	}
	keep.Agents = agents
	if err := n.st.PutProject(*keep); err != nil {
		return "", err
	}
	defer n.sessions.changes().project(keep.ID)
	if err := n.sessions.moveProject(drop, keep.ID); err != nil {
		return "", err
	}
	if err := n.moveAutomations(drop, keep.ID); err != nil {
		return "", err
	}
	for _, id := range drop {
		n.moveDefaultProject(id, keep.ID)
		if err := n.st.DeleteProject(id); err != nil {
			return "", err
		}
		n.sessions.changes().project(id)
	}
	return "projects " + strings.Join(drop, ", ") + " merged into " + keep.ID, nil
}

// moveProject has the sessions of projects from (stored, live and deleted)
// be of project to.
func (s *Sessions) moveProject(from []string, to string) error {
	if err := s.st.MoveProjectSessions(from, to); err != nil {
		return err
	}
	s.mu.Lock()
	ls := slices.Collect(maps.Values(s.live))
	s.mu.Unlock()
	for _, l := range ls {
		l.mu.Lock()
		moved := slices.Contains(from, l.row.ProjectID)
		if moved {
			l.row.ProjectID = to
		}
		l.mu.Unlock()
		if moved {
			s.changed(l.id)
		}
	}
	return nil
}

// MoveProjectSessions has the stored and deleted sessions of projects from
// be of project to. (A session's row, stored again, keeps the project it
// has stored: putSession never changes it.)
func (s *Store) MoveProjectSessions(from []string, to string) error {
	tx, err := s.db.Begin()
	if err != nil {
		return err
	}
	defer tx.Rollback()
	for _, id := range from {
		for _, t := range []string{"sessions", "deleted_sessions"} {
			if _, err := tx.Exec(`UPDATE `+t+` SET project_id=? WHERE project_id=?`, to, id); err != nil {
				return err
			}
		}
	}
	return tx.Commit()
}

// moveAutomations has the automations of projects from start their
// sessions in project to.
func (n *Machine) moveAutomations(from []string, to string) error {
	n.autos.mu.Lock()
	defer n.autos.mu.Unlock()
	list, err := n.loadAutomations()
	if err != nil {
		return err
	}
	moved := false
	for _, a := range list {
		if slices.Contains(from, a.ProjectId) {
			a.ProjectId, moved = to, true
		}
	}
	if !moved {
		return nil
	}
	return n.keepAutomations(list)
}
