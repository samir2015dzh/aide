package machine

import (
	"context"
	"testing"
	"time"

	"connectrpc.com/connect"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

// agentOf is a client of account owner with every project and agent, that
// sees every session.
func agentOf(clientID, label, category, owner string) *Principal {
	return &Principal{Kind: PrincipalClient, ClientID: clientID, Grant: &identityv1.Grant{
		OwnerId: owner, GrantId: "g_" + clientID, ClientId: clientID, ClientLabel: label, ClientCategory: category,
		TaskVisibility: identityv1.TaskVisibility_TASK_VISIBILITY_ALL,
		MachineIds:     []string{"*"}, ProjectIds: []string{"*"}, Agents: []string{"*"},
	}}
}

func agentControls(h *harness, id string) []*sessionv1.AgentControl {
	var out []*sessionv1.AgentControl
	for _, e := range h.events(id) {
		if c := e.GetAgentControl(); c != nil {
			out = append(out, c)
		}
	}
	return out
}

// 工单 #284 (所有者 2026-12-16): the owner's personal agent stops and
// archives a session the owner started in the app, as the owner may; the
// session's record says it did. A coding agent on a machine, an agent of
// another account, and an agent that cannot see the session are refused.
func TestPersonalAgentStopsTheOwnersSession(t *testing.T) {
	h := newHarness(t, DefaultLimits())
	h.s.ownerID = func() string { return "o_me" }
	owner := &Principal{Kind: PrincipalOwner}
	h.p = owner // the harness reads as the owner
	ctx := context.Background()
	sess, err := h.s.Start(ctx, owner, &sessionv1.StartSessionRequest{ProjectId: "demo", Agent: "fake", Prompt: "hang"})
	if err != nil {
		t.Fatal(err)
	}
	id := sess.SessionId
	h.wait(id, sessionv1.SessionStatus_SESSION_STATUS_RUNNING)

	muse := agentOf("c_muse", "Muse", "", "o_me")
	refused := map[string]*Principal{
		"a coding agent on a machine":       agentOf("c_dsh", "DSH on work-pc", "", "o_me"),
		"a coding agent by its name":        agentOf("c_codex", "Codex", "", "o_me"),
		"Aide's own command line":           agentOf("c_cli", "client@work-pc", "personal", "o_me"),
		"one the owner filed as local":      agentOf("c_local", "Muse", "local", "o_me"),
		"a personal agent of another owner": agentOf("c_theirs", "Muse", "", "o_other"),
	}
	for what, p := range refused {
		if _, err := h.s.Interrupt(ctx, p, id); codeOf(err) != connect.CodePermissionDenied {
			t.Fatalf("%s interrupting the owner's session: %v", what, err)
		}
		if _, err := h.s.Archive(ctx, p, id); codeOf(err) != connect.CodePermissionDenied {
			t.Fatalf("%s archiving the owner's session: %v", what, err)
		}
	}
	own := agentOf("c_own", "Muse", "", "o_me")
	own.Grant.TaskVisibility = identityv1.TaskVisibility_TASK_VISIBILITY_OWN
	if _, err := h.s.Interrupt(ctx, own, id); codeOf(err) != connect.CodeNotFound {
		t.Fatalf("a personal agent that sees only its own sessions: %v", err)
	}
	narrow := agentOf("c_narrow", "Muse", "", "o_me")
	narrow.Grant.ProjectIds = []string{"elsewhere"}
	if _, err := h.s.Interrupt(ctx, narrow, id); codeOf(err) == 0 {
		t.Fatal("a personal agent whose grant has not this project stopped it")
	}
	if got, _ := h.s.Get(owner, id); got.GetStatus() != sessionv1.SessionStatus_SESSION_STATUS_RUNNING {
		t.Fatalf("a refused stop changed the session: %v", got.GetStatus())
	}
	if c := agentControls(h, id); len(c) != 0 {
		t.Fatalf("a refused stop is in the record: %v", c)
	}

	// Muse stops it, then archives it.
	if _, err := h.s.Interrupt(ctx, muse, id); err != nil {
		t.Fatalf("Muse interrupting the owner's session: %v", err)
	}
	got := h.wait(id, idle)
	if f := got.GetProgress().GetLastFailure(); f.GetKind() != sessionv1.FailureKind_FAILURE_KIND_INTERRUPTED || f.GetMessage() != "interrupted by c_muse" {
		t.Fatalf("the stopped turn: %v", f)
	}
	// Muse may not do more than stop and archive it: it writes into the
	// owner's conversation only as a turn of its own, and never unarchives.
	if _, err := h.s.Archive(ctx, muse, id); err != nil {
		t.Fatalf("Muse archiving the owner's session: %v", err)
	}
	if _, err := h.s.Unarchive(ctx, muse, id); codeOf(err) != connect.CodePermissionDenied {
		t.Fatalf("Muse unarchiving the owner's session: %v", err)
	}
	read, err := h.s.Get(owner, id)
	if err != nil || read.Status != sessionv1.SessionStatus_SESSION_STATUS_ARCHIVED {
		t.Fatalf("read back after the archive: %v %v", read.GetStatus(), err)
	}
	c := agentControls(h, id)
	if len(c) != 2 || c[0].Action != "interrupt" || c[1].Action != "archive" || c[0].By != "c_muse" || c[1].ByName != "Muse" {
		t.Fatalf("the session's record of what Muse did: %v", c)
	}
}

// What its own starter does to its session is no news in its record, and a
// personal agent on its own session is as before.
func TestOwnStopIsNotRecordedAsForTheOwner(t *testing.T) {
	h := newHarness(t, DefaultLimits())
	h.s.ownerID = func() string { return "o_me" }
	h.p = agentOf("c_muse", "Muse", "", "o_me")
	id := h.start("hang")
	h.wait(id, sessionv1.SessionStatus_SESSION_STATUS_RUNNING)
	if _, err := h.s.Interrupt(context.Background(), h.p, id); err != nil {
		t.Fatal(err)
	}
	h.wait(id, idle)
	if _, err := h.s.Interrupt(context.Background(), &Principal{Kind: PrincipalOwner}, id); err != nil {
		t.Fatal(err)
	}
	if c := agentControls(h, id); len(c) != 0 {
		t.Fatalf("its own stop, and the owner's, recorded as an agent's for the owner: %v", c)
	}
	// Another personal agent of the account may stop it too: it acts for
	// the owner, who may.
	h.send(id, "hang")
	h.wait(id, sessionv1.SessionStatus_SESSION_STATUS_RUNNING)
	if _, err := h.s.Interrupt(context.Background(), agentOf("c_grok", "Grok Bot (cursor.com)", "", "o_me"), id); err != nil {
		t.Fatalf("another personal agent: %v", err)
	}
	deadline := time.Now().Add(10 * time.Second)
	for len(agentControls(h, id)) != 1 {
		if time.Now().After(deadline) {
			t.Fatalf("Grok Bot's stop is not in the record:\n%s", h.dump(id))
		}
		time.Sleep(10 * time.Millisecond)
	}
}
