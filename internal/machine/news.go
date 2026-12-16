package machine

import (
	"cmp"
	"context"
	"errors"
	"fmt"
	"github.com/samir2015dzh/aide/internal/boundary"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"sync"
	"time"

	"github.com/oklog/ulid/v2"
	"google.golang.org/protobuf/types/known/timestamppb"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	inboxv1 "github.com/samir2015dzh/aide/gen/go/aide/inbox/v1"
	relayv1 "github.com/samir2015dzh/aide/gen/go/aide/relay/v1"
	"github.com/samir2015dzh/aide/gen/go/aide/relay/v1/relayv1connect"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/provider"
	"github.com/samir2015dzh/aide/pkg/identity"
	"github.com/samir2015dzh/aide/pkg/transport"
)

// The machine's inbox, and news for the agents that start sessions on it
// (docs/agent-messages.md §7.3): when a turn ends, asks a question or
// fails, the machine writes the agent that asked for it a message from the
// session, sealed to that agent's inbox, unless the agent follows the
// session at that moment and so has the news already.

// newsResultChars is how much of a turn's result its news carries.
const newsResultChars = 2000

func inboxKeyPath(dataDir string) string { return filepath.Join(dataDir, "keys", "inbox.key") }

// inboxKey is the machine's inbox private key, made on first use.
func (n *Machine) inboxKey() ([]byte, error) {
	path := inboxKeyPath(n.cfg.DataDir)
	b, err := os.ReadFile(path)
	if err == nil && len(b) == 32 {
		return b, nil
	}
	if err != nil && !errors.Is(err, os.ErrNotExist) {
		return nil, err
	}
	priv, _, err := identity.NewInboxKey()
	if err != nil {
		return nil, err
	}
	if err := os.MkdirAll(filepath.Dir(path), 0o700); err != nil {
		return nil, err
	}
	return priv, os.WriteFile(path, priv, 0o600)
}

func (n *Machine) messageService(conn *transport.RelayConn) (relayv1connect.MessageServiceClient, error) {
	hc, err := conn.Control()
	if err != nil {
		return nil, err
	}
	return relayv1connect.NewMessageServiceClient(hc, "http://relay", transport.ClientNoCompression), nil
}

// registerInbox tells the post office the machine's inbox key, each time
// the machine connects.
func (n *Machine) registerInbox(ctx context.Context, conn *transport.RelayConn) {
	priv, err := n.inboxKey()
	if err != nil {
		n.log.Warn("inbox key", "err", err)
		return
	}
	pub, err := identity.InboxPublicKey(priv)
	if err != nil {
		return
	}
	reg, err := identity.SignRegistration(n.key, n.OwnerID(), n.machineID, pub, "session")
	if err != nil {
		return
	}
	ms, err := n.messageService(conn)
	if err == nil {
		_, err = ms.Register(ctx, &relayv1.RegisterInboxRequest{Registration: reg})
	}
	if err != nil {
		n.log.Debug("registering the inbox", "err", err)
	}
}

// contactBook caches the owner's contacts for a minute.
type contactBook struct {
	mu   sync.Mutex
	at   time.Time
	list []*identityv1.Contact
	// woken are the names with a doorbell, by inbox (docs/agent-names.md §7.1).
	woken map[string][]string
	// boundary is the owner's information boundary as handed with them;
	// checker, compiled from checkerOf (held.go).
	boundary  *relayv1.Boundary
	checker   *boundary.Checker
	checkerOf *relayv1.Boundary
	// botDirs is the owner's bot-to-bot directional permission policy (#257).
	botDirs   *relayv1.BotDirections
	botDirPol *identityv1.BotDirectionPolicy
}

// keep remembers the owner's contacts as the post office gave them.
func (b *contactBook) keep(res *relayv1.ContactsResponse) {
	b.list, b.at, b.woken, b.boundary, b.botDirs = res.Contacts, time.Now(), map[string][]string{}, res.Boundary, res.BotDirections
	b.botDirPol = nil
	for _, w := range res.Woken {
		b.woken[w.Inbox] = w.Names
	}
}

