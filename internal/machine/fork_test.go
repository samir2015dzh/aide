package machine

import (
	"bufio"
	"context"
	"encoding/json"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"connectrpc.com/connect"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/reason"
)

func (h *harness) fork(p *Principal, id string, turn uint32, prompt string) (*sessionv1.Session, error) {
	return h.s.Fork(context.Background(), p, &sessionv1.ForkSessionRequest{SessionId: id, Turn: turn, Prompt: prompt})
}

// auditOf is the machine's audit records of kind.
func (h *harness) auditOf(kind string) []AuditRecord {
	h.t.Helper()
	files, _ := filepath.Glob(filepath.Join(h.n.audit.dir, "*.jsonl"))
	var out []AuditRecord
	for _, f := range files {
		b, err := os.ReadFile(f)
		if err != nil {
			h.t.Fatal(err)
		}
		sc := bufio.NewScanner(strings.NewReader(string(b)))
		sc.Buffer(make([]byte, 64<<10), 4<<20)
		for sc.Scan() {
			var r AuditRecord
			if json.Unmarshal(sc.Bytes(), &r) == nil && r.Kind == kind {
				out = append(out, r)
			}
		}
	}
	return out
}

func readText(t *testing.T, path string) string {
	t.Helper()
	b, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	return strings.ReplaceAll(string(b), "\r\n", "\n") // as git checks it out here (CRLF on Windows)
}

// Forking at turn 1 of 3 starts a new session of the caller's whose
// worktree is where turn 1 left the source, its first turn a fresh agent
// conversation told so; the source is not changed.
func TestForkFromAnEarlierTurn(t *testing.T) {
	h := newHarness(t, DefaultLimits())
	src := h.start("write a.txt one\nsay 1")
	h.wait(src, idle)
	h.send(src, "write b.txt two\nsay 2")
	h.wait(src, idle)
	h.send(src, "write a.txt changed\nwrite c.txt three\nsay 3")
	h.wait(src, idle)
	first, err := h.s.st.TurnCommit(src, 1)
	if err != nil || first == "" {
		t.Fatalf("turn 1 commit %q: %v", first, err)
	}
	before, _ := h.s.Get(h.p, src)

	prompt := "write d.txt four\nsay forked"
	fs, err := h.s.Fork(context.Background(), h.p, &sessionv1.ForkSessionRequest{SessionId: src, Turn: 1, Prompt: prompt, IdempotencyKey: "k1"})
	if err != nil {
		t.Fatal(err)
	}
	id := fs.SessionId
	if id == src || fs.ProjectId != "demo" || fs.Agent != "fake" || fs.CreatedBy != "c_test" || fs.Title != "write d.txt four" {
		t.Fatalf("the fork: %v", fs)
	}
	if again, err := h.s.Fork(context.Background(), h.p, &sessionv1.ForkSessionRequest{SessionId: src, Turn: 1, Prompt: prompt, IdempotencyKey: "k1"}); err != nil || again.SessionId != id {
		t.Fatalf("a retry with the same key: %v, %v", again, err)
	}
	got := h.wait(id, idle)
	if got.Progress.TurnCount != 1 || got.Result != "forked" {
		t.Fatalf("the fork's first turn: %v", got)
	}
	row, err := h.s.st.Session(id)
	if err != nil {
		t.Fatal(err)
	}
	if row.BaseCommit != first || row.Branch != "aide/"+id {
		t.Fatalf("the fork's base %s on %s, want %s", row.BaseCommit, row.Branch, first)
	}
	wt := h.s.ws.Path(id)
	if a := readText(t, filepath.Join(wt, "a.txt")); a != "one\n" {
		t.Fatalf("the fork's a.txt: %q", a)
	}
	if d := readText(t, filepath.Join(wt, "d.txt")); d != "four\n" {
		t.Fatalf("the fork's d.txt: %q", d)
	}
	for _, f := range []string{"b.txt", "c.txt"} {
		if _, err := os.Stat(filepath.Join(wt, f)); !os.IsNotExist(err) {
			t.Fatalf("%s, of a later turn, is in the fork: %v", f, err)
		}
	}
	// The agent is told; the timeline shows the message as sent.
	var spec *struct{ prompt, resume string }
	for i := 0; i < h.rec.count(); i++ {
		if s := h.rec.spec(i); s.WorkDir == wt {
			spec = &struct{ prompt, resume string }{s.Prompt, s.ResumeRef}
		}
	}
	if spec == nil || spec.resume != "" || !strings.HasPrefix(spec.prompt, "[Aide] This session is a fork of session "+src) ||
		!strings.Contains(spec.prompt, "turn 1 left it") || !strings.HasSuffix(spec.prompt, "\n\n"+prompt) {
		t.Fatalf("the fork's start: %+v", spec)
	}
	if u := h.userTexts(id); len(u) != 1 || u[0] != prompt {
		t.Fatalf("the fork's user messages: %q", u)
	}
	// Its next turn goes on in the same conversation, untold.
	h.stopProcess(id)
	h.send(id, "say again")
	h.wait(id, idle)
	if s := h.rec.spec(-1); s.WorkDir != wt || s.ResumeRef == "" || strings.Contains(s.Prompt, "fork of session") {
		t.Fatalf("the fork's second turn: resume %q, prompt %q", s.ResumeRef, s.Prompt)
	}

	// The source is as it was.
	after, _ := h.s.Get(h.p, src)
	if after.Progress.TurnCount != 3 || after.Status != idle || after.Result != before.Result || after.ProviderSessionRef != before.ProviderSessionRef {
		t.Fatalf("the source after the fork: %v", after)
	}
	swt := h.s.ws.Path(src)
	if a := readText(t, filepath.Join(swt, "a.txt")); a != "changed\n" {
		t.Fatalf("the source's a.txt: %q", a)
	}
	if _, err := os.Stat(filepath.Join(swt, "d.txt")); !os.IsNotExist(err) {
		t.Fatalf("the fork's d.txt is in the source: %v", err)
	}
	for _, e := range h.events(src) {
		if e.GetRolledBack() != nil {
			t.Fatalf("the source was rolled back: %v", e)
		}
	}
	recs := h.auditOf("session.fork")
	if len(recs) != 1 || recs[0].Session != id || recs[0].Subject != "c_test" || recs[0].Detail != "from="+src+" turn=1" {
		t.Fatalf("audit: %+v", recs)
	}

	// From the base (turn 0), titled, by the owner: the owner's session.
	owner := &Principal{Kind: PrincipalOwner}
	base, err := h.s.Fork(context.Background(), owner, &sessionv1.ForkSessionRequest{SessionId: src, Prompt: "say from the base", Title: "From the base"})
	if err != nil {
		t.Fatal(err)
	}
	if base.CreatedBy != "owner" || base.Title != "From the base" {
		t.Fatalf("the owner's fork: %v", base)
	}
	h.p = owner // the owner's session, for the owner to see
	h.wait(base.SessionId, idle)
	if a := readText(t, filepath.Join(h.s.ws.Path(base.SessionId), "a.txt")); a != "a\n" {
		t.Fatalf("the base fork's a.txt: %q", a)
	}
	if s := h.rec.spec(-1); !strings.Contains(s.Prompt, "as session "+src+" started, before its first turn") {
		t.Fatalf("the base fork's start: %q", s.Prompt)
	}
}

