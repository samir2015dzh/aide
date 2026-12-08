package machine

import (
	"context"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/provider"
)

// openAt opens the machine kept in dir, as aided starts.
func openAt(t *testing.T, dir string, lim Limits, prov provider.Provider) *Machine {
	t.Helper()
	n, err := Open(Config{DataDir: dir, Providers: map[string]provider.Provider{"fake": prov}, Limits: lim})
	if err != nil {
		t.Fatal(err)
	}
	n.Discover(context.Background())
	return n
}

var testClient = &Principal{Kind: PrincipalClient, ClientID: "c_test", Grant: &identityv1.Grant{GrantId: "g_test",
	MachineIds: []string{"*"}, ProjectIds: []string{"*"}, Agents: []string{"*"}}}

func statusOf(t *testing.T, n *Machine, id string) sessionv1.SessionStatus {
	t.Helper()
	sess, err := n.sessions.Get(testClient, id)
	if err != nil {
		t.Fatal(err)
	}
	return sess.Status
}

// A session's first prompt, and a message sent while it waited to start,
// outlast a restart of aided that came before its agent got them: the
// turn starts again after the restart, and a retry of the start or a
// resend of the message is the same one, not lost (工单 #239 S-02).
func TestS02UnstartedTurnOutlastsRestart(t *testing.T) {
	for _, how := range []string{"queued", "preparing"} {
		t.Run(how, func(t *testing.T) {
			dir := t.TempDir()
			p := &startTrouble{}
			if how == "preparing" {
				p.set(0, nil, true) // the agent never comes up
			}
			n := openAt(t, dir, DefaultLimits(), p)
			if how == "queued" {
				n.sessions.memoryLow = func() (bool, string) { return true, "test" } // it waits queued
			}
			if err := n.st.PutProject(Project{ID: "demo", Path: testRepo(t), DefaultBaseRef: "HEAD"}); err != nil {
				t.Fatal(err)
			}
			ctx := context.Background()
			req := &sessionv1.StartSessionRequest{ProjectId: "demo", Agent: "fake", Prompt: "say one", IdempotencyKey: "k1"}
			sess, err := n.sessions.Start(ctx, testClient, req)
			if err != nil {
				t.Fatal(err)
			}
			id := sess.SessionId
			want := sessionv1.SessionStatus_SESSION_STATUS_QUEUED
			if how == "preparing" {
				want = sessionv1.SessionStatus_SESSION_STATUS_PREPARING
			}
			waitFor(t, want.String(), func() bool { return statusOf(t, n, id) == want })
			if _, err := n.sessions.SendWithID(ctx, testClient, id, "say two", nil, "m2", 1); err != nil {
				t.Fatal(err)
			}
			n.Close()

			p = &startTrouble{}
			n = openAt(t, dir, DefaultLimits(), p)
			defer n.Close()
			if err := n.sessions.Recover(); err != nil {
				t.Fatal(err)
			}
			if again, err := n.sessions.Start(ctx, testClient, req); err != nil || again.SessionId != id {
				t.Fatalf("the start retried: %v %v", again.GetSessionId(), err)
			}
			if _, err := n.sessions.SendWithID(ctx, testClient, id, "say two", nil, "m2", 1); err != nil {
				t.Fatal(err)
			}
			var said, users []string
			defer func() {
				if t.Failed() {
					n.sessions.Stream(ctx, testClient, &sessionv1.StreamEventsRequest{SessionId: id}, func(e *sessionv1.SessionEvent) error {
						t.Log(e.String())
						return nil
					})
				}
			}()
			waitFor(t, "the turn to run after the restart", func() bool {
				said, users = nil, nil
				err := n.sessions.Stream(ctx, testClient, &sessionv1.StreamEventsRequest{SessionId: id}, func(e *sessionv1.SessionEvent) error {
					if m := e.GetAgentMessage(); m != nil {
						said = append(said, m.Text)
					}
					if u := e.GetUserMessage(); u != nil {
						users = append(users, u.Text)
					}
					return nil
				})
				return err == nil && statusOf(t, n, id) == idle && len(said) > 0
			})
			if got := strings.Join(said, ","); got != "one,two" {
				t.Fatalf("the agent said %q, users %q", got, users)
			}
			if got := strings.Join(users, "|"); got != "say one\n\nsay two" { // one prompt, as before the agent started
				t.Fatalf("user messages %q", got)
			}
			if got := p.count(); got != 1 {
				t.Fatalf("%d starts after the restart", got)
			}
		})
	}
}

