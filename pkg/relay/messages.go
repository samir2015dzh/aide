package relay

import (
	"context"
	"errors"
	"regexp"
	"slices"
	"sync"
	"time"

	"connectrpc.com/connect"
	"google.golang.org/protobuf/types/known/timestamppb"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	relayv1 "github.com/samir2015dzh/aide/gen/go/aide/relay/v1"
	"github.com/samir2015dzh/aide/pkg/identity"
)

// The post office (docs/agent-messages.md §5): the owner's agents and
// machines each have an inbox, and the relay keeps the messages sealed to
// them until they are acknowledged, at most MessageRetention. It routes on
// the inbox and never opens a message; it keeps neither who sent one nor
// which session it is for.

const (
	// MessageRetention is how long a message waits, and how long its state
	// is remembered after it is gone.
	MessageRetention = 30 * 24 * time.Hour
	maxSealedMessage = 256 << 10
	maxInboxMessages = 1000
	maxInboxBytes    = 16 << 20
	maxFetch         = 50
	// Per sender, and from one inbox to another: two agents that answer
	// each other's every message stop at the second.
	messagesPerMinute = 60
	pairPerHour       = 30
)

var messageIDPattern = regexp.MustCompile(`^msg_[0-9a-z]{26}$`)

// Message is a sealed message at the post office.
type Message struct {
	ID         string
	Inbox      string
	Sealed     []byte
	ReceivedAt time.Time
	ExpiresAt  time.Time
	// Ring is the doorbell the sender asked to ring: a name under the inbox
	// with one, "" for the inbox itself; nil for none (SealedMessage.ring).
	Ring *string
	// Sender is who sent it (the caller of Send), "" for one kept from
	// before senders were: a message id is its sender's.
	Sender string
	// Room is the room it is for, as its sender said (SealedMessage.room),
	// "" for none.
	Room string
}

// MessageState is what became of a message: "waiting", "taken", "handled",
// "held", "refused" or "expired".
type MessageState struct {
	State string
	At    time.Time
	// Sender is who sent it ("" when not known).
	Sender string
}

// MessageStore keeps the post office. A Backend may implement it (the
// SQLite store does); otherwise it lives in memory until the relay stops.
type MessageStore interface {
	PutMessage(ownerID string, m Message) error
	// WaitingMessages are an inbox's unacknowledged messages, oldest first.
	WaitingMessages(ownerID, inbox string) ([]Message, error)
	// WaitingSize is how many messages WaitingMessages has and the bytes
	// of their bodies, without reading them.
	WaitingSize(ownerID, inbox string) (count, bytes int, err error)
	// SetMessageStates records what became of messages of an inbox:
	// "taken" keeps a message waiting, any other state drops its body; a
	// "handed" one may still be acknowledged handled, held or refused, and a
	// "held" one (waiting for the owner on its recipient's side) handed,
	// handled, refused or expired.
	SetMessageStates(ownerID, inbox string, ids []string, state string, at time.Time) error
	MessageStates(ownerID string, ids []string) (map[string]MessageState, error)
	// ExpireMessages drops bodies past their expiry (state "expired") and
	// forgets states a retention later.
	ExpireMessages(now time.Time) error
	// DropInbox forgets an inbox that ended: its messages and registration.
	DropInbox(ownerID, inbox string) error
	PutRegistration(ownerID, inbox string, reg *identityv1.Signed) error
	Registrations(ownerID string) (map[string]*identityv1.Signed, error)
	// PutCard keeps an agent's card with the cert of the device that signed it.
	PutCard(ownerID, clientID string, card, deviceCert *identityv1.Signed) error
	Cards(ownerID string) (map[string]StoredCard, error)
	// PutBoundary keeps the owner's information boundary (Card: the signed
	// policy) with the cert of the device that signed it; Boundary reads it.
	PutBoundary(ownerID string, b StoredCard) error
	Boundary(ownerID string) (StoredCard, bool, error)
}

// StoredCard is an agent's card and the cert of the device that signed it.
type StoredCard struct {
	Card, DeviceCert *identityv1.Signed
}

