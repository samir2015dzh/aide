package e2e

import (
	"context"
	"slices"
	"testing"
	"time"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

// TestMergeRepointsGrantsAndContacts (工单 #298): two projects that are one
// folder are merged; the agent that may use only the merged one may then use
// the kept one, a contact that talked in the merged one goes on in the same
// session, now in the kept project, and a session asked for by the old id
// starts in the kept project.
func TestMergeRepointsGrantsAndContacts(t *testing.T) {
	if testing.Short() {
		t.Skip("e2e")
	}
	w := newOwnerMac(t, []string{"AIDE_FAKE_PROVIDERS=1"}, &localv1.GrantSpec{})
	ctx := context.Background()
	app := w.app.client
	home, err := app.GetStatus(ctx, &localv1.GetStatusRequest{})
	if err != nil {
		t.Fatal(err)
	}
	m := home.LocalMachineId

	// A second project made the same folder, the way a machine before #297 could.
	if _, err := app.AddProject(ctx, &localv1.AddProjectRequest{MachineId: m, ProjectId: "demo-copy", Path: t.TempDir(), Agents: []string{"claude"}}); err != nil {
		t.Fatal(err)
	}
	if _, err := app.AddProject(ctx, &localv1.AddProjectRequest{MachineId: m, ProjectId: "demo-copy", Path: w.repo, Agents: []string{"claude"}}); err != nil {
		t.Fatal(err)
	}
	eventually(t, 30*time.Second, "the copy listed as a duplicate", func() bool {
		res, err := app.ListProjects(ctx, &localv1.ListProjectsRequest{MachineId: m})
		return err == nil && slices.ContainsFunc(res.Projects, func(p *localv1.Project) bool { return p.ProjectId == "demo-copy" && p.DuplicateOf == "demo" })
	})

	// The agent may use only the copy, and a contact talks in it.
	clients, err := app.ListClients(ctx, &localv1.ListClientsRequest{})
	if err != nil || len(clients.Clients) != 1 {
		t.Fatalf("clients: %v %v", clients, err)
	}
	bot := clients.Clients[0]
	if _, err := app.UpdateClient(ctx, &localv1.UpdateClientRequest{GrantId: bot.GrantId, Spec: &localv1.GrantSpec{Label: "bot", ProjectIds: []string{"demo-copy", "notes"}}}); err != nil {
		t.Fatal(err)
	}
	saved, err := app.SavePersona(ctx, &localv1.SavePersonaRequest{Persona: &identityv1.Persona{Name: "Helper", MachineId: m, ProjectId: "demo-copy", Agent: "claude"}})
	if err != nil {
		t.Fatal(err)
	}
	first, err := app.TalkToPersona(ctx, &localv1.TalkToPersonaRequest{PersonaId: saved.Persona.PersonaId, Text: "hello"})
	if err != nil || !first.Started || first.Session.ProjectId != "demo-copy" {
		t.Fatalf("first: %v %v", first, err)
	}
	idleSession(t, app, first.Session.SessionId)

	if _, err := app.MergeProjects(ctx, &localv1.MergeProjectsRequest{MachineId: m, KeepProjectId: "demo", DropProjectIds: []string{"demo-copy"}}); err != nil {
		t.Fatal(err)
	}

	// The grant names the kept project, and no longer the merged one.
	eventually(t, 30*time.Second, "the grant on the kept project", func() bool {
		cs, err := app.ListClients(ctx, &localv1.ListClientsRequest{})
		if err != nil || len(cs.Clients) != 1 {
			return false
		}
		ids := slices.Clone(cs.Clients[0].Spec.GetProjectIds())
		slices.Sort(ids)
		return slices.Equal(ids, []string{"demo", "notes"}) && cs.Clients[0].GrantVersion > bot.GrantVersion+1
	})
	// The contact starts in the kept project, and goes on in its session.
	ps, err := app.ListPersonas(ctx, &localv1.ListPersonasRequest{})
	if err != nil || len(ps.Personas) != 1 || ps.Personas[0].ProjectId != "demo" || ps.Personas[0].SessionId != first.Session.SessionId {
		t.Fatalf("contact after the merge: %v %v", ps, err)
	}
	again, err := app.TalkToPersona(ctx, &localv1.TalkToPersonaRequest{PersonaId: saved.Persona.PersonaId, Text: "again"})
	if err != nil || again.Started || again.Session.SessionId != first.Session.SessionId || again.Session.ProjectId != "demo" {
		t.Fatalf("again: %v %v", again, err)
	}
	// The project list says what was merged into the kept one.
	res, err := app.ListProjects(ctx, &localv1.ListProjectsRequest{MachineId: m})
	if err != nil || len(res.Projects) != 1 || !slices.Equal(res.Projects[0].MergedProjectIds, []string{"demo-copy"}) {
		t.Fatalf("projects: %v %v", res, err)
	}
	// A session asked for by the old id starts in the kept project.
	s, err := app.StartSession(ctx, &localv1.StartSessionRequest{MachineId: m, Session: &sessionv1.StartSessionRequest{ProjectId: "demo-copy", Agent: "claude", Prompt: "hi"}})
	if err != nil || s.Session.ProjectId != "demo" {
		t.Fatalf("started by the old id: %v %v", s, err)
	}
}

// idleSession waits for a session's first turn to be done.
func idleSession(t *testing.T, app interface {
	ListSessions(context.Context, *localv1.ListSessionsRequest) (*localv1.ListSessionsResponse, error)
}, id string) {
	t.Helper()
	eventually(t, time.Minute, "turn done", func() bool {
		res, err := app.ListSessions(context.Background(), &localv1.ListSessionsRequest{})
		if err != nil {
			return false
		}
		for _, s := range res.Sessions {
			if s.SessionId == id {
				return s.Status == sessionv1.SessionStatus_SESSION_STATUS_IDLE && s.Progress.GetTurnCount() >= 1
			}
		}
		return false
	})
}
