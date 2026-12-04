package machine

import (
	"context"
	"log/slog"
	"strings"
	"sync"
	"testing"
	"time"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/provider"
)

// stallLog holds the goroutine that logs msg until released, saying when
// one is held (a log write that blocks, as on a stalled disk).
type stallLog struct {
	slog.Handler
	msg     string
	once    sync.Once
	held    chan struct{}
	release chan struct{}
}

func (h *stallLog) Handle(ctx context.Context, r slog.Record) error {
	if r.Message == h.msg {
		h.once.Do(func() {
			close(h.held)
			<-h.release
		})
	}
	return h.Handler.Handle(ctx, r)
}

func (h *stallLog) WithAttrs(as []slog.Attr) slog.Handler {
	return &stallLog{Handler: h.Handler.WithAttrs(as), msg: h.msg, held: h.held, release: h.release}
}

// An interrupt that comes as the start ends (its agent up, the session not
// running yet) stops the turn; it is not acknowledged and lost, left to
// stop the session's next start instead (工单 #239 S-05).
func TestS05InterruptAsTheStartEnds(t *testing.T) {
	stall := &stallLog{Handler: slog.Default().Handler(), msg: "agent started", held: make(chan struct{}), release: make(chan struct{})}
	n, err := Open(Config{DataDir: t.TempDir(), Providers: map[string]provider.Provider{"fake": &recorder{}}, Logger: slog.New(stall)})
	if err != nil {
		t.Fatal(err)
	}
	defer n.Close()
	ctx := context.Background()
	n.Discover(ctx)
	if err := n.st.PutProject(Project{ID: "demo", Path: testRepo(t), DefaultBaseRef: "HEAD"}); err != nil {
		t.Fatal(err)
	}
	sess, err := n.sessions.Start(ctx, testClient, &sessionv1.StartSessionRequest{ProjectId: "demo", Agent: "fake", Prompt: "hang"})
	if err != nil {
		t.Fatal(err)
	}
	id := sess.SessionId
	select {
	case <-stall.held:
	case <-time.After(15 * time.Second):
		t.Fatal("the agent did not start")
	}
	if st := statusOf(t, n, id); st != sessionv1.SessionStatus_SESSION_STATUS_PREPARING {
		t.Fatalf("status %v", st)
	}
	if _, err := n.sessions.Interrupt(ctx, testClient, id); err != nil {
		t.Fatal(err)
	}
	close(stall.release)
	last := func() *sessionv1.TurnCompleted {
		var tc *sessionv1.TurnCompleted
		n.sessions.Stream(ctx, testClient, &sessionv1.StreamEventsRequest{SessionId: id}, func(e *sessionv1.SessionEvent) error {
			if x := e.GetTurnCompleted(); x != nil {
				tc = x
			}
			return nil
		})
		return tc
	}
	waitFor(t, "the interrupted turn to end", func() bool { return statusOf(t, n, id) == idle && last() != nil })
	if tc := last(); tc.Failure.GetKind() != sessionv1.FailureKind_FAILURE_KIND_INTERRUPTED {
		t.Fatalf("turn: %v", tc)
	}
	if _, err := n.sessions.Send(ctx, testClient, id, "say two", nil); err != nil {
		t.Fatal(err)
	}
	waitFor(t, "the next turn", func() bool { return statusOf(t, n, id) == idle && last().GetTurn() == 2 })
	if tc := last(); tc.IsError || !strings.Contains(tc.Result, "two") {
		t.Fatalf("next turn: %v", tc)
	}
}
