package machine

import (
	"context"
	"path/filepath"
	"slices"
	"sync"
	"testing"
	"time"

	"connectrpc.com/connect"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

// workKeysOf is the work keys a store holds, as "client/agent/project".
func workKeysOf(t *testing.T, st *Store) []string {
	t.Helper()
	rows, err := st.db.Query(`SELECT client, agent, project_id FROM work_keys ORDER BY client, agent, project_id`)
	if err != nil {
		t.Fatal(err)
	}
	defer rows.Close()
	var out []string
	for rows.Next() {
		var c, a, p string
		if err := rows.Scan(&c, &a, &p); err != nil {
			t.Fatal(err)
		}
		out = append(out, c+"/"+a+"/"+p)
	}
	return out
}

// TestMergeWorkCounts (工单 #298): merging a project folds its work counts
// into the kept one's: a key with no twin there is renamed, one with a twin
// is folded into it (its turns, tokens and quarters added, its sessions
// moved), and nothing is counted twice or lost; owner devices are sent the
// renamed key, the moved sessions and the hours again; a turn counted
// afterwards under the merged id (it began before) is the kept project's,
// after a restart too; merges chain.
func TestMergeWorkCounts(t *testing.T) {
	path := filepath.Join(t.TempDir(), "aided.db")
	st, err := OpenStore(path)
	if err != nil {
		t.Fatal(err)
	}
	ctx := context.Background()
	all := func(string, string) bool { return true }
	at := time.Date(2026, 3, 4, 10, 0, 0, 0, time.UTC)
	write := func(ops ...writeOp) {
		t.Helper()
		if err := st.WriteBatch(ops); err != nil {
			t.Fatal(err)
		}
	}
	turn := func(id string, who workWho, n uint32, start time.Time) {
		t.Helper()
		l := &live{id: id}
		write(writeOp{l: l, who: &who, ev: ev(start, &sessionv1.TurnStarted{Turn: n})},
			writeOp{l: l, who: &who, ev: ev(start.Add(10*time.Minute), &sessionv1.TurnCompleted{Turn: n, Usage: &sessionv1.Usage{InputTokens: 100, OutputTokens: 10}})})
	}
	turn("s_a", workWho{"c_a", "fake", "acme"}, 1, at)
	turn("s_b", workWho{"c_a", "fake", "acme-2"}, 1, at)
	turn("s_c", workWho{"c_b", "fake", "acme"}, 1, at.Add(time.Hour))
	before := countWork(t, st, "UTC", "2026-03-04", 1, false)
	if before.turns != 3 || before.sessions != 3 {
		t.Fatalf("before: %+v", before)
	}
	first, err := st.PullWork(ctx, &machinev1.PullWorkRequest{Store: []byte("another")}, all)
	if err != nil {
		t.Fatal(err)
	}

	write(writeOp{merge: &projectMerge{from: []string{"acme"}, to: "acme-2"}})
	if got := workKeysOf(t, st); !slices.Equal(got, []string{"c_a/fake/acme-2", "c_b/fake/acme-2"}) {
		t.Fatalf("keys: %v", got)
	}
	after := countWork(t, st, "UTC", "2026-03-04", 1, false)
	if after.turns != before.turns || after.sessions != before.sessions || after.tokens != before.tokens || after.busy != before.busy {
		t.Fatalf("counts changed: before %+v, after %+v", before, after)
	}
	var quarters, measures int
	st.db.QueryRow(`SELECT count(*) FROM work_quarters`).Scan(&quarters)
	st.db.QueryRow(`SELECT count(*) FROM work_measures`).Scan(&measures)
	// s_a and s_b were at work in the same quarter under one key now: two
	// rows (one a session); their measures one row.
	if quarters != 3 || measures != 2 {
		t.Fatalf("%d quarters, %d measures", quarters, measures)
	}
	page, err := st.PullWork(ctx, &machinev1.PullWorkRequest{Store: first.Store, After: first.Seq}, all)
	if err != nil {
		t.Fatal(err)
	}
	if len(page.Keys) != 1 || page.Keys[0].Client != "c_b" || page.Keys[0].ProjectId != "acme-2" {
		t.Fatalf("keys sent again: %v", page.Keys)
	}
	if len(page.Sessions) != 1 || len(page.Hours) != 1 || page.Hours[0].Hour != at.Unix()/3600 {
		t.Fatalf("sessions %v, hours %v sent again", page.Sessions, page.Hours)
	}

	// A turn that began before the merge, counted after it.
	turn("s_a", workWho{"c_a", "fake", "acme"}, 2, at.Add(2*time.Hour))
	if got := workKeysOf(t, st); !slices.Equal(got, []string{"c_a/fake/acme-2", "c_b/fake/acme-2"}) {
		t.Fatalf("keys after a late turn: %v", got)
	}
	// Merged again, into a third: the first merge follows.
	write(writeOp{merge: &projectMerge{from: []string{"acme-2"}, to: "acme-3"}})
	st.Close()
	if st, err = OpenStore(path); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { st.Close() })
	turn("s_a", workWho{"c_a", "fake", "acme"}, 3, at.Add(3*time.Hour))
	if got := workKeysOf(t, st); !slices.Equal(got, []string{"c_a/fake/acme-3", "c_b/fake/acme-3"}) {
		t.Fatalf("keys after a restart: %v", got)
	}
	if got := countWork(t, st, "UTC", "2026-03-04", 1, false); got.turns != 5 || got.sessions != 3 {
		t.Fatalf("at the end: %+v", got)
	}
	for id, want := range map[string]string{"acme": "acme-3", "acme-2": "acme-3", "acme-3": "", "other": ""} {
		if got, err := st.MergedInto(id); err != nil || got != want {
			t.Fatalf("%s merged into %q (%v), want %q", id, got, err, want)
		}
	}
	if m, err := st.MergedProjects(); err != nil || !slices.Equal(m["acme-3"], []string{"acme", "acme-2"}) || len(m) != 1 {
		t.Fatalf("merged: %v %v", m, err)
	}
	// A project again under a merged id is that project, not the merge.
	if err := st.PutProject(Project{ID: "acme", Path: t.TempDir()}); err != nil {
		t.Fatal(err)
	}
	if got, err := st.MergedInto("acme"); err != nil || got != "" {
		t.Fatalf("acme is a project again: %q %v", got, err)
	}
}

