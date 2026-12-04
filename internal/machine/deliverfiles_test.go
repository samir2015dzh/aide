package machine

import (
	"context"
	"os"
	"testing"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

// An agent's message the session does not take keeps none of its files,
// as a message sent by a client does not (工单 #239 S-L08).
func TestSL08UntakenDeliveryKeepsNoFiles(t *testing.T) {
	h := newHarness(t, DefaultLimits())
	id := h.start("say one")
	h.wait(id, idle)
	h.s.mu.Lock()
	l := h.s.live[id]
	h.s.mu.Unlock()
	rolled := make(chan struct{})
	l.mu.Lock()
	l.rollback = rolled // a rollback under way: the message waits for it
	l.mu.Unlock()
	defer func() {
		l.mu.Lock()
		l.rollback = nil
		l.mu.Unlock()
		close(rolled)
	}()
	ctx, cancel := context.WithCancel(context.Background())
	cancel() // its caller gives up
	_, _, err := h.s.Deliver(ctx, h.p, id, "", "see", &sessionv1.MessageReceived{MessageId: "msg_1", Text: "see"},
		[]*sessionv1.Attachment{{Name: "pic.png", Data: pngBytes(t)}}, false)
	if err == nil {
		t.Fatal("delivered")
	}
	ents, _ := os.ReadDir(h.s.attachmentsDir(id))
	if len(ents) != 0 {
		t.Fatalf("an untaken message left %d attachment(s)", len(ents))
	}
}