func (s *Server) messageStore() MessageStore {
	if ms, ok := s.store.(MessageStore); ok {
		return ms
	}
	return &s.messageMem
}

// SetMessageHook tells f the owner, inbox and doorbell (nil for none) of
// every message the post office takes in: the MCP gateway rings it.
func (s *Server) SetMessageHook(f func(ownerID, inbox string, ring *string)) {
	s.mu.Lock()
	s.messageHook = f
	s.mu.Unlock()
}

// RingWaiting counts the messages waiting in an inbox for one doorbell: a
// name's, or for "" the agent's own, which also has those whose sender
// named none.
func (s *Server) RingWaiting(ownerID, inbox, name string) int {
	return s.RingsWaiting(ownerID, inbox)[name]
}

// RingsWaiting counts the messages waiting in an inbox by the doorbell their
// sender asked to ring, a name; "" counts those for the agent itself and
// those whose sender named none, which its own doorbell takes.
func (s *Server) RingsWaiting(ownerID, inbox string) map[string]int {
	out := map[string]int{}
	ms, err := s.messageStore().WaitingMessages(ownerID, inbox)
	if err != nil {
		return out
	}
	for _, m := range ms {
		if m.Ring != nil {
			out[*m.Ring]++
		} else {
			out[""]++
		}
	}
	return out
}

// InboxWaiting counts the messages waiting in an inbox.
func (s *Server) InboxWaiting(ownerID, inbox string) int {
	ms, err := s.messageStore().WaitingMessages(ownerID, inbox)
	if err != nil {
		return 0
	}
	return len(ms)
}

type messageService struct{ s *Server }

func (m *messageService) Register(ctx context.Context, req *relayv1.RegisterInboxRequest) (*relayv1.RegisterInboxResponse, error) {
	p := peerFrom(ctx)
	reg := &identityv1.InboxRegistration{}
	if err := identity.VerifyWith(req.Registration, p.subject.PublicKey, reg); err != nil {
		return nil, errf(connect.CodeInvalidArgument, "inbox registration: "+err.Error())
	}
	if reg.OwnerId != p.t.ownerID || reg.Inbox != p.subject.ID || len(reg.InboxPublicKey) != 32 || len(reg.TakesMessages) > 16 {
		return nil, errf(connect.CodeInvalidArgument, "an inbox registers itself, with a 32-byte key")
	}
	if err := m.s.messageStore().PutRegistration(p.t.ownerID, reg.Inbox, req.Registration); err != nil {
		return nil, err
	}
	m.s.wakeOwner(p.t) // its row says it is mailable now (工单 #161)
	return &relayv1.RegisterInboxResponse{}, nil
}

func (m *messageService) Contacts(ctx context.Context, _ *relayv1.ContactsRequest) (*relayv1.ContactsResponse, error) {
	t := peerFrom(ctx).t
	contacts, err := m.s.contacts(t)
	if err != nil {
		return nil, err
	}
	res := &relayv1.ContactsResponse{Contacts: contacts, RootChain: t.trust.RootChain()}
	if b, ok, err := m.s.messageStore().Boundary(t.ownerID); err != nil {
		return nil, err
	} else if ok {
		res.Boundary = &relayv1.Boundary{Policy: b.Card, DeviceCert: b.DeviceCert}
	}
	if bs := m.s.botDirectionStore(); bs != nil {
		if bd, ok, err := bs.BotDirections(t.ownerID); err != nil {
			return nil, err
		} else if ok {
			res.BotDirections = &relayv1.BotDirections{Policy: bd.Card, DeviceCert: bd.DeviceCert}
		}
	}
	listed := map[string]bool{}
	for _, c := range contacts {
		listed[contactInbox(c)] = true
	}
	for _, p := range m.s.presence(t) {
		if listed[p.Inbox] { // the contacts' only
			res.Presence = append(res.Presence, p)
		}
	}
	if d := m.s.doorbellService(); d != nil {
		woken, err := d.Woken(ctx, t.ownerID)
		if err != nil {
			return nil, err
		}
		for inbox, names := range woken {
			res.Woken = append(res.Woken, &relayv1.Woken{Inbox: inbox, Names: names})
		}
	}
	return res, nil
}

