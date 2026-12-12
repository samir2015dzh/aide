package machine

import (
	"errors"
	"sort"
	"strings"
	"sync"
	"time"

	"google.golang.org/protobuf/proto"

	inboxv1 "github.com/samir2015dzh/aide/gen/go/aide/inbox/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

// The news outbox (工单 #273): a session's news is kept in the machine's
// store from when it is written until the post office has it, so a
// receipt written while the machine is offline, or the post office can't
// be reached, goes out once it can, after a restart too. The post office
// keeps it in the agent's inbox from then until the agent takes it
// (30 days at most); it keeps one message id once, so sending again what
// it may have had already never doubles it.

const (
	newsOutboxPrefix = "news_outbox/"
	// newsOutboxKept: news older than this is not sent any more.
	newsOutboxKept = 7 * 24 * time.Hour
	// newsOutboxMax: at most this many wait; the oldest goes first.
	newsOutboxMax = 500
)

// newsOutbox is what of the outbox is being sent now, so that one message
// is handed over by one call at a time, and the news work under way, which
// the machine waits for as it closes.
type newsOutbox struct {
	mu      sync.Mutex
	sending map[string]bool
	closed  bool
	work    sync.WaitGroup
	// send hands one message to the post office (n.sendMessage; a test's
	// own).
	send func(*inboxv1.Message) error
	// retry is how long a news waits before it is tried again, per try.
	retry func(attempt int) time.Duration
}

func (o *newsOutbox) claim(id string) bool {
	o.mu.Lock()
	defer o.mu.Unlock()
	if o.sending[id] {
		return false
	}
	if o.sending == nil {
		o.sending = map[string]bool{}
	}
	o.sending[id] = true
	return true
}

func (o *newsOutbox) release(id string) {
	o.mu.Lock()
	defer o.mu.Unlock()
	delete(o.sending, id)
}

// begin counts one piece of news work in; false once the machine closes.
func (o *newsOutbox) begin() bool {
	o.mu.Lock()
	defer o.mu.Unlock()
	if o.closed {
		return false
	}
	o.work.Add(1)
	return true
}

// close lets no new news work start and waits for what is under way.
func (o *newsOutbox) close() {
	o.mu.Lock()
	o.closed = true
	o.mu.Unlock()
	o.work.Wait()
}

func (n *Machine) newsSend(m *inboxv1.Message) error {
	if n.newsOut.send != nil {
		return n.newsOut.send(m)
	}
	return n.sendMessage(m)
}

// newsFatal: m can never be handed over as it is (its recipient is no
// contact of the owner's, has no inbox, or the owner's boundary stops it),
// so it is dropped, and the owner's audit log says so.
func newsFatal(err error) bool {
	var be *boundaryError
	return errors.Is(err, errNotContact) || errors.Is(err, errNoInbox) || errors.As(err, &be)
}

// sendNews keeps m in the outbox and hands it to the post office, trying
// three times; what is still not handed over then waits for the machine
// to connect again (sendWaitingNews).
func (n *Machine) sendNews(m *inboxv1.Message, session string) {
	n.keepNews(m)
	var err error
	for attempt := range 3 {
		var sent bool
		sent, err = n.trySendNews(m)
		if sent || err == nil {
			if sent {
				go n.sendWaitingNews()
			}
			return
		}
		if newsFatal(err) {
			return
		}
		n.log.Debug("session news not sent yet", "session", session, "to", m.GetTo().GetInbox(), "attempt", attempt, "err", err)
		d := time.Duration(5*(attempt+1)) * time.Second
		if n.newsOut.retry != nil {
			d = n.newsOut.retry(attempt)
		}
		select {
		case <-n.stopCh: // closing: it waits in the outbox for the next start
			return
		case <-time.After(d):
		}
	}
	n.log.Info("session news waits for the post office", "session", session, "to", m.GetTo().GetInbox(), "message", m.MessageId)
	// Kept with the session too (工单 #277): not lost, not there yet.
	n.newsDelivered(m, sessionv1.ReceiptRecipient_STATE_WAITING, "the post office can't be reached yet: "+err.Error(), "")
}

// trySendNews hands m over once: sent, it leaves the outbox; refused for
// good, it leaves it with a warning and an audit record. Not sent and no
// error: another call is sending it now.
func (n *Machine) trySendNews(m *inboxv1.Message) (bool, error) {
	if !n.newsOut.claim(m.MessageId) {
		return false, nil
	}
	defer n.newsOut.release(m.MessageId)
	err := n.newsSend(m)
	redirected := ""
	if errors.Is(err, errNotContact) {
		// Its agent connected again since (a client of its own per
		// connection): it goes where the agent is now (工单 #277).
		if redirected = n.redirect(m); redirected != "" {
			news := m.GetSessionNews()
			n.log.Info("session news goes to the agent's new connection", "session", news.GetSessionId(), "was", redirected, "to", m.GetTo().GetInbox())
			n.keepNews(m)
			err = n.newsSend(m)
		}
	}
	switch {
	case err == nil:
		n.dropNews(m.MessageId)
		n.newsDelivered(m, sessionv1.ReceiptRecipient_STATE_SENT, "", redirected)
		return true, nil
	case newsFatal(err):
		n.dropNews(m.MessageId)
		news := m.GetSessionNews()
		n.log.Warn("session news can't be sent: dropped", "session", news.GetSessionId(), "kind", news.GetKind(), "to", m.GetTo().GetInbox(), "err", err)
		n.audit.Log(AuditRecord{Kind: "session.news", Subject: m.GetTo().GetInbox(), Session: news.GetSessionId(), Action: news.GetKind(),
			Decision: "drop", Reason: err.Error()})
		n.newsDelivered(m, sessionv1.ReceiptRecipient_STATE_DROPPED, deliveryWhy(err), redirected)
	}
	return false, err
}

// deliveryWhy is why news can never be delivered, as the session shows it.
func deliveryWhy(err error) string {
	var be *boundaryError
	switch {
	case errors.Is(err, errNotContact):
		return "the agent is not among the owner's contacts any more (disconnected, or removed)"
	case errors.Is(err, errNoInbox):
		return "the agent has no inbox yet"
	case errors.As(err, &be):
		return "the owner's information boundary stops it: " + be.category
	}
	return err.Error()
}

func (n *Machine) keepNews(m *inboxv1.Message) {
	if n.st == nil {
		return
	}
	if err := n.st.SetProto(newsOutboxPrefix+m.MessageId, m); err != nil {
		n.log.Warn("keeping session news", "message", m.MessageId, "err", err)
	}
}

func (n *Machine) dropNews(id string) {
	if n.st == nil {
		return
	}
	if err := n.st.Delete(newsOutboxPrefix + id); err != nil {
		n.log.Warn("dropping sent session news", "message", id, "err", err)
	}
}

// waitingNews is the outbox, oldest first; news too old to send, and the
// oldest past newsOutboxMax, leave it.
func (n *Machine) waitingNews() []*inboxv1.Message {
	if n.st == nil {
		return nil
	}
	kv, err := n.st.WithPrefix(newsOutboxPrefix)
	if err != nil {
		n.log.Warn("reading the session news outbox", "err", err)
		return nil
	}
	var ms []*inboxv1.Message
	for k, v := range kv {
		m := &inboxv1.Message{}
		if proto.Unmarshal(v, m) != nil {
			n.st.Delete(k)
			continue
		}
		if time.Since(m.GetSentAt().AsTime()) > newsOutboxKept {
			n.st.Delete(k)
			n.newsExpired(m, "not delivered in 7 days")
			continue
		}
		ms = append(ms, m)
	}
	sort.Slice(ms, func(i, j int) bool { return ms[i].MessageId < ms[j].MessageId }) // ULIDs: by time
	for len(ms) > newsOutboxMax {
		n.st.Delete(newsOutboxPrefix + ms[0].MessageId)
		n.newsExpired(ms[0], "more than 500 waited")
		ms = ms[1:]
	}
	return ms
}

// sendWaitingNews hands the post office the news that waited for it,
// oldest first, until one can't be handed over for now.
func (n *Machine) sendWaitingNews() {
	if !n.newsOut.begin() {
		return
	}
	defer n.newsOut.work.Done()
	for _, m := range n.waitingNews() {
		if _, err := n.trySendNews(m); err != nil && !newsFatal(err) {
			if !strings.Contains(err.Error(), "context") {
				n.log.Debug("session news still waits", "message", m.MessageId, "err", err)
			}
			return
		}
	}
}

// newsExpired: m waited too long, or among too many, and is dropped; said
// in the log, the audit log and its session (工单 #277), never silently.
func (n *Machine) newsExpired(m *inboxv1.Message, why string) {
	news := m.GetSessionNews()
	n.log.Warn("session news dropped from the outbox", "session", news.GetSessionId(), "kind", news.GetKind(), "to", m.GetTo().GetInbox(), "why", why)
	n.audit.Log(AuditRecord{Kind: "session.news", Subject: m.GetTo().GetInbox(), Session: news.GetSessionId(), Action: news.GetKind(),
		Decision: "drop", Reason: why})
	n.newsDelivered(m, sessionv1.ReceiptRecipient_STATE_DROPPED, why, "")
}
