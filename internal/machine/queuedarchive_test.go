package machine

import (
	"context"
	"errors"
	"testing"
)

// A message taken for a new agent process is queued at once: an Archive
// that comes before its turn starts finds a turn in progress, and does not
// drop the message its sender was told was taken (工单 #239 S-L03).
func TestSL03ArchiveAsAMessageIsQueuedKeepsIt(t *testing.T) {
	h := newHarness(t, DefaultLimits())
	id := h.start("say one")
	h.wait(id, idle)
	h.stopProcess(id) // the next message starts a new agent process
	archived := errors.New("no archive")
	h.s.queued = func() {
		_, archived = h.s.Archive(context.Background(), h.p, id)
	}
	h.send(id, "say two")
	h.s.queued = nil
	if archived == nil {
		t.Fatalf("archived with the message it had just taken queued:\n%s", h.dump(id))
	}
	h.wait(id, idle)
	if tc := h.lastTurn(id); tc.Turn != 2 {
		t.Fatalf("the message's turn did not run:\n%s", h.dump(id))
	}
}
