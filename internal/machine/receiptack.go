package machine

import (
	"context"
	"slices"
	"sync"
	"time"

	"google.golang.org/protobuf/proto"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/pkg/identity"
)

// A finished turn its personal agent already reported to the owner is no
// new result for the owner to open (工单 #285).
//
// A turn an agent asked for ends with a receipt to that agent's inbox
// (news.go). A personal agent (Muse) takes it, reads the result, tells its
// owner in their conversation, and acknowledges it handled (message_ack);
// the owner's apps still showed the turn as a new result not opened, so
// the owner saw the same result twice and opened it once more by hand to
// clear it. Now the machine asks the post office what became of such
// receipts, and once the agent that asked for the turn acknowledged its
// receipt handled, the turn counts as seen (Session.seen.turns), on every
// device, as if opened, and the receipt says so (STATE_HANDLED).
//
// Only that: a receipt waiting, taken (listed, not yet acknowledged), held
// for the owner or refused changes nothing, nor one to an agent that did
// not ask for the turn (a session's creator, written to as well), nor one
// to an agent that is not a personal one (a coding agent on a machine,
// Aide's own command line), nor a failed or interrupted turn (which is not
// a new result but a failure). A turn the owner asked for has no receipt
// and is left to the owner. A link point the post office can tell: the
// agent having fetched the result is not the owner told of it, its
// acknowledgement after handling it is (docs/agent-messages.md).
//
// A DSH session an agent dispatched is archived on that acknowledgement
// (工单 #317, dshtidy.go), so its receipt is asked after also when the owner
// saw the turn first, and when the turn was interrupted.

var (
	// receiptAckGap: how often the post office is asked after a receipt in
	// its first 10 minutes, when an agent at work acknowledges it; then
	// every minute for the hour, then every receiptAckSlowest. One call
	// asks after every receipt due.
	receiptAckGap     = 10 * time.Second
	receiptAckSlowest = 5 * time.Minute
	// receiptAckFor: how long a receipt is asked after before it is let be
	// (the owner opens the session, as before).
	receiptAckFor = 72 * time.Hour
)

// receiptAcks are the sessions whose last receipt may yet be acknowledged.
type receiptAcks struct {
	mu   sync.Mutex
	wait map[string]*ackWait
	// states asks the post office what became of messages (Machine.
	// messageStates); tests stand in for it.
	states func(ctx context.Context, ids []string) (map[string]string, error)
}

type ackWait struct {
	since, next time.Time
}

// awaitReceiptAck: session id's turn ended with receipt note; it is asked
// after while its asker may acknowledge it.
func (n *Machine) awaitReceiptAck(id string, note *receiptMeta) {
	if note == nil || !slices.ContainsFunc(note.To, func(t receiptTo) bool { return t.Asker }) {
		return
	}
	n.acks.add(id, time.Now())
}

func (a *receiptAcks) add(id string, now time.Time) {
	a.mu.Lock()
	defer a.mu.Unlock()
	if a.wait == nil {
		a.wait = map[string]*ackWait{}
	}
	a.wait[id] = &ackWait{since: now, next: now}
}

// awaitUnseenReceipts asks again after the receipts of sessions with a
// result not opened, or to be archived once it is read back, after a restart.
func (n *Machine) awaitUnseenReceipts() {
	now := time.Now()
	n.sessions.mu.Lock()
	ls := make([]*live, 0, len(n.sessions.live))
	for _, l := range n.sessions.live {
		ls = append(ls, l)
	}
	n.sessions.mu.Unlock()
	for _, l := range ls {
		l.mu.Lock()
		due := l.row.Progress.GetTurnCount() > l.row.Seen.GetTurns() || dshDispatched(l.row)
		l.mu.Unlock()
		if due {
			n.acks.add(l.id, now)
		}
	}
}

func (n *Machine) receiptAckWatch(ctx context.Context) {
	// Looked at more often than any receipt is due, so that a tick a little
	// early for one (the ticker's jitter) does not put it off a whole gap.
	t := time.NewTicker(receiptAckGap / 5)
	defer t.Stop()
	for {
		select {
		case <-ctx.Done():
			return
		case <-t.C:
			n.receiptAckTick(ctx, time.Now())
		}
	}
}

// ackAsk is a receipt message to ask after: its session and turn.
type ackAsk struct {
	session string
	turn    uint32
	// result: the turn ended with one, new to the owner until seen.
	result bool
}