// botDirectionAllowed reports whether fromBotKey -> toBotKey is enabled under
// the owner's latest BotDirectionPolicy (#257). Default is allow all.
func (n *Machine) botDirectionAllowed(fromBotKey, toBotKey string) bool {
	n.contacts.mu.Lock()
	defer n.contacts.mu.Unlock()
	if n.contacts.botDirPol == nil && n.contacts.botDirs != nil && n.trust != nil {
		if pol, err := n.trust.VerifyBotDirections(n.contacts.botDirs.Policy, n.contacts.botDirs.DeviceCert); err == nil {
			n.contacts.botDirPol = pol
		}
	}
	return identity.IsBotDirectionAllowed(n.contacts.botDirPol, fromBotKey, toBotKey)
}

// isWoken reports whether a message to an address rings a doorbell: its
// own, or its agent's, which wakes it for every name without one.
func (n *Machine) isWoken(a *inboxv1.Address) bool {
	n.contacts.mu.Lock()
	defer n.contacts.mu.Unlock()
	woken := n.contacts.woken[a.GetInbox()]
	return slices.Contains(woken, a.GetSession()) || slices.Contains(woken, "")
}

// Why a message could not be handed to the post office, for what the owner
// is told (deliveryFailure): the error itself goes to the log.
var (
	errNotContact   = errors.New("not a contact")
	errNoInbox      = errors.New("no inbox")
	errNotConnected = errors.New("not connected")
)

// contact finds an inbox among the owner's contacts and checks it.
func (n *Machine) contact(ctx context.Context, ms relayv1connect.MessageServiceClient, inbox string) (*identity.ContactInfo, error) {
	n.contacts.mu.Lock()
	defer n.contacts.mu.Unlock()
	find := func() *identity.ContactInfo {
		for _, c := range n.contacts.list {
			if info, err := n.trust.VerifyContact(c); err == nil && info.Inbox == inbox {
				return info
			}
		}
		return nil
	}
	if info := find(); info != nil && info.InboxKey != nil && time.Since(n.contacts.at) < time.Minute {
		return info, nil
	}
	res, err := ms.Contacts(ctx, &relayv1.ContactsRequest{})
	if err != nil {
		return nil, err
	}
	n.contacts.keep(res)
	info := find()
	if info == nil {
		return nil, fmt.Errorf("%s is not among the owner's contacts: %w", inbox, errNotContact)
	}
	if info.InboxKey == nil {
		return nil, fmt.Errorf("%s has no inbox yet: %w", inbox, errNoInbox)
	}
	return info, nil
}

// sessionNews writes the agent that asked for a turn how it went, and the
// session's creator when that's someone else, for the events the owner's
// iPhone hears of too. A turn's end is its receipt (工单 #273): it goes to
// their inboxes even while they follow the session, kept here until the
// post office has it (newsOutbox); a question is not written to one that
// follows the session, which has it already. oc is the check of the
// session's expected outputs at that end (工单 #274), nil for none.
//
// An agent that connected again since is written where it is now; a turn
// that ended with its work not done is a receipt of its own kind, and the
// session keeps why; work left in the background that stopped with its
// process is written too; and the session keeps where its last receipt
// went and what became of it (工单 #277, receipts277.go).
func (n *Machine) sessionNews(s noticeSession, e *sessionv1.SessionEvent, oc *sessionv1.OutputCheck) {
	receipt, stopped := isReceipt(e), e.GetBackgroundStopped() != nil
	if !n.newsOut.begin() { // the machine closes
		if receipt || stopped {
			n.log.Warn("session news not written: the machine is closing", "session", s.id)
		}
		return
	}
	defer n.newsOut.work.Done()
	to := newsRecipients(s, n.successors())
	var rc *receiptFacts
	var un *sessionv1.TurnUnfinished
	switch {
	case receipt:
		expectPR := n.sessions.expectsPullRequest(s.id)
		rc = n.receiptFacts(s.id, len(to) > 0 || expectPR)
		un = turnUnfinished(s, e, oc, rc, expectPR)
		n.sessions.keepUnfinished(s.id, un)
	case stopped:
		bs := e.GetBackgroundStopped()
		un = &sessionv1.TurnUnfinished{Turn: n.sessions.turnOf(s.id), At: cmpTs(e.Ts), Reasons: []*sessionv1.UnfinishedReason{{
			Kind: sessionv1.UnfinishedReason_KIND_BACKGROUND_STOPPED, Detail: strings.Join(bs.Tasks, "; ")}}}
		n.sessions.keepUnfinished(s.id, un)
	}
	var note *receiptMeta
	var out []*inboxv1.Message
	for _, r := range to {
		if !receipt && !stopped && n.sessions.following(s.id, r.addr.Inbox) {
			continue
		}
		m := n.newsMessage(r.addr, s, e)
		if m == nil {
			continue
		}
		if receipt || stopped {
			if rc != nil {
				rc.fill(m.SessionNews, e, oc)
			}
			if un != nil {
				m.SessionNews.Unfinished = un
				if m.SessionNews.Kind == "turn_done" {
					m.SessionNews.Kind = "turn_unfinished"
				}
			}
			m.Text = newsText(m.SessionNews)
		}
		if r.redirectedFrom != "" {
			n.log.Info("session news goes to the agent's new connection", "session", s.id, "was", r.redirectedFrom, "to", r.addr.Inbox)
		}
		if receipt {
			if note == nil {
				note = &receiptMeta{Turn: m.SessionNews.Turn, Kind: m.SessionNews.Kind}
			}
			note.To = append(note.To, receiptTo{Inbox: r.addr.Inbox, Name: r.addr.Session, State: sessionv1.ReceiptRecipient_STATE_WAITING,
				At: time.Now(), MessageID: m.MessageId, RedirectedFrom: r.redirectedFrom, Asker: r.asker})
		}
		out = append(out, m)
	}
	if receipt {
		n.sessions.noteReceipt(s.id, note)
		n.awaitReceiptAck(s.id, note)
	}
	for _, m := range out {
		n.sendNews(m, s.id)
	}
}

