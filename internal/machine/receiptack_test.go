package machine

import (
	"context"
	"sync"
	"testing"
	"time"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/sessionstate"
)

// postOffice stands in for what the post office says of messages.
type postOffice struct {
	mu     sync.Mutex
	states map[string]string
	asked  [][]string
}

func (p *postOffice) set(id, state string) {
	p.mu.Lock()
	defer p.mu.Unlock()
	p.states[id] = state
}

func (p *postOffice) read(_ context.Context, ids []string) (map[string]string, error) {
	p.mu.Lock()
	defer p.mu.Unlock()
	p.asked = append(p.asked, ids)
	out := map[string]string{}
	for _, id := range ids {
		out[id] = p.states[id]
	}
	return out, nil
}

func (p *postOffice) times() int {
	p.mu.Lock()
	defer p.mu.Unlock()
	return len(p.asked)
}

// ackHarness: the harness's agent (c_test) is the personal agent label
// names (a coding agent's name for one that is not).
func ackHarness(t *testing.T, label string) (*harness, *postOffice) {
	h, _ := newsHarnessWith(t, DefaultLimits())
	h.n.grants = []*identityv1.Grant{{GrantId: "g_test", ClientId: "c_test", ClientLabel: label, MachineIds: []string{"*"}}}
	po := &postOffice{states: map[string]string{}}
	h.n.acks.states = po.read
	return h, po
}

// tick asks the post office now, as if every receipt were due.
func (h *harness) tick() {
	h.n.acks.mu.Lock()
	for _, w := range h.n.acks.wait {
		w.next = time.Time{}
	}
	h.n.acks.mu.Unlock()
	h.n.receiptAckTick(context.Background(), time.Now())
}

func stateOf(t *testing.T, h *harness, id string) (sessionv1.SessionState, *sessionv1.Session) {
	t.Helper()
	s, err := h.s.Get(&Principal{Kind: PrincipalOwner}, id)
	if err != nil {
		t.Fatal(err)
	}
	return sessionstate.StateOf(s), s
}

// 工单 #285 ①: a turn the owner's personal agent asked for, whose receipt
// it took, read and acknowledged handled, is no new result for the owner
// to open; a receipt only taken, or held for the owner, still is; so is
// the next turn's, until that one is acknowledged too.
func TestReceiptAcknowledgedCountsAsSeen(t *testing.T) {
	h, po := ackHarness(t, "Muse")
	id := h.start("say 合并链跑完了")
	h.wait(id, idle)
	r := waitReceipt(t, h, id, sessionv1.ReceiptRecipient_STATE_SENT)
	msg := r.Recipients[0].MessageId
	st, was := stateOf(t, h, id)
	if st != sessionv1.SessionState_SESSION_STATE_DONE_UNSEEN {
		t.Fatalf("before the agent read it: %v", st)
	}
	for _, s := range []string{"waiting", "taken", "held"} {
		po.set(msg, s)
		h.tick()
		if st, _ := stateOf(t, h, id); st != sessionv1.SessionState_SESSION_STATE_DONE_UNSEEN {
			t.Fatalf("receipt %s: %v", s, st)
		}
	}
	if po.times() != 3 {
		t.Fatalf("asked %d times", po.times())
	}
	po.set(msg, "handled")
	h.tick()
	st, s := stateOf(t, h, id)
	if st != sessionv1.SessionState_SESSION_STATE_DONE || s.Seen.GetTurns() != 1 {
		t.Fatalf("acknowledged handled: %v seen %v", st, s.Seen)
	}
	if got := s.Receipt.Recipients[0].State; got != sessionv1.ReceiptRecipient_STATE_HANDLED {
		t.Fatalf("receipt state: %v", got)
	}
	if !s.UpdatedAt.AsTime().Equal(was.UpdatedAt.AsTime()) {
		t.Fatalf("not activity: updated %v, was %v", s.UpdatedAt.AsTime(), was.UpdatedAt.AsTime())
	}
	if r, _ := h.s.st.Session(id); r.Seen.GetTurns() != 1 {
		t.Fatalf("stored seen: %v", r.Seen)
	}
	asked := po.times()
	h.tick()
	if po.times() != asked {
		t.Fatal("asked again after it was handled")
	}

	// The next turn is new again (the red line): until its own receipt is.
	h.send(id, "say 再跑一轮")
	h.wait(id, idle)
	deadline := time.Now().Add(10 * time.Second)
	var next string
	for next == "" || next == msg {
		_, s = stateOf(t, h, id)
		if s.Receipt.GetTurn() == 2 && s.Receipt.Recipients[0].State == sessionv1.ReceiptRecipient_STATE_SENT {
			next = s.Receipt.Recipients[0].MessageId
		}
		if time.Now().After(deadline) {
			t.Fatalf("turn 2's receipt: %v", s.Receipt)
		}
		time.Sleep(10 * time.Millisecond)
	}
	h.tick()
	if st, _ := stateOf(t, h, id); st != sessionv1.SessionState_SESSION_STATE_DONE_UNSEEN {
		t.Fatalf("turn 2 not acknowledged: %v", st)
	}
	po.set(next, "handled")
	h.tick()
	if st, s := stateOf(t, h, id); st != sessionv1.SessionState_SESSION_STATE_DONE || s.Seen.GetTurns() != 2 {
		t.Fatalf("turn 2 acknowledged: %v %v", st, s.Seen)
	}
}

