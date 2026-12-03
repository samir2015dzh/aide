package machine

import (
	"context"
	"strings"
	"testing"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

// A fork waiting to start when aided restarts starts after the restart as
// a fork still: its agent is told what it branches from, as it would have
// been (工单 #239 S-02, the same gap for what a start is told besides its
// prompt).
func TestS02ForkWaitingToStartOutlastsRestart(t *testing.T) {
	dir := t.TempDir()
	n := openAt(t, dir, DefaultLimits(), &recorder{})
	if err := n.st.PutProject(Project{ID: "demo", Path: testRepo(t), DefaultBaseRef: "HEAD"}); err != nil {
		t.Fatal(err)
	}
	ctx := context.Background()
	sess, err := n.sessions.Start(ctx, testClient, &sessionv1.StartSessionRequest{ProjectId: "demo", Agent: "fake", Prompt: "say one"})
	if err != nil {
		t.Fatal(err)
	}
	src := sess.SessionId
	waitFor(t, "an idle session", func() bool { return statusOf(t, n, src) == idle })
	n.sessions.memoryLow = func() (bool, string) { return true, "test" } // the fork waits queued
	fs, err := n.sessions.Fork(ctx, testClient, &sessionv1.ForkSessionRequest{SessionId: src, Turn: 1, Prompt: "say forked"})
	if err != nil {
		t.Fatal(err)
	}
	id := fs.SessionId
	n.Close()

	rec := &recorder{}
	n = openAt(t, dir, DefaultLimits(), rec)
	defer n.Close()
	if err := n.sessions.Recover(); err != nil {
		t.Fatal(err)
	}
	waitFor(t, "the fork's first turn", func() bool { return statusOf(t, n, id) == idle && rec.count() > 0 })
	if p := rec.spec(0).Prompt; !strings.Contains(p, "a fork of session "+src) || !strings.HasSuffix(p, "say forked") {
		t.Fatalf("the fork's agent was given %q", p)
	}
}
