package e2e

import (
	"context"
	"crypto/rand"
	"io/fs"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strings"
	"testing"
	"time"

	"connectrpc.com/connect"

	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

// continueWorld is an owner Mac (owner-mac, its project demo) and vps-1
// behind the relay, oneWay away; vps-1 has no project yet.
func continueWorld(t *testing.T, oneWay time.Duration) (w *ownerMac, vpsID string, restart func(bool)) {
	if testing.Short() {
		t.Skip("e2e")
	}
	return farOwnerWithVPS(t, oneWay)
}

// appSession is the owner's session id as the app lists it.
func appSession(t *testing.T, w *ownerMac, id string) *sessionv1.Session {
	t.Helper()
	res, err := w.app.client.ListSessions(context.Background(), &localv1.ListSessionsRequest{})
	if err != nil {
		return nil
	}
	for _, s := range res.Sessions {
		if s.SessionId == id {
			return s
		}
	}
	return nil
}

// appTurn sends text to the owner's session id from the app and waits for
// the turn to end.
func appTurn(t *testing.T, w *ownerMac, id, text string) *sessionv1.Session {
	t.Helper()
	before := appSession(t, w, id).GetProgress().GetTurnCount()
	if _, err := w.app.client.SendMessage(context.Background(), &localv1.SendMessageRequest{SessionId: id, Text: text}); err != nil {
		t.Fatalf("send %q: %v", text, err)
	}
	var s *sessionv1.Session
	eventually(t, 60*time.Second, "the turn of "+text, func() bool {
		s = appSession(t, w, id)
		return s != nil && s.Progress.GetTurnCount() > before && s.Status == sessionv1.SessionStatus_SESSION_STATUS_IDLE
	})
	return s
}

// moveSession moves session id to machine to from the app, returning the
// stages it went through and where it went on.
func moveSession(w *ownerMac, id, to string, interrupt bool, each func(*localv1.ContinueSessionOnProgress)) ([]string, *sessionv1.Session, error) {
	stream, err := w.app.client.ContinueSessionOn(context.Background(), &localv1.ContinueSessionOnRequest{SessionId: id, MachineId: to, Interrupt: interrupt})
	if err != nil {
		return nil, nil, err
	}
	defer stream.Close()
	var stages []string
	var made *sessionv1.Session
	for stream.Receive() {
		p := stream.Msg()
		if len(stages) == 0 || stages[len(stages)-1] != p.Stage {
			stages = append(stages, p.Stage)
		}
		if p.Stage == "done" {
			made = p.Session
		}
		if each != nil {
			each(p)
		}
	}
	return stages, made, stream.Err()
}

// findDir is the folder named name under root, "" if none.
func findDir(root, name string) string {
	found := ""
	filepath.WalkDir(root, func(p string, d fs.DirEntry, err error) error {
		if err == nil && d.IsDir() && d.Name() == name && found == "" {
			found = p
			return filepath.SkipAll
		}
		return nil
	})
	return found
}

// TestContinueOn (工单 #250): a session on the owner's Mac that ran two
// turns and has changes not committed (staged, not staged, untracked) goes
// on on vps-1, carried by the owner's app through the relay. vps-1 without
// the project first: it is not offered, and moving there is refused with
// nothing frozen. With a clone of the project: the session there has the
// same files, index and events, its first turn's agent is told what came
// before, and the Mac's is archived, pointing to it. Nothing of the move
// stays in either repository.
func TestContinueOn(t *testing.T) {
	w, vpsID, _ := continueWorld(t, 0)
	ctx := context.Background()
	var macID string
	if res, err := w.app.client.ListMachines(ctx, &localv1.ListMachinesRequest{}); err == nil {
		for _, m := range res.Machines {
			if m.Local {
				macID = m.MachineId
			}
		}
	}
	started, err := w.app.client.StartSession(ctx, &localv1.StartSessionRequest{MachineId: macID, Session: &sessionv1.StartSessionRequest{
		ProjectId: "demo", Agent: "claude", Prompt: "write one.txt first\nsay 1"}})
	if err != nil {
		t.Fatal(err)
	}
	id := started.Session.SessionId
	eventually(t, 60*time.Second, "turn 1", func() bool {
		s := appSession(t, w, id)
		return s != nil && s.Status == sessionv1.SessionStatus_SESSION_STATUS_IDLE && s.Progress.GetTurnCount() == 1
	})
	appTurn(t, w, id, "write two.txt second\nsay 2")
	wt := w.worktree(id)
	os.WriteFile(filepath.Join(wt, "staged.txt"), []byte("staged\n"), 0o644)
	gitOut(t, wt, "add", "staged.txt")
	os.WriteFile(filepath.Join(wt, "README.md"), []byte("# changed, not staged\n"), 0o644)
	os.WriteFile(filepath.Join(wt, "new.txt"), []byte("untracked\n"), 0o644)
	status := gitOut(t, wt, "status", "--porcelain")

	// vps-1 has no such project: not offered, and refused.
	targets, err := w.app.client.ListContinueTargets(ctx, &localv1.ListContinueTargetsRequest{SessionId: id})
	if err != nil || targets.Refused != "" || len(targets.Targets) != 1 || targets.Targets[0].Available || targets.Targets[0].Code != "continue_no_project" {
		t.Fatalf("targets without the project: %v %v", targets, err)
	}
	if _, _, err := moveSession(w, id, vpsID, false, nil); connect.CodeOf(err) != connect.CodeFailedPrecondition || !strings.Contains(err.Error(), "no project of the same repository") {
		t.Fatalf("moving where the project is not: %v", err)
	}
	if s := appSession(t, w, id); s.Status != sessionv1.SessionStatus_SESSION_STATUS_IDLE {
		t.Fatalf("after the refusal: %v", s.Status)
	}

	clone := filepath.Join(w.tmp, "vps-demo")
	if out, err := exec.Command("git", "clone", "-q", w.repo, clone).CombinedOutput(); err != nil {
		t.Fatalf("clone: %v %s", err, out)
	}
	if _, err := w.app.client.AddProject(ctx, &localv1.AddProjectRequest{MachineId: vpsID, ProjectId: "demo", Path: clone}); err != nil {
		t.Fatal(err)
	}
	targets, err = w.app.client.ListContinueTargets(ctx, &localv1.ListContinueTargetsRequest{SessionId: id})
	if err != nil || len(targets.Targets) != 1 || !targets.Targets[0].Available || targets.Targets[0].MachineName != "vps-1" {
		t.Fatalf("targets: %v %v", targets, err)
	}
	stages, made, err := moveSession(w, id, vpsID, false, nil)
	if err != nil {
		t.Fatalf("moving: %v (stages %v)", err, stages)
	}
	if !slices.Equal(stages, []string{"preparing", "sending", "restoring", "finishing", "done"}) {
		t.Errorf("stages: %v", stages)
	}
	if made.MachineId != vpsID || made.ContinuedFromSessionId != id || made.ProjectId != "demo" || made.Progress.GetTurnCount() != 2 {
		t.Fatalf("the session on vps-1: %v", made)
	}
	nid := made.SessionId
	eventually(t, 30*time.Second, "the Mac's archived, pointing to it", func() bool {
		s := appSession(t, w, id)
		return s != nil && s.Status == sessionv1.SessionStatus_SESSION_STATUS_ARCHIVED && s.ContinuedToSessionId == nid && s.ContinuedToMachineId == vpsID
	})

	// Its worktree on vps-1.
	nwt := findDir(filepath.Join(w.tmp, "vps-1"), nid)
	if nwt == "" {
		t.Fatal("no worktree on vps-1")
	}
	// The files go as git holds them and come out as git checks them out on
	// vps-1: Git for Windows writes text with CRLF (core.autocrlf).
	for f, want := range map[string]string{"one.txt": "first\n", "two.txt": "second\n", "staged.txt": "staged\n", "README.md": "# changed, not staged\n", "new.txt": "untracked\n"} {
		if b, _ := os.ReadFile(filepath.Join(nwt, f)); strings.ReplaceAll(string(b), "\r", "") != want {
			t.Errorf("%s on vps-1: %q", f, b)
		}
	}
	if got := gitOut(t, nwt, "status", "--porcelain"); got != status {
		t.Errorf("git status on vps-1:\n%s\non the Mac:\n%s", got, status)
	}

	// Its events, then a turn there that knows what came before.
	evs, err := w.app.client.ListSessionEvents(ctx, &localv1.ListSessionEventsRequest{SessionId: nid})
	if err != nil {
		t.Fatal(err)
	}
	var users []string
	for _, e := range evs.Events {
		if u := e.GetUserMessage(); u != nil {
			users = append(users, u.Text)
		}
	}
	if len(users) != 2 {
		t.Errorf("its conversation on vps-1: %q", users)
	}
	s := appTurn(t, w, nid, "handoff\nsay 3")
	reply := ""
	if evs, err := w.app.client.ListSessionEvents(ctx, &localv1.ListSessionEventsRequest{SessionId: nid}); err == nil {
		for _, e := range evs.Events {
			if m := e.GetAgentMessage(); m != nil && strings.HasPrefix(m.Text, "handoff:") {
				reply = m.Text
			}
		}
	}
	for _, want := range []string{`moved here from machine "owner-mac"`, id, "Turn 1 user: write one.txt first", "Turn 2 assistant: 2", `machine "vps-1"`, "processes, servers and ports"} {
		if !strings.Contains(reply, want) {
			t.Errorf("the agent on vps-1 was not told %q: %s", want, reply)
		}
	}
	if s.Progress.GetTurnCount() != 3 || s.Result != "3" {
		t.Errorf("the turn on vps-1: %v", s)
	}
	// A message to the Mac's goes nowhere now.
	if _, err := w.app.client.SendMessage(ctx, &localv1.SendMessageRequest{SessionId: id, Text: "say 4"}); err == nil {
		t.Error("the Mac's session took a message")
	}
	for _, repo := range []string{w.repo, clone} {
		if r := gitOut(t, repo, "for-each-ref", "refs/aide/continue/"); r != "" {
			t.Errorf("refs left in %s: %s", repo, r)
		}
	}
}

// TestContinueOnRelayLost (工单 #250): the relay goes away while the
// snapshot is on its way to vps-1. Nothing is made there, and once the relay
// is back the owner's app settles it: the session on the Mac takes turns
// again, and neither machine keeps anything of the move.
func TestContinueOnRelayLost(t *testing.T) {
	w, vpsID, _ := continueWorld(t, 20*time.Millisecond)
	ctx := context.Background()
	var macID string
	if res, err := w.app.client.ListMachines(ctx, &localv1.ListMachinesRequest{}); err == nil {
		for _, m := range res.Machines {
			if m.Local {
				macID = m.MachineId
			}
		}
	}
	clone := filepath.Join(w.tmp, "vps-demo")
	if out, err := exec.Command("git", "clone", "-q", w.repo, clone).CombinedOutput(); err != nil {
		t.Fatalf("clone: %v %s", err, out)
	}
	if _, err := w.app.client.AddProject(ctx, &localv1.AddProjectRequest{MachineId: vpsID, ProjectId: "demo", Path: clone}); err != nil {
		t.Fatal(err)
	}
	started, err := w.app.client.StartSession(ctx, &localv1.StartSessionRequest{MachineId: macID, Session: &sessionv1.StartSessionRequest{
		ProjectId: "demo", Agent: "claude", Prompt: "say 1"}})
	if err != nil {
		t.Fatal(err)
	}
	id := started.Session.SessionId
	eventually(t, 60*time.Second, "turn 1", func() bool {
		s := appSession(t, w, id)
		return s != nil && s.Status == sessionv1.SessionStatus_SESSION_STATUS_IDLE && s.Progress.GetTurnCount() == 1
	})
	// Big enough to be on its way a while: data that does not compress.
	big := make([]byte, 48<<20)
	rand.Read(big)
	os.WriteFile(filepath.Join(w.worktree(id), "big.bin"), big, 0o644)

	stopped := false
	stages, _, err := moveSession(w, id, vpsID, false, func(p *localv1.ContinueSessionOnProgress) {
		if p.Stage == "sending" && p.Sent > 0 && p.Sent < p.Total && !stopped {
			stopped = true
			w.relay.stop()
		}
	})
	if !stopped || err == nil {
		t.Fatalf("the move went on without the relay: %v %v", stages, err)
	}
	w.startRelay()
	eventually(t, 90*time.Second, "the session on the Mac takes turns again", func() bool {
		_, err := w.app.client.SendMessage(ctx, &localv1.SendMessageRequest{SessionId: id, Text: "say 2"})
		return err == nil
	})
	eventually(t, 60*time.Second, "turn 2", func() bool {
		s := appSession(t, w, id)
		return s != nil && s.Status == sessionv1.SessionStatus_SESSION_STATUS_IDLE && s.Progress.GetTurnCount() == 2 && s.ContinuedToSessionId == ""
	})
	res, err := w.app.client.ListSessions(ctx, &localv1.ListSessionsRequest{MachineId: vpsID})
	if err != nil || len(res.Sessions) != 0 {
		t.Errorf("sessions on vps-1: %v %v", res.GetSessions(), err)
	}
	if r := gitOut(t, clone, "for-each-ref", "refs/aide/", "refs/heads/aide/"); r != "" {
		t.Errorf("refs left on vps-1: %s", r)
	}
	if r := gitOut(t, w.repo, "for-each-ref", "refs/aide/continue/"); r != "" {
		t.Errorf("refs left on the Mac: %s", r)
	}
	if d := findDir(filepath.Join(w.tmp, "vps-1"), "worktrees"); d != "" {
		if entries, _ := os.ReadDir(d); len(entries) > 0 {
			t.Errorf("worktrees left on vps-1: %v", entries)
		}
	}
}

// continueOnWorld is continueon.spec.ts's (工单 #250): two more Macs of the
// owner's, machines only, with Gemini CLI as this one has it: work-mac with
// a clone of demo, where a session of this Mac can go on, and lab-mac
// without it, which can't take it. 迁移我, the owner's own session in demo,
// ran two turns and has a change not committed.
func continueOnWorld(t *testing.T, f desktopFixture) {
	w := f.owner
	ctx := context.Background()
	home, err := w.app.client.GetStatus(ctx, &localv1.GetStatusRequest{})
	if err != nil {
		t.Fatal(err)
	}
	env := []string{"AIDE_GEMINI_BIN=" + filepath.Join(binaries(t), "fakeacp"), "FAKE_ACP_STATE=" + filepath.Join(t.TempDir(), "fakeacp")}
	work, _ := w.otherMac("work-mac", env)
	workID := w.logInMachineOnly(work, home, "work-mac").LocalMachineId
	clone := filepath.Join(w.tmp, "work-demo")
	if out, err := exec.Command("git", "clone", "-q", w.repo, clone).CombinedOutput(); err != nil {
		t.Fatalf("clone: %v %s", err, out)
	}
	if _, err := work.AddProject(ctx, &localv1.AddProjectRequest{MachineId: workID, ProjectId: "demo", Path: clone}); err != nil {
		t.Fatal(err)
	}
	lab, _ := w.otherMac("lab-mac", env)
	w.logInMachineOnly(lab, home, "lab-mac")

	started, err := w.app.client.StartSession(ctx, &localv1.StartSessionRequest{MachineId: home.LocalMachineId, Session: &sessionv1.StartSessionRequest{
		ProjectId: "demo", Agent: "gemini", Title: "迁移我", Prompt: "write one.txt first\nsay 一"}})
	if err != nil {
		t.Fatal(err)
	}
	id := started.Session.SessionId
	eventually(t, 60*time.Second, "迁移我's first turn", func() bool {
		s := appSession(t, w, id)
		return s != nil && s.Status == sessionv1.SessionStatus_SESSION_STATUS_IDLE && s.Progress.GetTurnCount() == 1
	})
	appTurn(t, w, id, "write two.txt second\nsay 二")
	os.WriteFile(filepath.Join(w.worktree(id), "notes.txt"), []byte("not committed\n"), 0o644)
	ownerOpened(t, w, id)
	eventually(t, 60*time.Second, "work-mac and lab-mac online with demo's Gemini there", func() bool {
		res, err := w.app.client.ListContinueTargets(ctx, &localv1.ListContinueTargetsRequest{SessionId: id})
		return err == nil && len(res.Targets) == 2 && res.Targets[1].Available && res.Targets[0].Code == "continue_no_project"
	})
	f.Sessions["迁移我"] = id
}