// contacts lists the owner's inboxes: agents whose grant stands and whose
// card verifies, and machines.
func (s *Server) contacts(t *tenant) ([]*identityv1.Contact, error) {
	ms := s.messageStore()
	regs, err := ms.Registrations(t.ownerID)
	if err != nil {
		return nil, err
	}
	cards, err := ms.Cards(t.ownerID)
	if err != nil {
		return nil, err
	}
	var out []*identityv1.Contact
	for clientID := range s.liveClients(t) {
		c, ok := cards[clientID]
		if !ok {
			continue
		}
		if _, _, err := t.trust.VerifyCard(c.Card, c.DeviceCert); err != nil {
			continue
		}
		out = append(out, &identityv1.Contact{Card: c.Card, DeviceCert: c.DeviceCert, Registration: regs[clientID]})
	}
	certs, err := s.store.MachineCerts(t.ownerID)
	if err != nil {
		return nil, err
	}
	for id, cert := range certs {
		out = append(out, &identityv1.Contact{MachineCert: cert, Registration: regs[id]})
	}
	return out, nil
}

// liveClients are the owner's agents whose grant is neither revoked nor expired.
func (s *Server) liveClients(t *tenant) map[string]bool {
	entries, err := s.clientEntries(t)
	if err != nil {
		return nil
	}
	now := time.Now()
	out := map[string]bool{}
	for _, e := range entries {
		g := &identityv1.Grant{}
		if identity.Unverified(e.Grant, g) == nil {
			if g.ExpiresAt != nil && now.Add(-identity.ClockSkew).After(g.ExpiresAt.AsTime()) {
				continue
			}
			out[g.ClientId] = true
		}
	}
	return out
}

// isInbox reports whether inbox is one of the owner's: a live agent or a
// machine.
func (s *Server) isInbox(t *tenant, inbox string) bool {
	if s.liveClients(t)[inbox] {
		return true
	}
	certs, err := s.store.MachineCerts(t.ownerID)
	return err == nil && certs[inbox] != nil
}

func (m *messageService) Send(ctx context.Context, req *relayv1.SendSealedRequest) (*relayv1.SendSealedResponse, error) {
	s := m.s
	p := peerFrom(ctx)
	t := p.t
	sm := req.Message
	switch {
	case sm == nil || !messageIDPattern.MatchString(sm.MessageId) || len(sm.Sealed) == 0:
		return nil, errf(connect.CodeInvalidArgument, "a message has an id (msg_ and a ULID) and a sealed body")
	case len(sm.Sealed) > maxSealedMessage:
		return nil, errf(connect.CodeInvalidArgument, "message too large")
	case sm.Ring != nil && len(*sm.Ring) > 200:
		return nil, errf(connect.CodeInvalidArgument, "a doorbell's name is short")
	case !s.isInbox(t, sm.Inbox):
		return nil, errf(connect.CodeNotFound, "no such inbox: "+sm.Inbox)
	}
	var ring *string
	if sm.Ring != nil {
		if *sm.Ring == "" {
			empty := ""
			ring = &empty
		} else {
			n, err := identity.NormalizeName(*sm.Ring)
			if err != nil {
				return nil, errf(connect.CodeInvalidArgument, "invalid doorbell name")
			}
			ring = &n
		}
	}
	s.maybeExpire()
	ms := s.messageStore()
	if st, err := ms.MessageStates(t.ownerID, []string{sm.MessageId}); err == nil && st[sm.MessageId].State != "" {
		// A message id is its sender's (docs/agent-messages.md §15): sent
		// again by it, the post office has it; another's is a conflict.
		if from := st[sm.MessageId].Sender; from != "" && from != p.subject.ID {
			return nil, errf(connect.CodeAlreadyExists, "conflict: another sender's message has this id")
		}
		return &relayv1.SendSealedResponse{}, nil
	}
	if !s.messageLimit.Allow(t.ownerID+"/"+p.subject.ID) || !s.pairLimit.Allow(t.ownerID+"/"+p.subject.ID+"/"+sm.Inbox) {
		return nil, errf(connect.CodeResourceExhausted, "too many messages: wait a while, or put them in one")
	}
	// From counting what waits to keeping this one: messages sent at once
	// are each counted against the others (工单 #239 L-L07).
	s.inboxMu.Lock()
	defer s.inboxMu.Unlock()
	// By size, without reading the bodies (工单 #239 L-L07).
	waiting, size, err := ms.WaitingSize(t.ownerID, sm.Inbox)
	if err != nil {
		return nil, err
	}
	size += len(sm.Sealed)
	if waiting >= maxInboxMessages || size > maxInboxBytes {
		return nil, connect.NewError(connect.CodeResourceExhausted, errInboxFull)
	}
	now := time.Now()
	room := sm.Room
	if !roomIDPattern.MatchString(room) {
		room = "" // only a room's id, nothing else on the envelope
	}
	if err := ms.PutMessage(t.ownerID, Message{ID: sm.MessageId, Inbox: sm.Inbox, Sealed: sm.Sealed, ReceivedAt: now, ExpiresAt: now.Add(MessageRetention), Ring: ring, Sender: p.subject.ID, Room: room}); err != nil {
		return nil, err
	}
	s.nudgeInbox(t, sm.Inbox, ring)
	return &relayv1.SendSealedResponse{}, nil
}

