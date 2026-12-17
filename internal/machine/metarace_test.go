package machine

import (
	"fmt"
	"sync"
	"testing"
	"time"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

// 工单 #297 #2: a session's metadata changed from several goroutines at
// once (receipts delivered one by one) is stored as it ends up, every
// change in it: no data race, and no older copy stored after a newer one.
func TestSessionMetaConcurrentEdits(t *testing.T) {
	h := newHarness(t, Limits{})
	id := h.start("say hi")
	h.wait(id, idle)
	// The turn's own receipt is noted after the session goes idle, slower on
	// some systems: wait for it, so it does not land over a round's.
	for deadline := time.Now().Add(15 * time.Second); h.s.loadSessionMeta(id).Receipt == nil; time.Sleep(10 * time.Millisecond) {
		if time.Now().After(deadline) {
			t.Fatal("the turn's own receipt was never noted")
		}
	}
	const n = 40
	for round := 0; round < 5; round++ {
		r := &receiptMeta{Turn: uint32(round + 1), Kind: "turn_done"}
		for i := 0; i < n; i++ {
			r.To = append(r.To, receiptTo{Inbox: fmt.Sprintf("c_%d", i), State: sessionv1.ReceiptRecipient_STATE_WAITING, MessageID: fmt.Sprintf("msg_%d_%d", round, i)})
		}
		h.s.noteReceipt(id, r)
		var wg sync.WaitGroup
		for i := 0; i < n; i++ {
			wg.Add(1)
			go func() {
				defer wg.Done()
				h.s.receiptDelivered(id, fmt.Sprintf("msg_%d_%d", round, i), sessionv1.ReceiptRecipient_STATE_HANDLED, "", "", "")
			}()
			wg.Add(1)
			go func() { // read meanwhile, as the apps do
				defer wg.Done()
				if _, err := h.s.Get(h.p, id); err != nil {
					t.Error(err)
				}
				h.s.List(h.p, &sessionv1.ListSessionsRequest{})
			}()
		}
		wg.Wait()
		m := h.s.loadSessionMeta(id)
		if m.Receipt == nil || len(m.Receipt.To) != n {
			t.Fatalf("round %d: stored receipt %+v", round, m.Receipt)
		}
		for _, to := range m.Receipt.To {
			if to.State != sessionv1.ReceiptRecipient_STATE_HANDLED {
				t.Fatalf("round %d: stored %s as %v, an older copy over a newer one", round, to.Inbox, to.State)
			}
		}
	}
}
