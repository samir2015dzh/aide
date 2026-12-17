package e2e

import (
	"context"
	"encoding/json"
	"path/filepath"
	"slices"
	"strings"
	"testing"
	"time"

	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
)

// TestProjectAgents: the owner sets a project up for some coding agents.
// The agent CLI lists only those for it, and the machine refuses a session
// of any other there; a project set up for none takes all.
func TestProjectAgents(t *testing.T) {
	if testing.Short() {
		t.Skip("e2e")
	}
	fake := filepath.Join(binaries(t), "fakeacp")
	w := newOwnerMac(t, []string{"AIDE_GEMINI_BIN=" + fake, "AIDE_CURSOR_BIN=" + fake, "FAKE_ACP_STATE=" + filepath.Join(t.TempDir(), "fakeacp")},
		&localv1.GrantSpec{Agents: []string{"gemini", "cursor"}})
	ctx := context.Background()
	ms, err := w.app.client.ListMachines(ctx, &localv1.ListMachinesRequest{})
	if err != nil {
		t.Fatal(err)
	}
	repo := gitRepo(t, map[string]string{"README.md": "# site\n"})
	if _, err := w.app.client.AddProject(ctx, &localv1.AddProjectRequest{MachineId: ms.Machines[0].MachineId, ProjectId: "site", Path: repo, Agents: []string{"gemini"}}); err != nil {
		t.Fatal(err)
	}
	if _, err := w.app.client.AddProject(ctx, &localv1.AddProjectRequest{MachineId: ms.Machines[0].MachineId, ProjectId: "bad", Path: repo, Agents: []string{"vim"}}); err == nil {
		t.Fatal("a project for an unknown agent was added")
	}

	// The owner sees what each project is for, and where it is.
	ps, err := w.app.client.ListProjects(ctx, &localv1.ListProjectsRequest{})
	if err != nil {
		t.Fatal(err)
	}
	for _, p := range ps.Projects {
		if p.ProjectId == "site" && (!slices.Equal(p.Agents, []string{"gemini"}) || p.Path == "") {
			t.Fatalf("owner's view of site: %+v", p)
		}
	}

	// The agent CLI: demo is for all (gemini and cursor here), site for gemini.
	r := w.cli(30*time.Second, "project", "list", "-o", "json")
	var doc struct {
		Projects []struct {
			Project string
			Agents  []struct{ Name string }
		}
	}
	if err := json.Unmarshal([]byte(r.stdout), &doc); err != nil {
		t.Fatalf("project list: %v\n%+v", err, r)
	}
	agents := map[string][]string{}
	for _, p := range doc.Projects {
		for _, a := range p.Agents {
			agents[p.Project] = append(agents[p.Project], a.Name)
		}
	}
	slices.Sort(agents["owner-mac/demo"])
	if !slices.Equal(agents["owner-mac/demo"], []string{"cursor", "gemini"}) || !slices.Equal(agents["owner-mac/site"], []string{"gemini"}) {
		t.Fatalf("agents by project: %v", agents)
	}

	// Cursor is refused in site, and takes demo; Gemini takes site.
	if r := w.cli(time.Minute, "session", "start", "--project", "site", "--agent", "cursor", "--prompt", "say x"); r.code == 0 || !strings.Contains(r.stderr+r.stdout, "not set up for agent") {
		t.Fatalf("cursor in site: %+v", r)
	}
	if s, r := w.startSession(time.Minute, "--agent", "cursor", "--wait", "--prompt", "say from cursor"); r.code != 0 || s.Status != "idle" {
		t.Fatalf("cursor in demo: %+v", r)
	}
	if r := w.cli(time.Minute, "session", "start", "--project", "site", "--agent", "gemini", "--wait", "--prompt", "say from gemini"); r.code != 0 {
		t.Fatalf("gemini in site: %+v", r)
	}
}

// TestOneFolderOneProject (工单 #297): the owner adds one folder for Gemini,
// then for Cursor, as the desktop's two entries do, each under the id it
// makes of the folder and written its own way. It is one project, which
// AddProject names both times; the agent CLI lists it for both agents, and
// each starts its session there.
func TestOneFolderOneProject(t *testing.T) {
	if testing.Short() {
		t.Skip("e2e")
	}
	fake := filepath.Join(binaries(t), "fakeacp")
	w := newOwnerMac(t, []string{"AIDE_GEMINI_BIN=" + fake, "AIDE_CURSOR_BIN=" + fake, "FAKE_ACP_STATE=" + filepath.Join(t.TempDir(), "fakeacp")},
		&localv1.GrantSpec{Agents: []string{"gemini", "cursor"}})
	ctx := context.Background()
	ms, err := w.app.client.ListMachines(ctx, &localv1.ListMachinesRequest{})
	if err != nil {
		t.Fatal(err)
	}
	m := ms.Machines[0].MachineId
	repo := gitRepo(t, map[string]string{"README.md": "# site\n"})
	for _, c := range []struct{ id, path, agent string }{{"site", repo, "gemini"}, {"site-2", repo + "/", "cursor"}} {
		res, err := w.app.client.AddProject(ctx, &localv1.AddProjectRequest{MachineId: m, ProjectId: c.id, Path: c.path, Agents: []string{c.agent}})
		if err != nil || res.ProjectId != "site" {
			t.Fatalf("adding %s for %s: %v %v", c.path, c.agent, res, err)
		}
	}
	ps, err := w.app.client.ListProjects(ctx, &localv1.ListProjectsRequest{})
	if err != nil {
		t.Fatal(err)
	}
	var site []*localv1.Project
	for _, p := range ps.Projects {
		if p.Path != "" && filepath.Clean(p.Path) == filepath.Clean(repo) {
			site = append(site, p)
		}
	}
	if len(site) != 1 || site[0].ProjectId != "site" || !slices.Equal(site[0].Agents, []string{"gemini", "cursor"}) || site[0].DuplicateOf != "" {
		t.Fatalf("the folder's projects: %v", site)
	}

	r := w.cli(30*time.Second, "project", "list", "-o", "json")
	var doc struct {
		Projects []struct {
			Project string
			Agents  []struct{ Name string }
		}
	}
	if err := json.Unmarshal([]byte(r.stdout), &doc); err != nil {
		t.Fatalf("project list: %v\n%+v", err, r)
	}
	var agents []string
	for _, p := range doc.Projects {
		if strings.HasPrefix(p.Project, "owner-mac/site") {
			if p.Project != "owner-mac/site" {
				t.Fatalf("listed: %+v", doc.Projects)
			}
			for _, a := range p.Agents {
				agents = append(agents, a.Name)
			}
		}
	}
	slices.Sort(agents)
	if !slices.Equal(agents, []string{"cursor", "gemini"}) {
		t.Fatalf("agents in site: %v", agents)
	}
	for _, a := range []string{"gemini", "cursor"} {
		if r := w.cli(time.Minute, "session", "start", "--project", "site", "--agent", a, "--wait", "--prompt", "say from "+a); r.code != 0 {
			t.Fatalf("%s in site: %+v", a, r)
		}
	}
}