// A running session forks from its completed turns, not the running one.
func TestForkWhileRunning(t *testing.T) {
	h := newHarness(t, DefaultLimits())
	src := h.start("write a.txt one\nsay 1")
	h.wait(src, idle)
	h.send(src, "sleep 10s")
	h.wait(src, sessionv1.SessionStatus_SESSION_STATUS_RUNNING)
	if _, err := h.fork(h.p, src, 2, "say x"); connect.CodeOf(err) != connect.CodeFailedPrecondition || reason.Of(err) != "fork_turn_not_completed" {
		t.Fatalf("from the running turn: %v", err)
	}
	fs, err := h.fork(h.p, src, 1, "say forked")
	if err != nil {
		t.Fatalf("from the completed turn, while running: %v", err)
	}
	h.wait(fs.SessionId, idle)
	if a := readText(t, filepath.Join(h.s.ws.Path(fs.SessionId), "a.txt")); a != "one\n" {
		t.Fatalf("the fork's a.txt: %q", a)
	}
	if s, _ := h.s.Get(h.p, src); s.Status != sessionv1.SessionStatus_SESSION_STATUS_RUNNING {
		t.Fatalf("the source is %v", s.Status)
	}
	h.s.Interrupt(context.Background(), h.p, src)
	h.wait(src, idle)
}

func TestForkRefused(t *testing.T) {
	h := newHarness(t, DefaultLimits())
	src := h.start("write n.txt one\nsay 1")
	h.wait(src, idle)
	if _, err := h.fork(h.p, src, 2, "say x"); connect.CodeOf(err) != connect.CodeFailedPrecondition || reason.Of(err) != "fork_turn_not_completed" {
		t.Fatalf("past the last turn: %v", err)
	}
	if _, err := h.fork(h.p, src, 1, "  "); connect.CodeOf(err) != connect.CodeInvalidArgument {
		t.Fatalf("no prompt: %v", err)
	}
	// Another client, even one that may see the session, may not.
	other := &Principal{Kind: PrincipalClient, ClientID: "c_other", Grant: &identityv1.Grant{GrantId: "g_other", MachineIds: []string{"*"}, ProjectIds: []string{"*"}, Agents: []string{"*"},
		TaskVisibility: identityv1.TaskVisibility_TASK_VISIBILITY_ALL}}
	if _, err := h.fork(other, src, 1, "say x"); connect.CodeOf(err) != connect.CodePermissionDenied {
		t.Fatalf("another client: %v", err)
	}
	other.Grant.TaskVisibility = identityv1.TaskVisibility_TASK_VISIBILITY_UNSPECIFIED
	if _, err := h.fork(other, src, 1, "say x"); connect.CodeOf(err) != connect.CodeNotFound {
		t.Fatalf("another client that may not see it: %v", err)
	}
	if _, err := h.fork(h.p, "s_nope_nope", 0, "say x"); connect.CodeOf(err) != connect.CodeNotFound {
		t.Fatalf("no such session: %v", err)
	}

	dir := t.TempDir()
	h.inPlaceProject("notes", dir)
	ip := h.startIn("notes", "write x.txt x\nsay x")
	h.wait(ip, idle)
	if _, err := h.fork(h.p, ip, 1, "say y"); connect.CodeOf(err) != connect.CodeFailedPrecondition || reason.Of(err) != "fork_in_place" {
		t.Fatalf("in place: %v", err)
	}
	if n := len(h.auditOf("session.fork")); n != 0 {
		t.Fatalf("%d forks audited", n)
	}
}
