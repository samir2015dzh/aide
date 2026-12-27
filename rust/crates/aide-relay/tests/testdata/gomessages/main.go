// Command gomessages is the Go end of aide-relay's post office test
// (rust/crates/aide-relay/tests/messages.rs): an agent and a machine that
// register their inboxes, and an owner's device that publishes the cards,
// the information boundary and the bot directions, all with pkg/transport
// as aided, aide and the owner's apps do; then a message sealed to the
// machine is sent, watched for, fetched, taken and acknowledged, and every
// refusal is checked word for word. It exits 0 when all went as it should.
package main

import (
	"context"
	"crypto/ecdsa"
	"crypto/x509"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"log/slog"
	"net"
	"net/http"
	"os"
	"strings"
	"time"

	"connectrpc.com/connect"
	"google.golang.org/protobuf/proto"
	"google.golang.org/protobuf/types/known/timestamppb"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	inboxv1 "github.com/samir2015dzh/aide/gen/go/aide/inbox/v1"
	relayv1 "github.com/samir2015dzh/aide/gen/go/aide/relay/v1"
	"github.com/samir2015dzh/aide/gen/go/aide/relay/v1/relayv1connect"
	"github.com/samir2015dzh/aide/pkg/identity"
	"github.com/samir2015dzh/aide/pkg/relay"
	"github.com/samir2015dzh/aide/pkg/transport"
)

// Peer is one key and its credential, as the Rust test made them.
type Peer struct {
	Key  []byte `json:"key"`  // PKCS#8
	Cert []byte `json:"cert"` // Signed: a machine cert, a grant or a device cert
	ID   string `json:"id"`
}

type Setup struct {
	URL     string `json:"url"`
	OwnerID string `json:"owner_id"`
	Chain   []byte `json:"chain"` // RootChain
	Machine Peer   `json:"machine"`
	Client  Peer   `json:"client"`
	Device  Peer   `json:"device"` // one of the owner's devices
	// A BotDirectionPolicy the test kept before (Signed).
	KeptDirections []byte `json:"kept_directions"`
}

func key(p Peer) *identity.SoftwareKey {
	k, err := x509.ParsePKCS8PrivateKey(p.Key)
	if err != nil {
		panic(err)
	}
	return &identity.SoftwareKey{Key: k.(*ecdsa.PrivateKey)}
}

func signed(b []byte) *identityv1.Signed {
	s := &identityv1.Signed{}
	if err := proto.Unmarshal(b, s); err != nil {
		panic(err)
	}
	return s
}

func dial(ctx context.Context, s *Setup, p Peer, role relayv1.Role) (*transport.RelayConn, error) {
	rc := &identityv1.RootChain{}
	if err := proto.Unmarshal(s.Chain, rc); err != nil {
		return nil, err
	}
	c := &identityv1.Credentials{RootChain: rc}
	switch role {
	case relayv1.Role_ROLE_CLIENT:
		c.Subject = &identityv1.Credentials_Grant{Grant: signed(p.Cert)}
	case relayv1.Role_ROLE_OWNER:
		c.Subject = &identityv1.Credentials_DeviceCert{DeviceCert: signed(p.Cert)}
	default:
		c.Subject = &identityv1.Credentials_MachineCert{MachineCert: signed(p.Cert)}
	}
	d := &transport.Dialer{RelayURL: s.URL, Role: role, Key: key(p), Credentials: func() *identityv1.Credentials { return c }}
	return d.Dial(ctx)
}

// refused checks that err is the relay's refusal code: msg.
func refused(what string, err error, code connect.Code, msg string) error {
	var ce *connect.Error
	if !errors.As(err, &ce) || ce.Code() != code || ce.Message() != msg {
		return fmt.Errorf("%s: %v, want %s: %q", what, err, code, msg)
	}
	return nil
}

func id(n int) string { return fmt.Sprintf("msg_%026d", n) }