// mergeHarness is a machine with two projects of one folder, acme-2 the
// older, open to all agents.
func mergeHarness(t *testing.T) *harness {
	t.Helper()
	h := newHarness(t, DefaultLimits())
	dir := testRepo(t)
	for _, p := range []Project{{ID: "acme", Path: dir + "/", DefaultBaseRef: "HEAD"}, {ID: "acme-2", Path: dir, DefaultBaseRef: "HEAD"}} {
		if err := h.n.st.PutProject(p); err != nil {
			t.Fatal(err)
		}
	}
	if _, err := h.n.st.db.Exec(`UPDATE projects SET created_at=created_at+10 WHERE project_id='acme'`); err != nil {
		t.Fatal(err)
	}
	return h
}

func (h *harness) merge(keep string, drop ...string) {
	h.t.Helper()
	if _, err := h.n.execAdmin(context.Background(), &identityv1.AdminCommand{Command: &identityv1.AdminCommand_MergeProjects{
		MergeProjects: &identityv1.MergeProjects{KeepProjectId: keep, DropProjectIds: drop}}}); err != nil {
		h.t.Fatal(err)
	}
}

// TestStartInMergedProject (工单 #298): once merged, a project's id still
// starts sessions (a client's that names it, a contact's, a room's), in the
// project kept, which the client's grant must allow; the kept project lists
// the id merged into it.
func TestStartInMergedProject(t *testing.T) {
	h := mergeHarness(t)
	ctx := context.Background()
	h.merge("acme-2", "acme")
	if ps := listedProjects(t, h.n); !slices.Equal(ps["acme-2"].MergedProjectIds, []string{"acme"}) {
		t.Fatalf("listed: %v", ps["acme-2"])
	}
	s, err := h.s.Start(ctx, h.p, &sessionv1.StartSessionRequest{ProjectId: "acme", Agent: "fake", Prompt: "say one"})
	if err != nil || s.ProjectId != "acme-2" {
		t.Fatalf("started in %v: %v", s, err)
	}
	h.wait(s.SessionId, idle)
	old := &Principal{Kind: PrincipalClient, ClientID: "c_old", Grant: &identityv1.Grant{GrantId: "g_old",
		MachineIds: []string{"*"}, ProjectIds: []string{"acme"}, Agents: []string{"*"}}}
	if _, err := h.s.Start(ctx, old, &sessionv1.StartSessionRequest{ProjectId: "acme", Agent: "fake", Prompt: "say one"}); connect.CodeOf(err) != connect.CodePermissionDenied {
		t.Fatalf("a grant of the merged project alone: %v", err)
	}
}

// TestStartOnItsWayWhenMerged (工单 #299): a session whose start read its
// project's id just before a merge took it away finds the project kept, not
// "no longer exists" (TestMergeWhileTurnsRun caught it as a crashed start).
func TestStartOnItsWayWhenMerged(t *testing.T) {
	h := mergeHarness(t)
	h.merge("acme-2", "acme")
	p, err := h.s.sessionProject("acme", "")
	if err != nil || p == nil || p.ID != "acme-2" {
		t.Fatalf("project of a start on its way: %v %v", p, err)
	}
	if p, err := h.s.sessionProject("nope", ""); err != nil || p != nil {
		t.Fatalf("no such project: %v %v", p, err)
	}
}

// TestMergeWhileTurnsRun (工单 #298, run with -race): a merge while turns
// run in both projects loses no turn and leaves no count under the merged
// id, though turns that began before it end after it.
func TestMergeWhileTurnsRun(t *testing.T) {
	h := mergeHarness(t)
	ctx := context.Background()
	var ids []string
	for i := range 6 {
		project := []string{"acme", "acme-2"}[i%2]
		s, err := h.s.Start(ctx, h.p, &sessionv1.StartSessionRequest{ProjectId: project, Agent: "fake", Prompt: "sleep 150ms\nsay one"})
		if err != nil {
			t.Fatal(err)
		}
		ids = append(ids, s.SessionId)
	}
	var wg sync.WaitGroup
	wg.Go(func() { h.merge("acme-2", "acme") })
	wg.Go(func() {
		// More turns starting as it merges.
		for _, id := range ids[:2] {
			h.wait(id, idle)
			h.send(id, "sleep 50ms\nsay two")
		}
	})
	wg.Wait()
	for _, id := range ids {
		h.wait(id, idle)
	}
	if got := workKeysOf(t, h.n.st); !slices.Equal(got, []string{"c_test/fake/acme-2"}) {
		t.Fatalf("keys: %v", got)
	}
	today := time.Now().UTC().Format(time.DateOnly)
	if got := countWork(t, h.n.st, "UTC", today, 1, false); got.turns != 8 || got.sessions != 6 {
		t.Fatalf("counts: %+v", got)
	}
	for _, id := range ids {
		if r, err := h.n.st.Session(id); err != nil || r.ProjectID != "acme-2" {
			t.Fatalf("session %s: %v %v", id, r, err)
		}
	}
}
