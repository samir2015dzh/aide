package machine

import (
	"context"
	"strings"
	"testing"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

// A message for information only, waiting for the next turn, outlasts a
// restart of aided: the next turn after it still takes it (工单 #239 S-02,
// the same gap for fyi messages).
func TestS02InformationWaitingOutlastsRestart(t *testing.T) {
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
	id := sess.SessionId
	waitFor(t, "an idle session", func() bool { return statusOf(t, n, id) == idle })
	if _, d, err := n.sessions.Deliver(ctx, testClient, id, "", "say noted", &sessionv1.MessageReceived{MessageId: "msg_1", Text: "say noted"}, nil, true); err != nil || d != "queued" {
		t.Fatalf("fyi: %q %v", d, err)
	}
	n.Close()

	n = openAt(t, dir, DefaultLimits(), &recorder{})
	defer n.Close()
	if err := n.sessions.Recover(); err != nil {
		t.Fatal(err)
	}
	if _, err := n.sessions.Send(ctx, testClient, id, "say done", nil); err != nil {
		t.Fatal(err)
	}
	var said []string
	waitFor(t, "the next turn", func() bool {
		said = nil
		n.sessions.Stream(ctx, testClient, &sessionv1.StreamEventsRequest{SessionId: id}, func(e *sessionv1.SessionEvent) error {
			if m := e.GetAgentMessage(); m != nil {
				said = append(said, m.Text)
			}
			return nil
		})
		return statusOf(t, n, id) == idle && len(said) > 1
	})
	if got := strings.Join(said, ","); got != "one,noted,done" {
		t.Fatalf("the agent said %q", got)
	}
	if err := n.sessions.Delete(ctx, &Principal{Kind: PrincipalOwner}, id); err != nil {
		t.Fatal(err)
	}
	if b, _ := n.st.Get(fyiKey(id)); b != nil {
		t.Fatalf("kept after the delete: %q", b)
	}
}