// receiptAckTick asks the post office after the receipts due, and takes in
// those their asker acknowledged handled.
func (n *Machine) receiptAckTick(ctx context.Context, now time.Time) {
	n.acks.mu.Lock()
	var due []string
	for id, w := range n.acks.wait {
		if now.Sub(w.since) > receiptAckFor {
			delete(n.acks.wait, id)
		} else if !now.Before(w.next) {
			due = append(due, id)
		}
	}
	n.acks.mu.Unlock()
	if len(due) == 0 {
		return
	}
	asks := map[string]ackAsk{}
	var done []string
	for _, id := range due {
		msgs, ask, keep := n.receiptToAsk(id)
		if !keep {
			done = append(done, id)
			continue
		}
		for _, m := range msgs {
			asks[m] = ask
		}
	}
	n.acks.forget(done...)
	if len(asks) == 0 {
		n.acks.later(now, due...)
		return
	}
	states := n.acks.states
	if states == nil {
		states = n.messageStates
	}
	ids := make([]string, 0, len(asks))
	for m := range asks {
		ids = append(ids, m)
	}
	slices.Sort(ids)
	got := map[string]string{}
	for chunk := range slices.Chunk(ids, 100) {
		st, err := states(ctx, chunk)
		if err != nil {
			n.log.Debug("receipts' acknowledgements not read", "err", err)
			n.acks.later(now, due...)
			return
		}
		for k, v := range st {
			got[k] = v
		}
	}
	for _, m := range ids {
		a := asks[m]
		switch got[m] {
		case "handled":
			n.sessions.receiptDelivered(a.session, m, sessionv1.ReceiptRecipient_STATE_HANDLED, "", "", "")
			if a.result && n.sessions.seenThrough(a.session, a.turn) {
				n.log.Info("a finished turn counts as seen: the personal agent that asked for it acknowledged its receipt handled", "session", a.session, "turn", a.turn)
			}
			n.acks.forget(a.session)
		case "refused", "expired", "unknown":
			// The agent won't report it, or the post office forgot it:
			// the owner opens it, as before.
			n.acks.forget(a.session)
		}
	}
	n.acks.later(now, due...)
}

// forget lets sessions be.
func (a *receiptAcks) forget(ids ...string) {
	a.mu.Lock()
	defer a.mu.Unlock()
	for _, id := range ids {
		delete(a.wait, id)
	}
}

// later puts off asking after the sessions still waited on: the longer
// one has waited, the less often it is asked after.
func (a *receiptAcks) later(now time.Time, ids ...string) {
	a.mu.Lock()
	defer a.mu.Unlock()
	for _, id := range ids {
		w := a.wait[id]
		if w == nil {
			continue
		}
		gap := receiptAckGap
		switch age := now.Sub(w.since); {
		case age > time.Hour:
			gap = receiptAckSlowest
		case age > 10*time.Minute:
			gap = time.Minute
		}
		w.next = now.Add(gap)
	}
}

// receiptToAsk is what to ask after for session id: its last receipt's
// messages to the personal agent that asked for its turn, delivered and
// not yet acknowledged, and what they are of; keep is false once there is
// nothing to wait for (the owner saw the turn, but for a session to be
// archived on it; the session is archived or gone, the turn failed, or no
// such agent is written to).
func (n *Machine) receiptToAsk(id string) (msgs []string, ask ackAsk, keep bool) {
	s := n.sessions
	s.mu.Lock()
	l := s.live[id]
	s.mu.Unlock()
	if l == nil {
		return nil, ask, false
	}
	l.mu.Lock()
	seen, done := l.row.Seen.GetTurns(), l.row.Progress.GetTurnCount()
	l.mu.Unlock()
	var r *receiptMeta
	s.editMeta(id, func(m *sessionMeta) bool {
		if m.Receipt != nil {
			c := *m.Receipt
			c.To = slices.Clone(m.Receipt.To)
			r = &c
		}
		return false
	})
	if r == nil || r.Turn > done {
		return nil, ask, false
	}
	ask = ackAsk{id, r.Turn, r.Kind == "turn_done" || r.Kind == "turn_unfinished"}
	l.mu.Lock()
	tidy := l.awaitsReadBack(r)
	l.mu.Unlock()
	if !tidy && (r.Turn <= seen || !ask.result) {
		return nil, ask, false
	}
	personal := map[string]bool{}
	for _, g := range n.Local().Grants() {
		personal[g.ClientId] = identity.IsPersonalAgent(g.ClientLabel, g.ClientCategory)
	}
	waiting := false
	for _, t := range r.To {
		if !t.Asker || !personal[t.Inbox] {
			continue
		}
		switch t.State {
		case sessionv1.ReceiptRecipient_STATE_SENT:
			msgs = append(msgs, t.MessageID)
		case sessionv1.ReceiptRecipient_STATE_WAITING:
			waiting = true
		}
	}
	return msgs, ask, len(msgs) > 0 || waiting
}

// seenThrough counts session id's finished turns up to turn as seen by
// the owner (Session.seen), unless they are already or the session is
// archived; whether it changed anything. Not activity (MarkSeen).
func (s *Sessions) seenThrough(id string, turn uint32) bool {
	s.mu.Lock()
	l := s.live[id]
	s.mu.Unlock()
	if l == nil {
		return false
	}
	changed := false
	_, _, err := s.changeRow(l, true, func(r *sessionRow) bool {
		if r.Status == sessionv1.SessionStatus_SESSION_STATUS_ARCHIVED || turn > r.Progress.GetTurnCount() || r.Seen.GetTurns() >= turn {
			return false
		}
		seen := &sessionv1.SessionSeen{}
		if r.Seen != nil {
			seen = proto.Clone(r.Seen).(*sessionv1.SessionSeen)
		}
		seen.Turns = turn
		r.Seen, changed = seen, true
		return true
	})
	return err == nil && changed
}