var roomIDPattern = regexp.MustCompile(`^room_[0-9a-z]{1,40}$`)

// RoomWaiting is what waits for an inbox (a room's host), by the room it is
// for (工单 #74), for the owner's devices.
func (o *ownerControl) RoomWaiting(ctx context.Context, req *relayv1.RoomWaitingRequest) (*relayv1.RoomWaitingResponse, error) {
	p := peerFrom(ctx)
	waiting, err := o.s.messageStore().WaitingMessages(p.t.ownerID, req.Inbox)
	if err != nil {
		return nil, err
	}
	return roomWaiting(waiting), nil
}

// roomWaiting counts waiting messages (oldest first) by the room each is for.
func roomWaiting(waiting []Message) *relayv1.RoomWaitingResponse {
	by := map[string]*relayv1.RoomWaitingCount{}
	res := &relayv1.RoomWaitingResponse{}
	for _, w := range waiting {
		if w.Room == "" {
			continue
		}
		c := by[w.Room]
		if c == nil {
			c = &relayv1.RoomWaitingCount{RoomId: w.Room, Since: timestamppb.New(w.ReceivedAt)}
			by[w.Room] = c
			res.Rooms = append(res.Rooms, c)
		}
		c.Messages++
	}
	return res
}

var errInboxFull = errors.New("inbox_full: the recipient's inbox is full until it takes its messages")

// nudgeInbox wakes the inbox's watchers, on every node, and the message
// hook.
func (s *Server) nudgeInbox(t *tenant, inbox string, ring *string) {
	s.wakeInbox(t, inbox)
	s.mu.Lock()
	hook := s.messageHook
	s.mu.Unlock()
	if hook != nil {
		go hook(t.ownerID, inbox, ring)
	}
}

// wakeInbox wakes the inbox's watchers on this node.
func (s *Server) wakeInbox(t *tenant, inbox string) {
	s.mu.Lock()
	defer s.mu.Unlock()
	for ch := range t.inboxWatchers[inbox] {
		select {
		case ch <- struct{}{}:
		default:
		}
	}
}