// A message that waited for the turn under way when aided restarted is
// not delivered, as when that turn fails: the session says so, and a
// resend of it is taken (工单 #239 S-02).
func TestS02MessageDuringTurnResendableAfterRestart(t *testing.T) {
	dir := t.TempDir()
	n := openAt(t, dir, DefaultLimits(), noSteer{})
	if err := n.st.PutProject(Project{ID: "demo", Path: testRepo(t), DefaultBaseRef: "HEAD"}); err != nil {
		t.Fatal(err)
	}
	ctx := context.Background()
	sess, err := n.sessions.Start(ctx, testClient, &sessionv1.StartSessionRequest{ProjectId: "demo", Agent: "fake", Prompt: "hang"})
	if err != nil {
		t.Fatal(err)
	}
	id := sess.SessionId
	waitFor(t, "a running turn", func() bool { return statusOf(t, n, id) == sessionv1.SessionStatus_SESSION_STATUS_RUNNING })
	if _, err := n.sessions.SendWithID(ctx, testClient, id, "say two", nil, "m2", 1); err != nil {
		t.Fatal(err)
	}
	n.Close()

	n = openAt(t, dir, DefaultLimits(), noSteer{})
	defer n.Close()
	if err := n.sessions.Recover(); err != nil {
		t.Fatal(err)
	}
	if _, err := n.sessions.SendWithID(ctx, testClient, id, "say two", nil, "m2", 1); err != nil {
		t.Fatal(err)
	}
	var said []string
	notice := false
	waitFor(t, "the resent message's turn", func() bool {
		said, notice = nil, false
		n.sessions.Stream(ctx, testClient, &sessionv1.StreamEventsRequest{SessionId: id}, func(e *sessionv1.SessionEvent) error {
			if m := e.GetAgentMessage(); m != nil {
				said = append(said, m.Text)
			}
			if strings.Contains(e.GetError().GetMessage(), "not delivered because aided restarted") {
				notice = true
			}
			return nil
		})
		return statusOf(t, n, id) == idle && len(said) > 0
	})
	if strings.Join(said, ",") != "two" || !notice {
		t.Fatalf("said %q, notice %v", said, notice)
	}
}

