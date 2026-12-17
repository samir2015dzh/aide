package machine

import (
	"context"
	"encoding/json"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"

	"connectrpc.com/connect"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/provider"
)

func listedProjects(t *testing.T, n *Machine) map[string]*machinev1.Project {
	t.Helper()
	res, err := (&machineService{n: n}).projects(context.Background(), &Principal{Kind: PrincipalOwner}, false)
	if err != nil {
		t.Fatal(err)
	}
	out := map[string]*machinev1.Project{}
	for _, p := range res.Projects {
		out[p.ProjectId] = p
	}
	return out
}

// TestAddProjectSameFolder (工单 #297): a folder that is a project already,
// added again under another id and written another way, is not a second
// project: the one it is takes the new agent, and one open to all agents
// makes it so.
func TestAddProjectSameFolder(t *testing.T) {
	h := newHarness(t, DefaultLimits())
	ctx := context.Background()
	dir := t.TempDir()
	add := func(id, path string, agents ...string) string {
		t.Helper()
		msg, err := h.n.execAdmin(ctx, &identityv1.AdminCommand{Command: &identityv1.AdminCommand_AddProject{AddProject: &identityv1.AddProject{
			ProjectId: id, Path: path, Workspace: identityv1.Workspace_WORKSPACE_IN_PLACE, Agents: agents}}})
		if err != nil {
			t.Fatal(err)
		}
		return msg
	}
	add("work", dir, "claude")
	if msg := add("work-2", dir+"/", "codex"); !strings.Contains(msg, "project work") {
		t.Fatalf("added again: %q", msg)
	}
	ps := listedProjects(t, h.n)
	if ps["work-2"] != nil || !slices.Equal(ps["work"].Agents, []string{"claude", "codex"}) || ps["work"].DuplicateOf != "" {
		t.Fatalf("projects: %v", ps)
	}
	add("work-3", dir)
	if ps := listedProjects(t, h.n); ps["work-3"] != nil || len(ps["work"].Agents) != 0 {
		t.Fatalf("open to all: %v", ps)
	}
	// Its own id again: as before, its settings as given.
	add("work", dir, "claude")
	if ps := listedProjects(t, h.n); !slices.Equal(ps["work"].Agents, []string{"claude"}) {
		t.Fatalf("its own id: %v", ps["work"])
	}
}