func cmpTs(ts *timestamppb.Timestamp) *timestamppb.Timestamp {
	if ts == nil {
		return timestamppb.Now()
	}
	return ts
}

// isReceipt: e ends a turn, or a session that could not start one.
func isReceipt(e *sessionv1.SessionEvent) bool {
	switch k := e.Kind.(type) {
	case *sessionv1.SessionEvent_TurnCompleted:
		return true
	case *sessionv1.SessionEvent_Status:
		return k.Status.Status == sessionv1.SessionStatus_SESSION_STATUS_CRASHED
	}
	return false
}

// receiptFacts is what a turn's receipt says the session left.
type receiptFacts struct {
	branch, repo, pullRequest string
	// inPlace: it works in its project's folder, no branch of its own.
	inPlace bool
}

// receiptFacts reads them for session id: its branch and repository, and,
// with lookPR, the pull request the machine's gh finds for its branch (at
// most 15 s).
func (n *Machine) receiptFacts(id string, lookPR bool) *receiptFacts {
	rc := &receiptFacts{}
	n.sessions.mu.Lock()
	l := n.sessions.live[id]
	n.sessions.mu.Unlock()
	if l == nil {
		return rc
	}
	l.mu.Lock()
	rc.branch, rc.repo = l.row.Branch, l.row.Repo
	rc.inPlace = l.row.Workspace == identityv1.Workspace_WORKSPACE_IN_PLACE
	l.mu.Unlock()
	if !lookPR || rc.branch == "" || rc.inPlace || n.receiptPR == nil {
		return rc
	}
	ctx, cancel := context.WithTimeout(context.Background(), 15*time.Second)
	defer cancel()
	go func() { // the machine closing stops the lookup, and its git and gh
		select {
		case <-n.stopCh:
			cancel()
		case <-ctx.Done():
		}
	}()
	if pr, err := n.receiptPR(ctx, id); err == nil {
		rc.repo = cmp.Or(rc.repo, pr.GetRepo())
		if !pr.GetNone() {
			rc.pullRequest = pr.GetUrl()
		}
	}
	return rc
}

// fill writes them into a receipt, with when its turn ended and the check
// of its outputs.
func (rc *receiptFacts) fill(news *inboxv1.SessionNews, e *sessionv1.SessionEvent, oc *sessionv1.OutputCheck) {
	news.EndedAt = e.Ts
	if news.EndedAt == nil {
		news.EndedAt = timestamppb.Now()
	}
	news.Branch, news.Repo, news.PullRequestUrl = rc.branch, rc.repo, rc.pullRequest
	news.OutputCheck = oc
}