func (m *messageService) Fetch(ctx context.Context, req *relayv1.FetchMessagesRequest) (*relayv1.FetchMessagesResponse, error) {
	p := peerFrom(ctx)
	m.s.maybeExpire()
	ms := m.s.messageStore()
	waiting, err := ms.WaitingMessages(p.t.ownerID, p.subject.ID)
	if err != nil {
		return nil, err
	}
	limit := int(req.Limit)
	if limit <= 0 || limit > maxFetch {
		limit = maxFetch
	}
	skip := min(uint64(req.Skip), uint64(len(waiting)))
	waiting = waiting[int(skip):]
	res := &relayv1.FetchMessagesResponse{More: len(waiting) > limit}
	var ids []string
	for _, w := range waiting[:min(limit, len(waiting))] {
		res.Messages = append(res.Messages, &relayv1.SealedMessage{Inbox: w.Inbox, MessageId: w.ID, Sealed: w.Sealed, ReceivedAt: timestamppb.New(w.ReceivedAt), Sender: w.Sender})
		ids = append(ids, w.ID)
	}
	if len(ids) > 0 && !req.Peek {
		if err := ms.SetMessageStates(p.t.ownerID, p.subject.ID, ids, "taken", time.Now()); err != nil {
			return nil, err
		}
	}
	return res, nil
}

func (m *messageService) Take(ctx context.Context, req *relayv1.TakeMessagesRequest) (*relayv1.TakeMessagesResponse, error) {
	p := peerFrom(ctx)
	if len(req.MessageIds) > maxInboxMessages {
		return nil, errf(connect.CodeInvalidArgument, "too many ids at once")
	}
	if err := m.s.messageStore().SetMessageStates(p.t.ownerID, p.subject.ID, req.MessageIds, "taken", time.Now()); err != nil {
		return nil, err
	}
	return &relayv1.TakeMessagesResponse{}, nil
}

func (m *messageService) Ack(ctx context.Context, req *relayv1.AckMessagesRequest) (*relayv1.AckMessagesResponse, error) {
	p := peerFrom(ctx)
	if len(req.Acks) > maxInboxMessages {
		return nil, errf(connect.CodeInvalidArgument, "too many acks at once")
	}
	byOutcome := map[string][]string{}
	seen := map[string]bool{}
	var order []string
	for _, a := range req.Acks {
		switch a.Outcome {
		case "handed", "handled", "held", "refused", "expired":
			if seen[a.MessageId] {
				return nil, errf(connect.CodeInvalidArgument, "duplicate message id in ack batch")
			}
			seen[a.MessageId] = true
			if _, ok := byOutcome[a.Outcome]; !ok {
				order = append(order, a.Outcome)
			}
			byOutcome[a.Outcome] = append(byOutcome[a.Outcome], a.MessageId)
		default:
			return nil, errf(connect.CodeInvalidArgument, "an outcome is handed, handled, held, refused or expired")
		}
	}
	now := time.Now()
	for _, outcome := range order {
		if err := m.s.messageStore().SetMessageStates(p.t.ownerID, p.subject.ID, byOutcome[outcome], outcome, now); err != nil {
			return nil, err
		}
	}
	return &relayv1.AckMessagesResponse{}, nil
}

func (m *messageService) Watch(ctx context.Context, _ *relayv1.WatchInboxRequest, stream *connect.ServerStream[relayv1.WatchInboxResponse]) error {
	s := m.s
	p := peerFrom(ctx)
	t, inbox := p.t, p.subject.ID
	ch := make(chan struct{}, 1)
	s.mu.Lock()
	if t.inboxWatchers == nil {
		t.inboxWatchers = map[string]map[chan struct{}]struct{}{}
	}
	if t.inboxWatchers[inbox] == nil {
		t.inboxWatchers[inbox] = map[chan struct{}]struct{}{}
	}
	t.inboxWatchers[inbox][ch] = struct{}{}
	s.mu.Unlock()
	defer func() {
		s.mu.Lock()
		delete(t.inboxWatchers[inbox], ch)
		if len(t.inboxWatchers[inbox]) == 0 {
			delete(t.inboxWatchers, inbox) // not kept per inbox for good (work order #40)
		}
		s.mu.Unlock()
	}()
	for {
		if p.role == relayv1.Role_ROLE_CLIENT && (grantExpired(p.subject, time.Now()) || s.checkNotRevoked(t, p.subject) != nil) {
			if p.sess != nil {
				p.sess.Close()
			}
			return errf(connect.CodePermissionDenied, "grant expired or revoked")
		}
		n := s.InboxWaiting(t.ownerID, inbox)
		if err := stream.Send(&relayv1.WatchInboxResponse{Waiting: uint32(n)}); err != nil {
			return err
		}
		for waiting := true; waiting; {
			select {
			case <-ctx.Done():
				return nil
			case <-ch:
				waiting = false
			}
		}
	}
}