// A message that started a turn's retry after a rate limit, taken while
// the retry waited to start, is not lost when aided restarts before the
// retry ran: the session says so, and a resend of it is taken (工单 #239
// S-02, the same gap for a restarted turn).
func TestS02MessageJoiningARetryResendableAfterRestart(t *testing.T) {
	dir := t.TempDir()
	lim := retryLimits(time.Hour)
	n := openAt(t, dir, lim, &recorder{})
	var low atomic.Bool
	n.sessions.memoryLow = func() (bool, string) { return low.Load(), "test" }
	if err := n.st.PutProject(Project{ID: "demo", Path: testRepo(t), DefaultBaseRef: "HEAD"}); err != nil {
		t.Fatal(err)
	}
	ctx := context.Background()
	sess, err := n.sessions.Start(ctx, testClient, &sessionv1.StartSessionRequest{ProjectId: "demo", Agent: "fake", Prompt: "fail-times 1 " + capacity})
	if err != nil {
		t.Fatal(err)
	}
	id := sess.SessionId
	n.sessions.mu.Lock()
	l := n.sessions.live[id]
	n.sessions.mu.Unlock()
	waitFor(t, "a turn waiting to retry", func() bool {
		l.mu.Lock()
		defer l.mu.Unlock()
		return l.retryTimer != nil
	})
	low.Store(true) // the retry waits queued
	if _, err := n.sessions.SendWithID(ctx, testClient, id, "say two", nil, "m2", 1); err != nil {
		t.Fatal(err)
	}
	waitFor(t, "the retry queued", func() bool { return statusOf(t, n, id) == sessionv1.SessionStatus_SESSION_STATUS_QUEUED })
	n.Close()

	n = openAt(t, dir, lim, &recorder{})
	defer n.Close()
	if err := n.sessions.Recover(); err != nil {
		t.Fatal(err)
	}
	if _, err := n.sessions.SendWithID(ctx, testClient, id, "say two", nil, "m2", 1); err != nil {
		t.Fatal(err)
	}
	var said []string
	notice := false
	waitFor(t, "the resent message's turn", func() bool {
		said, notice = nil, false
		n.sessions.Stream(ctx, testClient, &sessionv1.StreamEventsRequest{SessionId: id}, func(e *sessionv1.SessionEvent) error {
			if m := e.GetAgentMessage(); m != nil {
				said = append(said, m.Text)
			}
			if strings.Contains(e.GetError().GetMessage(), "not delivered because aided restarted") {
				notice = true
			}
			return nil
		})
		return statusOf(t, n, id) == idle && len(said) > 0
	})
	if strings.Join(said, ",") != "two" || !notice {
		t.Fatalf("said %q, notice %v", said, notice)
	}
}

// If aided stops or crashes after Workspace.Create creates the worktree and
// branch on disk but before l.row.Branch is persisted to SQLite, Recover must
// clean the stale unrecorded worktree/branch and start cleanly instead of
// failing with "file exists" (工单 #253).
func TestS02RecoverCleansStaleUnrecordedWorktree(t *testing.T) {
	dir := t.TempDir()
	repo := testRepo(t)
	n := openAt(t, dir, DefaultLimits(), &startTrouble{})
	n.sessions.memoryLow = func() (bool, string) { return true, "test" } // hold queued so branch stays empty
	if err := n.st.PutProject(Project{ID: "demo", Path: repo, DefaultBaseRef: "HEAD"}); err != nil {
		t.Fatal(err)
	}
	ctx := context.Background()
	sess, err := n.sessions.Start(ctx, testClient, &sessionv1.StartSessionRequest{ProjectId: "demo", Agent: "fake", Prompt: "say ok"})
	if err != nil {
		t.Fatal(err)
	}
	id := sess.SessionId
	waitFor(t, "queued", func() bool { return statusOf(t, n, id) == sessionv1.SessionStatus_SESSION_STATUS_QUEUED })
	// Simulate an interrupted PREPARING start: worktree + branch exist on disk
	// while SQLite still has Branch == "" and Worktree == "".
	if _, _, err := n.sessions.ws.Create(ctx, repo, "HEAD", id); err != nil {
		t.Fatal(err)
	}
	n.Close()

	n = openAt(t, dir, DefaultLimits(), &startTrouble{})
	defer n.Close()
	if err := n.sessions.Recover(); err != nil {
		t.Fatal(err)
	}
	var said []string
	waitFor(t, "turn after stale worktree cleanup", func() bool {
		said = nil
		_ = n.sessions.Stream(ctx, testClient, &sessionv1.StreamEventsRequest{SessionId: id}, func(e *sessionv1.SessionEvent) error {
			if m := e.GetAgentMessage(); m != nil {
				said = append(said, m.Text)
			}
			return nil
		})
		return statusOf(t, n, id) == idle && len(said) > 0
	})
	if got := strings.Join(said, ","); got != "ok" {
		t.Fatalf("agent said %q, want ok", got)
	}
}
