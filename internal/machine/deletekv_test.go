package machine

import (
	"context"
	"testing"
)

// Deleting a session removes what the store kept of its messages that
// waited for a turn of their own, as of its other per-session entries
// (工单 #239 S-L10).
func TestSL10DeleteForgetsWaitingMessages(t *testing.T) {
	h := newHarness(t, DefaultLimits())
	id := h.start("say one")
	h.wait(id, idle)
	h.s.mu.Lock()
	l := h.s.live[id]
	h.s.mu.Unlock()
	l.mu.Lock()
	l.asked = []message{{text: "from another agent", by: "c_other"}}
	h.s.saveAsked(l) // as Deliver stores one during a turn
	l.asked = nil
	h.s.saveAsked(l) // and its turn took it
	l.mu.Unlock()
	if b, _ := h.s.st.Get(askedKey(id)); b == nil {
		t.Fatal("nothing stored")
	}
	if err := h.s.Delete(context.Background(), &Principal{Kind: PrincipalOwner}, id); err != nil {
		t.Fatal(err)
	}
	if b, _ := h.s.st.Get(askedKey(id)); b != nil {
		t.Fatalf("kept after the delete: %q", b)
	}
}