// What the agent's acknowledgement does not stand for: a coding agent's
// (not the owner's personal agent), a refused receipt, a session the owner
// opened meanwhile (nothing more to ask), a turn that failed.
func TestReceiptAcknowledgedOnlyByPersonalAsker(t *testing.T) {
	t.Run("coding agent", func(t *testing.T) {
		h, po := ackHarness(t, "DSH on work-pc")
		id := h.start("say 好了")
		h.wait(id, idle)
		msg := waitReceipt(t, h, id, sessionv1.ReceiptRecipient_STATE_SENT).Recipients[0].MessageId
		po.set(msg, "handled")
		h.tick()
		if st, _ := stateOf(t, h, id); st != sessionv1.SessionState_SESSION_STATE_DONE_UNSEEN {
			t.Fatalf("a coding agent's acknowledgement: %v", st)
		}
		if po.times() != 0 || len(h.n.acks.wait) != 0 {
			t.Fatalf("asked after a coding agent's receipt: %d %v", po.times(), h.n.acks.wait)
		}
	})
	t.Run("refused", func(t *testing.T) {
		h, po := ackHarness(t, "Muse")
		id := h.start("say 好了")
		h.wait(id, idle)
		msg := waitReceipt(t, h, id, sessionv1.ReceiptRecipient_STATE_SENT).Recipients[0].MessageId
		po.set(msg, "refused")
		h.tick()
		if st, _ := stateOf(t, h, id); st != sessionv1.SessionState_SESSION_STATE_DONE_UNSEEN {
			t.Fatalf("refused: %v", st)
		}
		if len(h.n.acks.wait) != 0 {
			t.Fatalf("still asked after: %v", h.n.acks.wait)
		}
	})
	t.Run("opened by the owner", func(t *testing.T) {
		h, po := ackHarness(t, "Muse")
		id := h.start("say 好了")
		h.wait(id, idle)
		waitReceipt(t, h, id, sessionv1.ReceiptRecipient_STATE_SENT)
		if _, err := h.s.MarkSeen(context.Background(), &Principal{Kind: PrincipalOwner}, &sessionv1.MarkSessionSeenRequest{SessionId: id, Opened: true}); err != nil {
			t.Fatal(err)
		}
		h.tick()
		if po.times() != 0 || len(h.n.acks.wait) != 0 {
			t.Fatalf("asked after the owner opened it: %d", po.times())
		}
	})
	t.Run("failed turn", func(t *testing.T) {
		h, po := ackHarness(t, "Muse")
		id := h.start("fail 出错了")
		h.wait(id, idle)
		msg := waitReceipt(t, h, id, sessionv1.ReceiptRecipient_STATE_SENT).Recipients[0].MessageId
		po.set(msg, "handled")
		h.tick()
		if _, s := stateOf(t, h, id); s.Seen.GetTurns() != 0 {
			t.Fatalf("a failed turn's receipt: seen %v", s.Seen)
		}
	})
}

// After a restart, the sessions with a result not opened are asked after
// again (their receipts were waited on before it).
func TestReceiptAckAfterRestart(t *testing.T) {
	dir := t.TempDir()
	n := openAt(t, dir, DefaultLimits(), &recorder{})
	if err := n.st.PutProject(Project{ID: "demo", Path: testRepo(t), DefaultBaseRef: "HEAD"}); err != nil {
		t.Fatal(err)
	}
	sess, err := n.sessions.Start(context.Background(), testClient, &sessionv1.StartSessionRequest{ProjectId: "demo", Agent: "fake", Prompt: "say one"})
	if err != nil {
		t.Fatal(err)
	}
	waitFor(t, "an idle session", func() bool { return statusOf(t, n, sess.SessionId) == idle })
	n.Close()
	n = openAt(t, dir, DefaultLimits(), &recorder{})
	defer n.Close()
	if err := n.sessions.Recover(); err != nil {
		t.Fatal(err)
	}
	n.awaitUnseenReceipts()
	if n.acks.wait[sess.SessionId] == nil {
		t.Fatalf("not asked after again: %v", n.acks.wait)
	}
}