// TestMergeProjects (工单 #297): two projects of one folder, from before
// AddProject merged them, are listed as duplicates of the older; merged,
// one is left with the agents of both, and the sessions, automations and
// agent defaults of the other are its.
func TestMergeProjects(t *testing.T) {
	codex := &recorder{}
	h := newHarnessWith(t, DefaultLimits(), map[string]provider.Provider{"codex": codex})
	ctx := context.Background()
	dir := testRepo(t)
	for _, p := range []Project{
		{ID: "acme", Path: dir + "/", DefaultBaseRef: "HEAD", Agents: []string{"codex"}},
		{ID: "acme-2", Path: dir, DefaultBaseRef: "HEAD", Agents: []string{"codex", "claude"}},
		{ID: "other", Path: testRepo(t), DefaultBaseRef: "HEAD"},
	} {
		if err := h.n.st.PutProject(p); err != nil {
			t.Fatal(err)
		}
	}
	// acme-2 is the older.
	if _, err := h.n.st.db.Exec(`UPDATE projects SET created_at=created_at+10 WHERE project_id='acme'`); err != nil {
		t.Fatal(err)
	}
	ps := listedProjects(t, h.n)
	if ps["acme"].DuplicateOf != "acme-2" || ps["acme-2"].DuplicateOf != "" || ps["other"].DuplicateOf != "" || ps["demo"].DuplicateOf != "" {
		t.Fatalf("duplicates: %v", ps)
	}

	start := func(project string) string {
		t.Helper()
		s, err := h.s.Start(ctx, h.p, &sessionv1.StartSessionRequest{ProjectId: project, Agent: "codex", Prompt: "say one"})
		if err != nil {
			t.Fatal(err)
		}
		h.wait(s.SessionId, idle)
		return s.SessionId
	}
	a, b := start("acme"), start("acme-2")
	admin := func(c *identityv1.AdminCommand) (string, error) { return h.n.execAdmin(ctx, c) }
	if _, err := admin(&identityv1.AdminCommand{Command: &identityv1.AdminCommand_SetAgentDefaults{SetAgentDefaults: &identityv1.AgentDefaults{Agent: "codex", Project: "acme"}}}); err != nil {
		t.Fatal(err)
	}
	au, err := h.n.SaveAutomation(&machinev1.Automation{Name: "早报", ProjectId: "acme", Agent: "codex", Prompt: "say morning",
		Schedule: &machinev1.AutomationSchedule{Kind: machinev1.AutomationSchedule_KIND_DAILY, Hour: 9}})
	if err != nil {
		t.Fatal(err)
	}

	merge := func(keep string, drop ...string) (string, error) {
		return admin(&identityv1.AdminCommand{Command: &identityv1.AdminCommand_MergeProjects{MergeProjects: &identityv1.MergeProjects{KeepProjectId: keep, DropProjectIds: drop}}})
	}
	for _, bad := range [][]string{{"acme-2", "other"}, {"acme-2", "acme-2"}, {"acme-2"}, {"nosuch", "acme"}} {
		if _, err := merge(bad[0], bad[1:]...); err == nil {
			t.Fatalf("merged %v", bad)
		}
	}
	if _, err := merge("acme-2", "nosuch"); connect.CodeOf(err) != connect.CodeNotFound {
		t.Fatalf("no such project: %v", err)
	}
	if msg, err := merge("acme-2", "acme"); err != nil || !strings.Contains(msg, "merged into acme-2") {
		t.Fatalf("merge: %q %v", msg, err)
	}

	ps = listedProjects(t, h.n)
	if ps["acme"] != nil || !slices.Equal(ps["acme-2"].Agents, []string{"codex", "claude"}) || ps["acme-2"].DuplicateOf != "" {
		t.Fatalf("after: %v", ps)
	}
	for _, id := range []string{a, b} {
		s, err := h.s.Get(h.p, id)
		if err != nil || s.ProjectId != "acme-2" {
			t.Fatalf("session %s: %v %v", id, s, err)
		}
		r, err := h.n.st.Session(id)
		if err != nil || r.ProjectID != "acme-2" {
			t.Fatalf("stored %s: %v %v", id, r, err)
		}
	}
	if p := h.n.defaultProject("codex"); p != "acme-2" {
		t.Fatalf("codex's default: %q", p)
	}
	if got := h.automation(au.AutomationId); got.ProjectId != "acme-2" {
		t.Fatalf("automation: %v", got)
	}
	// A session of the merged-away project goes on, in the one kept.
	h.send(a, "say two")
	h.wait(a, idle)
	if r, err := h.n.st.Session(a); err != nil || r.ProjectID != "acme-2" {
		t.Fatalf("stored again: %v %v", r, err)
	}
}

// TestCLIImportSameFolder (工单 #297): a CLI session in a folder that is a
// project, written another way (D:\Acme as d:/acme/), is that
// project's; one in a folder that is none makes a project with an id and a
// name as the apps make them.
func TestCLIImportSameFolder(t *testing.T) {
	h := newHarness(t, DefaultLimits())
	ctx := context.Background()
	if err := h.n.st.PutProject(Project{ID: "acme", Path: `D:\Acme`, Workspace: identityv1.Workspace_WORKSPACE_IN_PLACE, Name: "Acme"}); err != nil {
		t.Fatal(err)
	}
	dir := t.TempDir()
	sub := filepath.Join(dir, "projects", "x")
	if err := os.MkdirAll(sub, 0o755); err != nil {
		t.Fatal(err)
	}
	for sid, cwd := range map[string]string{"cli-a": `d:/acme/`, "cli-b": `E:\New Work`} {
		line, _ := json.Marshal(map[string]any{"type": "user", "cwd": cwd, "message": map[string]any{"role": "user", "content": "hi"}})
		if err := os.WriteFile(filepath.Join(sub, sid+".jsonl"), append(line, '\n'), 0o600); err != nil {
			t.Fatal(err)
		}
	}
	t.Setenv("CLAUDE_CONFIG_DIR", dir)
	t.Setenv("CODEX_HOME", t.TempDir())
	imp := func(sid string) string {
		t.Helper()
		res, err := h.n.ImportCLISession(ctx, h.p, &machinev1.ImportCLISessionRequest{Agent: "claude", SessionId: sid})
		if err != nil {
			t.Fatal(err)
		}
		return res.Session.ProjectId
	}
	if p := imp("cli-a"); p != "acme" {
		t.Fatalf("cli-a in %q", p)
	}
	if p := imp("cli-b"); p != "new-work" {
		t.Fatalf("cli-b in %q", p)
	}
	ps, err := h.n.st.Projects()
	if err != nil {
		t.Fatal(err)
	}
	var names []string
	for _, p := range ps {
		names = append(names, p.ID+"="+p.Name)
	}
	if !slices.Equal(names, []string{"acme=Acme", "demo=", "new-work=New Work"}) {
		t.Fatalf("projects: %v", names)
	}
}