func run(s *Setup) error {
	ctx, cancel := context.WithTimeout(context.Background(), 60*time.Second)
	defer cancel()
	mk, ck, dk := key(s.Machine), key(s.Client), key(s.Device)
	conns := map[string]*transport.RelayConn{}
	for name, d := range map[string]struct {
		p    Peer
		role relayv1.Role
	}{"machine": {s.Machine, relayv1.Role_ROLE_MACHINE}, "client": {s.Client, relayv1.Role_ROLE_CLIENT}, "device": {s.Device, relayv1.Role_ROLE_OWNER}} {
		c, err := dial(ctx, s, d.p, d.role)
		if err != nil {
			return fmt.Errorf("%s: %w", name, err)
		}
		defer c.Close()
		conns[name] = c
	}
	hc := func(name string) *transport.H2Client {
		h, err := conns[name].Control()
		if err != nil {
			panic(err)
		}
		return h
	}
	mbox := relayv1connect.NewMessageServiceClient(hc("machine"), "http://relay", transport.ClientNoCompression)
	cbox := relayv1connect.NewMessageServiceClient(hc("client"), "http://relay", transport.ClientNoCompression)
	owner := relayv1connect.NewOwnerControlServiceClient(hc("device"), "http://relay", transport.ClientNoCompression)
	trust := identity.NewTrust(s.OwnerID)
	rc := &identityv1.RootChain{}
	proto.Unmarshal(s.Chain, rc)
	if _, err := trust.AcceptRootChain(rc); err != nil {
		return err
	}
	deviceCert := signed(s.Device.Cert)
	now := time.Now()

	// The inboxes register themselves.
	mpriv, mpub, _ := identity.NewInboxKey()
	_, cpub, _ := identity.NewInboxKey()
	reg := func(k identity.Signer, inbox string, pub []byte, takes string) *relayv1.RegisterInboxRequest {
		r, err := identity.SignRegistration(k, s.OwnerID, inbox, pub, takes)
		if err != nil {
			panic(err)
		}
		return &relayv1.RegisterInboxRequest{Registration: r}
	}
	if _, err := mbox.Register(ctx, reg(mk, s.Machine.ID, mpub, "session")); err != nil {
		return fmt.Errorf("machine register: %w", err)
	}
	if _, err := cbox.Register(ctx, reg(ck, s.Client.ID, cpub, "poll")); err != nil {
		return fmt.Errorf("client register: %w", err)
	}
	_, err := cbox.Register(ctx, reg(ck, s.Machine.ID, cpub, "poll"))
	if err := refused("register another's inbox", err, connect.CodeInvalidArgument, "an inbox registers itself, with a 32-byte key"); err != nil {
		return err
	}
	_, err = cbox.Register(ctx, reg(ck, s.Client.ID, cpub, "a-takes-longer-than-16"))
	if err := refused("register a long takes", err, connect.CodeInvalidArgument, "an inbox registers itself, with a 32-byte key"); err != nil {
		return err
	}
	_, err = cbox.Register(ctx, reg(mk, s.Client.ID, cpub, "poll"))
	if err := refused("register signed by another key", err, connect.CodeInvalidArgument, "inbox registration: bad signature: signer key mismatch"); err != nil {
		return err
	}

	// The owner's device publishes the agent's card, the boundary and the
	// bot directions.
	card := func(name, kind string, signer identity.Signer) *identityv1.Signed {
		spki := identity.MarshalPublicKey(&ck.Key.PublicKey)
		c, err := identity.Sign(&identityv1.ContactCard{OwnerId: s.OwnerID, ClientId: s.Client.ID, ClientPublicKey: spki, Name: name, Kind: kind, IssuedAt: timestamppb.New(now)}, signer)
		if err != nil {
			panic(err)
		}
		return c
	}
	_, err = owner.PublishCards(ctx, &relayv1.PublishCardsRequest{Cards: []*identityv1.Signed{card("bot", "x", dk)}})
	if err := refused("card of no kind", err, connect.CodeInvalidArgument, "bad card"); err != nil {
		return err
	}
	_, err = owner.PublishCards(ctx, &relayv1.PublishCardsRequest{Cards: []*identityv1.Signed{card("bot", "cli", ck)}})
	if err := refused("card signed by the agent", err, connect.CodeInvalidArgument, "card: bad signature: signer key mismatch"); err != nil {
		return err
	}
	if _, err := owner.PublishCards(ctx, &relayv1.PublishCardsRequest{Cards: []*identityv1.Signed{card("周报 bot", "cli", dk)}}); err != nil {
		return fmt.Errorf("publish cards: %w", err)
	}
	boundary := func(at time.Time, pattern string) *relayv1.PublishBoundaryPolicyRequest {
		p, err := identity.Sign(&identityv1.BoundaryPolicy{OwnerId: s.OwnerID, IssuedAt: timestamppb.New(at),
			Rules: []*identityv1.BoundaryRule{{Category: "secrets", Patterns: []string{pattern}}}}, dk)
		if err != nil {
			panic(err)
		}
		return &relayv1.PublishBoundaryPolicyRequest{Boundary: &relayv1.Boundary{Policy: p, DeviceCert: deviceCert}}
	}
	if _, err := owner.PublishBoundaryPolicy(ctx, boundary(now, `(?i)\bpassword\b`)); err != nil {
		return fmt.Errorf("publish boundary: %w", err)
	}
	_, err = owner.PublishBoundaryPolicy(ctx, boundary(now.Add(-time.Hour), "x"))
	if err := refused("older boundary", err, connect.CodeFailedPrecondition, "a newer information boundary is kept"); err != nil {
		return err
	}
	_, err = owner.PublishBoundaryPolicy(ctx, boundary(now.Add(time.Hour), "a**"))
	if err := refused("boundary bad pattern", err, connect.CodeInvalidArgument, "information boundary: rule \"secrets\": error parsing regexp: invalid nested repetition operator: `**`"); err != nil {
		return err
	}
	directions := func(at time.Time, from, to string) *relayv1.PublishBotDirectionsRequest {
		p, err := identity.Sign(&identityv1.BotDirectionPolicy{OwnerId: s.OwnerID, IssuedAt: timestamppb.New(at),
			Disabled: []*identityv1.BotDirection{{FromBotKey: from, ToBotKey: to}}}, dk)
		if err != nil {
			panic(err)
		}
		return &relayv1.PublishBotDirectionsRequest{BotDirections: &relayv1.BotDirections{Policy: p, DeviceCert: deviceCert}}
	}
	// The test kept a policy an hour ahead, with a device cert that no
	// longer verifies: its time stands all the same (工单 #297 条目 13).
	kept := &relayv1.BotDirections{Policy: signed(s.KeptDirections), DeviceCert: &identityv1.Signed{}}
	got, err := owner.GetBotDirections(ctx, &relayv1.GetBotDirectionsRequest{})
	if err != nil || !proto.Equal(got.BotDirections, kept) {
		return fmt.Errorf("bot directions kept by the test: %v %v", got, err)
	}
	_, err = owner.PublishBotDirections(ctx, directions(now, "c_a", "c_b"))
	if err := refused("older bot directions", err, connect.CodeFailedPrecondition, "a newer bot directions policy is kept"); err != nil {
		return err
	}
	pub := directions(now.Add(2*time.Hour), s.Client.ID, "m:"+s.Machine.ID+"/codex")
	if _, err := owner.PublishBotDirections(ctx, pub); err != nil {
		return fmt.Errorf("publish bot directions: %w", err)
	}
	_, err = owner.PublishBotDirections(ctx, directions(now.Add(90*time.Minute), "c_a", "c_b"))
	if err := refused("older bot directions", err, connect.CodeFailedPrecondition, "a newer bot directions policy is kept"); err != nil {
		return err
	}
	_, err = owner.PublishBotDirections(ctx, directions(now, "c_a", " "))
	if err := refused("bot directions empty key", err, connect.CodeInvalidArgument, "bot directions: empty bot key"); err != nil {
		return err
	}
	got, err = owner.GetBotDirections(ctx, &relayv1.GetBotDirectionsRequest{})
	if err != nil || !proto.Equal(got.BotDirections, pub.BotDirections) {
		return fmt.Errorf("bot directions kept: %v %v", got, err)
	}

	// The agent's contacts: itself and the machine, as the owner signed
	// them, with the boundary and the bot directions.
	cs, err := cbox.Contacts(ctx, &relayv1.ContactsRequest{})
	if err != nil {
		return fmt.Errorf("contacts: %w", err)
	}
	if !proto.Equal(cs.RootChain, rc) || cs.Boundary == nil || !proto.Equal(cs.BotDirections, pub.BotDirections) {
		return fmt.Errorf("contacts: chain, boundary or bot directions missing")
	}
	if _, err := trust.VerifyBoundary(cs.Boundary.Policy, cs.Boundary.DeviceCert); err != nil {
		return fmt.Errorf("contacts' boundary: %w", err)
	}
	var seen []string
	var machineKey []byte
	for _, c := range cs.Contacts {
		info, err := trust.VerifyContact(c)
		if err != nil {
			return fmt.Errorf("contact: %w", err)
		}
		seen = append(seen, info.Inbox+" "+info.Name+" "+info.Kind+" "+info.TakesMessages+" "+info.Tier)
		if info.Inbox == s.Machine.ID {
			machineKey = info.InboxKey
		}
	}
	want := []string{s.Client.ID + " 周报 bot cli poll pull", s.Machine.ID + "  machine session push"}
	if len(seen) != 2 || !(seen[0] == want[0] && seen[1] == want[1] || seen[0] == want[1] && seen[1] == want[0]) {
		return fmt.Errorf("contacts %q, want %q", seen, want)
	}
	online := map[string]bool{}
	for _, p := range cs.Presence {
		online[p.Inbox] = p.Online
	}
	if len(online) != 2 || !online[s.Machine.ID] || !online[s.Client.ID] {
		return fmt.Errorf("presence %v", cs.Presence)
	}

	// The machine watches its inbox.
	wctx, wcancel := context.WithCancel(ctx)
	defer wcancel()
	watch, err := mbox.Watch(wctx, &relayv1.WatchInboxRequest{})
	if err != nil {
		return fmt.Errorf("watch: %w", err)
	}
	next := func() (uint32, error) {
		if !watch.Receive() {
			return 0, fmt.Errorf("watch ended: %v", watch.Err())
		}
		return watch.Msg().Waiting, nil
	}
	if n, err := next(); err != nil || n != 0 {
		return fmt.Errorf("watch at first: %d %v", n, err)
	}

	// The agent sends a message sealed to the machine.
	body := &inboxv1.Message{MessageId: id(1), Subject: "周报", Text: "hello"}
	sealed, err := identity.SealMessage(machineKey, s.Machine.ID, id(1), body)
	if err != nil {
		return err
	}
	ring := "Claude Code"
	send := func(box relayv1connect.MessageServiceClient, m *relayv1.SealedMessage) error {
		_, err := box.Send(ctx, &relayv1.SendSealedRequest{Message: m})
		return err
	}
	msg := &relayv1.SealedMessage{Inbox: s.Machine.ID, MessageId: id(1), Sealed: sealed, Ring: &ring, Room: "room_abc"}
	if err := send(cbox, msg); err != nil {
		return fmt.Errorf("send: %w", err)
	}
	if n, err := next(); err != nil || n != 1 {
		return fmt.Errorf("watch after send: %d %v", n, err)
	}
	if err := send(cbox, msg); err != nil { // again: kept once
		return fmt.Errorf("send again: %w", err)
	}
	bad := func(what string, m *relayv1.SealedMessage, code connect.Code, text string) error {
		return refused(what, send(cbox, m), code, text)
	}
	long, bang := strings.Repeat("x", 201), "!!!"
	for _, c := range []struct {
		what string
		m    *relayv1.SealedMessage
		code connect.Code
		text string
	}{
		{"bad id", &relayv1.SealedMessage{Inbox: s.Machine.ID, MessageId: "msg_X", Sealed: sealed}, connect.CodeInvalidArgument, "a message has an id (msg_ and a ULID) and a sealed body"},
		{"no body", &relayv1.SealedMessage{Inbox: s.Machine.ID, MessageId: id(2)}, connect.CodeInvalidArgument, "a message has an id (msg_ and a ULID) and a sealed body"},
		{"too large", &relayv1.SealedMessage{Inbox: s.Machine.ID, MessageId: id(2), Sealed: make([]byte, 256<<10+1)}, connect.CodeInvalidArgument, "message too large"},
		{"long ring", &relayv1.SealedMessage{Inbox: s.Machine.ID, MessageId: id(2), Sealed: sealed, Ring: &long}, connect.CodeInvalidArgument, "a doorbell's name is short"},
		{"no inbox", &relayv1.SealedMessage{Inbox: "m_nobody", MessageId: id(2), Sealed: sealed}, connect.CodeNotFound, "no such inbox: m_nobody"},
		{"bad ring", &relayv1.SealedMessage{Inbox: s.Machine.ID, MessageId: id(2), Sealed: sealed, Ring: &bang}, connect.CodeInvalidArgument, "invalid doorbell name"},
	} {
		if err := bad(c.what, c.m, c.code, c.text); err != nil {
			return err
		}
	}
	err = send(mbox, &relayv1.SealedMessage{Inbox: s.Client.ID, MessageId: id(1), Sealed: sealed})
	if err := refused("another sender's id", err, connect.CodeAlreadyExists, "conflict: another sender's message has this id"); err != nil {
		return err
	}
	// Two more, one for no room ("room-x" is no room's id).
	for i, room := range []string{"", "room-x"} {
		m := &relayv1.SealedMessage{Inbox: s.Machine.ID, MessageId: id(2 + i), Sealed: sealed, Room: room}
		if err := send(cbox, m); err != nil {
			return fmt.Errorf("send %d: %w", 2+i, err)
		}
		if n, err := next(); err != nil || n != uint32(2+i) {
			return fmt.Errorf("watch after send %d: %d %v", 2+i, n, err)
		}
	}
	rw, err := owner.RoomWaiting(ctx, &relayv1.RoomWaitingRequest{Inbox: s.Machine.ID})
	if err != nil || len(rw.Rooms) != 1 || rw.Rooms[0].RoomId != "room_abc" || rw.Rooms[0].Messages != 1 || rw.Rooms[0].Since == nil {
		return fmt.Errorf("room waiting: %v %v", rw, err)
	}

	// The machine fetches: a peek leaves them waiting; a page of two takes
	// them, and says there is more.
	fetch := func(req *relayv1.FetchMessagesRequest) (*relayv1.FetchMessagesResponse, error) {
		r, err := mbox.Fetch(ctx, req)
		if err != nil {
			return nil, err
		}
		return r, nil
	}
	f, err := fetch(&relayv1.FetchMessagesRequest{Peek: true, Skip: 1})
	if err != nil || len(f.Messages) != 2 || f.More || f.Messages[0].MessageId != id(2) {
		return fmt.Errorf("peek: %v %v", f, err)
	}
	status := func(box relayv1connect.MessageServiceClient, ids ...string) (string, error) {
		r, err := box.Status(ctx, &relayv1.MessageStatusRequest{MessageIds: ids})
		if err != nil {
			return "", err
		}
		var out []string
		for _, st := range r.States {
			if st.State != "unknown" && st.At == nil {
				return "", fmt.Errorf("state of %s without a time", st.MessageId)
			}
			out = append(out, st.MessageId+"="+st.State)
		}
		return strings.Join(out, " "), nil
	}
	if st, err := status(cbox, id(1), id(9)); err != nil || st != id(1)+"=waiting "+id(9)+"=unknown" {
		return fmt.Errorf("status before fetch: %q %v", st, err)
	}
	f, err = fetch(&relayv1.FetchMessagesRequest{Limit: 2})
	if err != nil || len(f.Messages) != 2 || !f.More {
		return fmt.Errorf("fetch: %v %v", f, err)
	}
	m0 := f.Messages[0]
	if m0.MessageId != id(1) || m0.Inbox != s.Machine.ID || m0.Sender != s.Client.ID || m0.ReceivedAt == nil {
		return fmt.Errorf("fetched %v", m0)
	}
	open := &inboxv1.Message{}
	if err := identity.OpenMessage(mpriv, s.Machine.ID, id(1), m0.Sealed, open); err != nil || !proto.Equal(open, body) {
		return fmt.Errorf("open: %v %v", open, err)
	}
	if _, err := mbox.Take(ctx, &relayv1.TakeMessagesRequest{MessageIds: []string{id(3)}}); err != nil {
		return fmt.Errorf("take: %w", err)
	}
	if st, err := status(cbox, id(1), id(2), id(3)); err != nil || st != id(1)+"=taken "+id(2)+"=taken "+id(3)+"=taken" {
		return fmt.Errorf("status after fetch: %q %v", st, err)
	}
	if f, err := fetch(&relayv1.FetchMessagesRequest{}); err != nil || len(f.Messages) != 3 {
		return fmt.Errorf("taken ones wait: %v %v", f, err)
	}

	// Acknowledged: gone, their states kept.
	ack := func(acks ...*relayv1.MessageAck) error {
		_, err := mbox.Ack(ctx, &relayv1.AckMessagesRequest{Acks: acks})
		return err
	}
	a := func(id, outcome string) *relayv1.MessageAck {
		return &relayv1.MessageAck{MessageId: id, Outcome: outcome}
	}
	if err := refused("bad outcome", ack(a(id(1), "read")), connect.CodeInvalidArgument, "an outcome is handed, handled, held, refused or expired"); err != nil {
		return err
	}
	if err := refused("duplicate ack", ack(a(id(1), "handled"), a(id(1), "held")), connect.CodeInvalidArgument, "duplicate message id in ack batch"); err != nil {
		return err
	}
	if err := ack(a(id(1), "handled"), a(id(2), "held"), a(id(3), "handed")); err != nil {
		return fmt.Errorf("ack: %w", err)
	}
	if st, err := status(cbox, id(1), id(2), id(3)); err != nil || st != id(1)+"=handled "+id(2)+"=held "+id(3)+"=handed" {
		return fmt.Errorf("status after ack: %q %v", st, err)
	}
	if err := ack(a(id(2), "refused")); err != nil { // a held one's end
		return err
	}
	if f, err := fetch(&relayv1.FetchMessagesRequest{}); err != nil || len(f.Messages) != 0 {
		return fmt.Errorf("after ack: %v %v", f, err)
	}
	ids := make([]string, 101)
	for i := range ids {
		ids[i] = id(100 + i)
	}
	if _, err := status(cbox, ids...); refused("status of many", err, connect.CodeInvalidArgument, "at most 100 ids at once") != nil {
		return fmt.Errorf("status of 101: %v", err)
	}
	// The owner's ledger: at most 200, an unknown one's state without a
	// time.
	ls, err := owner.MessageStatus(ctx, &relayv1.MessageStatusRequest{MessageIds: []string{id(2), id(9)}})
	if err != nil || len(ls.States) != 2 || ls.States[0].State != "refused" || ls.States[0].At == nil ||
		ls.States[1].State != "unknown" || ls.States[1].At != nil {
		return fmt.Errorf("owner message status: %v %v", ls, err)
	}
	if _, err := mbox.Take(ctx, &relayv1.TakeMessagesRequest{MessageIds: make([]string, 1001)}); refused("take many", err, connect.CodeInvalidArgument, "too many ids at once") != nil {
		return fmt.Errorf("take of 1001: %v", err)
	}

	// From one inbox to another: 30 an hour. Three were sent; the 31st new
	// one is refused.
	for n := 4; ; n++ {
		err := send(cbox, &relayv1.SealedMessage{Inbox: s.Machine.ID, MessageId: id(n), Sealed: sealed})
		if n <= 30 && err != nil {
			return fmt.Errorf("send %d: %w", n, err)
		}
		if n == 31 {
			if err := refused("31st message", err, connect.CodeResourceExhausted, "too many messages: wait a while, or put them in one"); err != nil {
				return err
			}
			break
		}
		if _, err := next(); err != nil {
			return err
		}
	}
	return nil
}

func main() {
	b, err := os.ReadFile(os.Args[1])
	if err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(2)
	}
	var s Setup
	if err := json.Unmarshal(b, &s); err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(2)
	}
	// -go DATA_DIR: the same, against the Go relay on that data directory,
	// for what the Rust relay must do as it does.
	if len(os.Args) == 4 && os.Args[2] == "-go" {
		srv, err := relay.New(relay.Config{DataDir: os.Args[3], Logger: slog.New(slog.NewTextHandler(io.Discard, nil))})
		if err != nil {
			fmt.Fprintln(os.Stderr, "go relay:", err)
			os.Exit(1)
		}
		ln, err := net.Listen("tcp", "127.0.0.1:0")
		if err != nil {
			fmt.Fprintln(os.Stderr, err)
			os.Exit(1)
		}
		go http.Serve(ln, srv.Handler())
		s.URL = "http://" + ln.Addr().String()
		defer srv.Close()
	}
	if err := run(&s); err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
}