func (m *messageService) Status(ctx context.Context, req *relayv1.MessageStatusRequest) (*relayv1.MessageStatusResponse, error) {
	p := peerFrom(ctx)
	if len(req.MessageIds) > 100 {
		return nil, errf(connect.CodeInvalidArgument, "at most 100 ids at once")
	}
	states, err := m.s.messageStore().MessageStates(p.t.ownerID, req.MessageIds)
	if err != nil {
		return nil, err
	}
	res := &relayv1.MessageStatusResponse{}
	for _, id := range req.MessageIds {
		st, ok := states[id]
		ms := &relayv1.MessageState{MessageId: id, State: "unknown"}
		if ok {
			ms.State, ms.At = st.State, timestamppb.New(st.At)
		}
		res.States = append(res.States, ms)
	}
	return res, nil
}

// PublishCards keeps the cards a trusted device signed for the owner's
// agents.
func (o *ownerControl) PublishCards(ctx context.Context, req *relayv1.PublishCardsRequest) (*relayv1.PublishCardsResponse, error) {
	p := peerFrom(ctx)
	t := p.t
	if p.deviceCert == nil {
		return nil, errf(connect.CodePermissionDenied, "only one of the owner's devices signs cards")
	}
	live := o.s.liveClients(t)
	for _, card := range req.Cards {
		c, _, err := t.trust.VerifyCard(card, p.deviceCert)
		if err != nil {
			return nil, errf(connect.CodeInvalidArgument, err.Error())
		}
		if !live[c.ClientId] {
			continue // revoked meanwhile
		}
		if len(c.Name) > 128 || (c.Kind != "mcp" && c.Kind != "cli") {
			return nil, errf(connect.CodeInvalidArgument, "bad card")
		}
		if err := o.s.messageStore().PutCard(t.ownerID, c.ClientId, card, p.deviceCert); err != nil {
			return nil, err
		}
	}
	o.s.wakeOwner(t)
	return &relayv1.PublishCardsResponse{}, nil
}

// PublishBoundaryPolicy keeps the owner's information boundary a trusted
// device signed (docs/agent-messages.md §15.5), unless the one kept is
// newer. The relay never reads a message, so it checks nothing against it:
// it only hands it to every inbox with its contacts.
func (o *ownerControl) PublishBoundaryPolicy(ctx context.Context, req *relayv1.PublishBoundaryPolicyRequest) (*relayv1.PublishBoundaryPolicyResponse, error) {
	p := peerFrom(ctx)
	t := p.t
	if p.deviceCert == nil {
		return nil, errf(connect.CodePermissionDenied, "only one of the owner's devices signs the information boundary")
	}
	signed := req.GetBoundary().GetPolicy()
	pol, err := t.trust.VerifyBoundary(signed, p.deviceCert)
	if err != nil {
		return nil, errf(connect.CodeInvalidArgument, err.Error())
	}
	ms := o.s.messageStore()
	// From reading the one kept to keeping this one: an older one published
	// meanwhile is not kept after a newer one (工单 #239 L-L06).
	o.s.boundaryMu.Lock()
	defer o.s.boundaryMu.Unlock()
	if cur, ok, err := ms.Boundary(t.ownerID); err != nil {
		return nil, err
	} else if ok {
		if have, err := t.trust.VerifyBoundary(cur.Card, cur.DeviceCert); err == nil && have.IssuedAt.AsTime().After(pol.IssuedAt.AsTime()) {
			return nil, errf(connect.CodeFailedPrecondition, "a newer information boundary is kept")
		}
	}
	if err := ms.PutBoundary(t.ownerID, StoredCard{Card: signed, DeviceCert: p.deviceCert}); err != nil {
		return nil, err
	}
	return &relayv1.PublishBoundaryPolicyResponse{}, nil
}