// newsMessage is the news of event e for one agent; nil when e is none.
func (n *Machine) newsMessage(to *inboxv1.Address, s noticeSession, e *sessionv1.SessionEvent) *inboxv1.Message {
	news := &inboxv1.SessionNews{SessionId: s.id, Title: s.title, Project: s.project, Agent: s.agent, Machine: n.Name()}
	switch k := e.Kind.(type) {
	case *sessionv1.SessionEvent_QuestionAsked:
		news.Kind, news.Question, news.Turn = "question", k.QuestionAsked.Question, k.QuestionAsked.Question.GetTurn()
	case *sessionv1.SessionEvent_TurnCompleted:
		tc := k.TurnCompleted
		news.Turn = tc.Turn
		switch f := tc.Failure; {
		case f != nil && f.Kind == sessionv1.FailureKind_FAILURE_KIND_INTERRUPTED:
			// Stopped by someone: a receipt of its own (工单 #273), with
			// what the agent had said by then.
			news.Kind, news.Failure, news.DiffStat = "interrupted", f.Kind, tc.DiffStat
			news.Result, news.ResultTruncated = provider.Truncate(tc.Result, newsResultChars)
		case f != nil:
			news.Kind, news.Failure = "failure", f.Kind
			news.FailureMessage, _ = provider.Truncate(f.Message, 1000)
		default:
			news.Kind, news.DiffStat = "turn_done", tc.DiffStat
			news.Result, news.ResultTruncated = provider.Truncate(tc.Result, newsResultChars)
		}
	case *sessionv1.SessionEvent_BackgroundStopped:
		news.Kind, news.Turn = "background_stopped", n.sessions.turnOf(s.id) // its unfinished, by the caller (工单 #277)
	case *sessionv1.SessionEvent_Status:
		if k.Status.Status != sessionv1.SessionStatus_SESSION_STATUS_CRASHED {
			return nil
		}
		news.Kind, news.Failure = "failure", s.failure.GetKind()
		news.FailureMessage, _ = provider.Truncate(s.failure.GetMessage(), 1000)
	default:
		return nil
	}
	return &inboxv1.Message{MessageId: "msg_" + strings.ToLower(ulid.Make().String()), From: &inboxv1.Address{Inbox: n.machineID, Session: s.id},
		To: to, SentAt: timestamppb.Now(), Text: newsText(news), SessionNews: news}
}

// sendMessage signs m with the machine key, seals it to its recipient and
// hands it to the post office.
func (n *Machine) sendMessage(m *inboxv1.Message) error {
	// The owner's information boundary, for any recipient (an agent's
	// kind is not known here: its own side checks again).
	if cat := n.boundary().Check(m.Text, ""); cat != "" {
		n.audit.Log(AuditRecord{Kind: "message.out", Subject: inboxAddress(m.From), Session: m.GetFrom().GetSession(), Decision: "deny", Detail: "boundary=" + cat})
		return &boundaryError{category: cat}
	}
	n.mu.Lock()
	conn, cert := n.conn, n.machineCert
	n.mu.Unlock()
	if conn == nil || cert == nil {
		return errNotConnected
	}
	if m.TraceId == "" {
		m.TraceId, m.Hop = n.chainFrom(m.GetFrom().GetSession())
	}
	ctx, cancel := context.WithTimeout(context.Background(), 20*time.Second)
	defer cancel()
	ms, err := n.messageService(conn)
	if err != nil {
		return err
	}
	to, err := n.contact(ctx, ms, m.To.Inbox)
	if err != nil {
		return err
	}
	signed, err := identity.Sign(m, n.key)
	if err != nil {
		return err
	}
	sealed, err := identity.SealMessage(to.InboxKey, to.Inbox, m.MessageId, &inboxv1.SignedMessage{Message: signed, Sender: &identityv1.Contact{MachineCert: cert}})
	if err != nil {
		return err
	}
	sm := &relayv1.SealedMessage{Inbox: to.Inbox, MessageId: m.MessageId, Sealed: sealed}
	if s := m.GetTo().GetSession(); strings.HasPrefix(s, "room_") {
		sm.Room = s // what waits for an away host, counted by room (工单 #74)
	}
	if n.isWoken(m.To) {
		ring := m.To.GetSession()
		sm.Ring = &ring
	}
	_, err = ms.Send(ctx, &relayv1.SendSealedRequest{Message: sm})
	return err
}

// newsText says what a news message says, for a model to read: which
// session (its title too, 工单 #281), what happened, and where the whole
// result is.
func newsText(n *inboxv1.SessionNews) string {
	s := newsBody(n)
	if t := oneLineText(n.Title); t != "" && s != "" {
		s += "\nSession title: " + clip(t, 80)
	}
	return s
}

