package machine

import (
	"context"
	"testing"
	"time"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

// A follow stream that finds a session live as it is being archived, and
// subscribes after the archive's status went out, ends with what is stored
// (its archived status last): it does not wait on a session that sends
// nothing more until its client gives up (工单 #239 S-L07).
func TestSL07FollowOfAJustArchivedSessionEnds(t *testing.T) {
	h := newHarness(t, DefaultLimits())
	id := h.start("say one")
	h.wait(id, idle)
	h.s.mu.Lock()
	l := h.s.live[id]
	h.s.mu.Unlock()
	if _, err := h.s.Archive(context.Background(), h.p, id); err != nil {
		t.Fatal(err)
	}
	// As the stream found it: live, before the archive retired it.
	h.s.mu.Lock()
	h.s.live[id] = l
	h.s.mu.Unlock()
	ctx, cancel := context.WithTimeout(context.Background(), 20*time.Second)
	defer cancel()
	var last sessionv1.SessionStatus
	done := make(chan error, 1)
	go func() {
		done <- h.s.Stream(ctx, h.p, &sessionv1.StreamEventsRequest{SessionId: id, Follow: true}, func(e *sessionv1.SessionEvent) error {
			if st := e.GetStatus(); st != nil {
				last = st.Status
			}
			return nil
		})
	}()
	waitFor(t, "the stream to look the session up", func() bool {
		select {
		case err := <-done:
			done <- err
			return true
		default:
		}
		l.mu.Lock()
		defer l.mu.Unlock()
		return len(l.subs) > 0
	})
	h.s.mu.Lock()
	delete(h.s.live, id)
	h.s.mu.Unlock()
	select {
	case err := <-done:
		if err != nil || last != sessionv1.SessionStatus_SESSION_STATUS_ARCHIVED {
			t.Fatalf("stream ended with %v, last status %v", err, last)
		}
	case <-time.After(3 * time.Second):
		t.Fatal("the stream waits on an archived session")
	}
}