// maybeExpire drops expired messages, at most once an hour: the post office
// is swept as it is used.
func (s *Server) maybeExpire() {
	now := time.Now()
	s.mu.Lock()
	due := now.Sub(s.expiredAt) > time.Hour
	if due {
		s.expiredAt = now
	}
	s.mu.Unlock()
	if !due {
		return
	}
	if err := s.messageStore().ExpireMessages(now); err != nil {
		s.log.Warn("expiring messages", "err", err)
	}
}

// dropInboxes forgets the inboxes of revoked agents and removed machines,
// and the agents' doorbells.
func (s *Server) dropInboxes(t *tenant, clients, machines []string) {
	for _, id := range slices.Concat(clients, machines) {
		if err := s.messageStore().DropInbox(t.ownerID, id); err != nil {
			s.log.Warn("dropping an inbox", "owner", t.ownerID, "inbox", id, "err", err)
		}
	}
	if d := s.doorbellService(); d != nil {
		for _, id := range clients {
			d.Forget(context.Background(), t.ownerID, id)
		}
	}
}

// memoryMessages is the MessageStore of a Backend without one.
type memoryMessages struct {
	mu    sync.Mutex
	msgs  map[string]map[string]*memMessage // owner → id
	regs  map[string]map[string]*identityv1.Signed
	cards map[string]map[string]StoredCard
	// boundaries: the owner's information boundary, by owner.
	boundaries map[string]StoredCard
	// botDirs: the owner's bot-to-bot directional permission policy, by owner (工单 #257).
	botDirs map[string]StoredCard
}

type memMessage struct {
	Message
	state MessageState
}

func (m *memoryMessages) init(ownerID string) {
	if m.msgs == nil {
		m.msgs, m.regs, m.cards = map[string]map[string]*memMessage{}, map[string]map[string]*identityv1.Signed{}, map[string]map[string]StoredCard{}
	}
	if m.msgs[ownerID] == nil {
		m.msgs[ownerID], m.regs[ownerID], m.cards[ownerID] = map[string]*memMessage{}, map[string]*identityv1.Signed{}, map[string]StoredCard{}
	}
}

func (m *memoryMessages) PutMessage(ownerID string, msg Message) error {
	m.mu.Lock()
	defer m.mu.Unlock()
	m.init(ownerID)
	if m.msgs[ownerID][msg.ID] == nil { // sent again: the first one stays
		m.msgs[ownerID][msg.ID] = &memMessage{Message: msg, state: MessageState{State: "waiting", At: msg.ReceivedAt, Sender: msg.Sender}}
	}
	return nil
}

func (m *memoryMessages) WaitingMessages(ownerID, inbox string) ([]Message, error) {
	m.mu.Lock()
	defer m.mu.Unlock()
	var out []Message
	for _, msg := range m.msgs[ownerID] {
		if msg.Inbox == inbox && msg.Sealed != nil {
			out = append(out, msg.Message)
		}
	}
	slices.SortFunc(out, func(a, b Message) int {
		if c := a.ReceivedAt.Compare(b.ReceivedAt); c != 0 {
			return c
		}
		return compareStrings(a.ID, b.ID)
	})
	return out, nil
}

func (m *memoryMessages) WaitingSize(ownerID, inbox string) (count, bytes int, err error) {
	m.mu.Lock()
	defer m.mu.Unlock()
	for _, msg := range m.msgs[ownerID] {
		if msg.Inbox == inbox && msg.Sealed != nil {
			count, bytes = count+1, bytes+len(msg.Sealed)
		}
	}
	return count, bytes, nil
}

func compareStrings(a, b string) int {
	switch {
	case a < b:
		return -1
	case a > b:
		return 1
	}
	return 0
}