func newsBody(n *inboxv1.SessionNews) string {
	var b strings.Builder
	switch n.Kind {
	case "turn_done":
		fmt.Fprintf(&b, "Turn %d of session %s finished", n.Turn, n.SessionId)
		if d := n.DiffStat; d.GetFilesChanged() > 0 {
			fmt.Fprintf(&b, " (%d files changed, +%d −%d)", d.FilesChanged, d.Insertions, d.Deletions)
		}
		b.WriteString(".")
		if n.Result != "" {
			b.WriteString("\n\n" + n.Result)
			if n.ResultTruncated {
				b.WriteString("…")
			}
		}
		receiptText(&b, n)
		fmt.Fprintf(&b, "\n\nThe whole result: `aide session get %s`.", n.SessionId)
	case "turn_unfinished":
		// Not to be taken for work done (工单 #277): why first.
		fmt.Fprintf(&b, "Turn %d of session %s ended, but its work is NOT finished:", n.Turn, n.SessionId)
		unfinishedText(&b, n.Unfinished)
		if d := n.DiffStat; d.GetFilesChanged() > 0 {
			fmt.Fprintf(&b, "\n\nSo far: %d files changed, +%d −%d.", d.FilesChanged, d.Insertions, d.Deletions)
		}
		if n.Result != "" {
			b.WriteString("\n\nIts reply:\n\n" + n.Result)
			if n.ResultTruncated {
				b.WriteString("…")
			}
		}
		receiptText(&b, n)
		fmt.Fprintf(&b, "\n\nSee `aide session get %s`; to have it go on, write to it (`aide message send --to %s`).", n.SessionId, n.SessionId)
	case "background_stopped":
		fmt.Fprintf(&b, "Session %s will not go on by itself: its work is NOT finished.", n.SessionId)
		unfinishedText(&b, n.Unfinished)
		fmt.Fprintf(&b, "\n\nTo have it go on, write to it (`aide message send --to %s`); see `aide session get %s`.", n.SessionId, n.SessionId)
	case "question":
		fmt.Fprintf(&b, "Session %s asks:", n.SessionId)
		for _, it := range n.Question.GetItems() {
			b.WriteString("\n\n" + it.Text)
			for i, o := range it.Options {
				fmt.Fprintf(&b, "\n%d. %s", i+1, o.Label)
			}
		}
		fmt.Fprintf(&b, "\n\nAnswer with `aide session answer %s` (--choose, --text or --decline).", n.SessionId)
	case "failure":
		fmt.Fprintf(&b, "Turn %d of session %s failed: %s", n.Turn, n.SessionId, strings.ToLower(strings.TrimPrefix(n.Failure.String(), "FAILURE_KIND_")))
		if n.FailureMessage != "" {
			b.WriteString(": " + n.FailureMessage)
		}
		receiptText(&b, n)
		fmt.Fprintf(&b, "\n\nSee `aide session get %s`.", n.SessionId)
	case "interrupted":
		fmt.Fprintf(&b, "Turn %d of session %s was interrupted before it finished.", n.Turn, n.SessionId)
		if n.Result != "" {
			b.WriteString("\n\nWhat it had said by then:\n\n" + n.Result)
			if n.ResultTruncated {
				b.WriteString("…")
			}
		}
		receiptText(&b, n)
		fmt.Fprintf(&b, "\n\nSee `aide session get %s`.", n.SessionId)
	}
	return b.String()
}

// receiptText adds what a receipt says the session left: its branch, pull
// request and expected outputs.
func receiptText(b *strings.Builder, n *inboxv1.SessionNews) {
	if n.Branch != "" {
		fmt.Fprintf(b, "\n\nBranch: %s", n.Branch)
		if n.Repo != "" {
			fmt.Fprintf(b, " (%s)", n.Repo)
		}
	}
	if n.PullRequestUrl != "" {
		fmt.Fprintf(b, "\nPull request: %s", n.PullRequestUrl)
	}
	if oc := n.OutputCheck; oc != nil {
		if oc.State == sessionv1.OutputCheck_STATE_MISSING {
			fmt.Fprintf(b, "\nExpected outputs: %d of %d missing: %s", len(oc.Missing), len(oc.Expected), strings.Join(oc.Missing, ", "))
		} else {
			fmt.Fprintf(b, "\nExpected outputs: all %d there.", len(oc.Expected))
		}
	}
}