func (m *memoryMessages) SetMessageStates(ownerID, inbox string, ids []string, state string, at time.Time) error {
	m.mu.Lock()
	defer m.mu.Unlock()
	for _, id := range ids {
		msg := m.msgs[ownerID][id]
		open := msg != nil && (msg.state.State == "handed" || msg.state.State == "held")
		if msg == nil || msg.Inbox != inbox || (msg.Sealed == nil && (!open || state == "taken")) {
			continue
		}
		msg.state = MessageState{State: state, At: at, Sender: msg.Sender}
		if state != "taken" {
			msg.Sealed = nil
		}
	}
	return nil
}

func (m *memoryMessages) MessageStates(ownerID string, ids []string) (map[string]MessageState, error) {
	m.mu.Lock()
	defer m.mu.Unlock()
	out := map[string]MessageState{}
	for _, id := range ids {
		if msg := m.msgs[ownerID][id]; msg != nil {
			out[id] = msg.state
		}
	}
	return out, nil
}

func (m *memoryMessages) ExpireMessages(now time.Time) error {
	m.mu.Lock()
	defer m.mu.Unlock()
	for _, byID := range m.msgs {
		for id, msg := range byID {
			switch {
			case now.After(msg.ExpiresAt.Add(MessageRetention)):
				delete(byID, id)
			case msg.Sealed != nil && now.After(msg.ExpiresAt):
				msg.Sealed, msg.state = nil, MessageState{State: "expired", At: now, Sender: msg.state.Sender}
			}
		}
	}
	return nil
}

func (m *memoryMessages) DropInbox(ownerID, inbox string) error {
	m.mu.Lock()
	defer m.mu.Unlock()
	for _, msg := range m.msgs[ownerID] {
		if msg.Inbox == inbox && msg.Sealed != nil {
			msg.Sealed, msg.state = nil, MessageState{State: "expired", At: time.Now(), Sender: msg.state.Sender}
		}
	}
	delete(m.regs[ownerID], inbox)
	delete(m.cards[ownerID], inbox)
	return nil
}

func (m *memoryMessages) PutRegistration(ownerID, inbox string, reg *identityv1.Signed) error {
	m.mu.Lock()
	defer m.mu.Unlock()
	m.init(ownerID)
	m.regs[ownerID][inbox] = reg
	return nil
}

func (m *memoryMessages) Registrations(ownerID string) (map[string]*identityv1.Signed, error) {
	m.mu.Lock()
	defer m.mu.Unlock()
	out := map[string]*identityv1.Signed{}
	for k, v := range m.regs[ownerID] {
		out[k] = v
	}
	return out, nil
}

func (m *memoryMessages) PutCard(ownerID, clientID string, card, deviceCert *identityv1.Signed) error {
	m.mu.Lock()
	defer m.mu.Unlock()
	m.init(ownerID)
	m.cards[ownerID][clientID] = StoredCard{Card: card, DeviceCert: deviceCert}
	return nil
}

func (m *memoryMessages) PutBoundary(ownerID string, b StoredCard) error {
	m.mu.Lock()
	defer m.mu.Unlock()
	if m.boundaries == nil {
		m.boundaries = map[string]StoredCard{}
	}
	m.boundaries[ownerID] = b
	return nil
}

func (m *memoryMessages) Boundary(ownerID string) (StoredCard, bool, error) {
	m.mu.Lock()
	defer m.mu.Unlock()
	b, ok := m.boundaries[ownerID]
	return b, ok, nil
}

func (m *memoryMessages) Cards(ownerID string) (map[string]StoredCard, error) {
	m.mu.Lock()
	defer m.mu.Unlock()
	out := map[string]StoredCard{}
	for k, v := range m.cards[ownerID] {
		out[k] = v
	}
	return out, nil
}

// contactInbox is the inbox a contact is for, read from its card or machine
// cert (contacts verified them).
func contactInbox(c *identityv1.Contact) string {
	if c.GetCard() != nil {
		card := &identityv1.ContactCard{}
		identity.Unverified(c.Card, card)
		return card.ClientId
	}
	mc := &identityv1.MachineCert{}
	identity.Unverified(c.GetMachineCert(), mc)
	return mc.MachineId
}
