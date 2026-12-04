package machine

import (
	"context"
	"strings"
	"testing"
	"time"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	inboxv1 "github.com/samir2015dzh/aide/gen/go/aide/inbox/v1"
	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/pkg/identity"
)

// roomLinks are a machine's session links for a room, copied.
func roomLinks(n *Machine, roomID string) map[string]roomLink {
	b := n.roomBook()
	b.mu.Lock()
	defer b.mu.Unlock()
	out := map[string]roomLink{}
	for id, l := range b.links {
		if l.Room == roomID {
			out[id] = *l
		}
	}
	return out
}

// 工单 #239 (R-L04 across machines): a room its host deletes leaves no
// links, nor wakes held for them, on its members' machines: the host tells
// each, and its sessions there talk for the room no more.
func TestRoomDeletedOnMemberMachines239(t *testing.T) {
	host, member := newHarness(t, Limits{}), newHarness(t, Limits{})
	ctx := context.Background()
	sign, _ := roomTrust(t, host.n, member.n)
	asMachine := func(n *Machine) *identity.ContactInfo {
		return &identity.ContactInfo{Inbox: n.machineID, Kind: "machine"}
	}
	host.n.roomBook().send = func(m *inboxv1.Message) error {
		if m.To.Inbox == member.n.machineID {
			go member.n.takeRoomWake(ctx, m, asMachine(host.n))
		}
		return nil
	}
	member.n.roomBook().send = func(m *inboxv1.Message) error {
		if m.RoomReply != nil {
			go host.n.takeRoomLetter(m, asMachine(member.n))
		}
		return nil
	}
	key := "m:" + member.n.machineID + "/fake"
	charter, cert := sign(&identityv1.RoomCharter{RoomId: "room_01deleted", HostMachineId: host.n.machineID,
		Members: []*identityv1.RoomCharterMember{{MachineId: member.n.machineID, Agent: "fake", ProjectId: "demo"}}})
	r, err := host.n.CreateRoom(&machinev1.CreateRoomRequest{Name: "两台", Members: []*machinev1.CreateRoomMember{{BotKey: key, ProjectId: "demo", Name: "Fake · other"}}, Charter: charter, CharterDeviceCert: cert})
	if err != nil {
		t.Fatal(err)
	}
	post := func(text string) {
		t.Helper()
		if _, err := host.n.PostRoomMessage(ctx, &machinev1.PostRoomMessageRequest{RoomId: r.RoomId, Text: text, Mentions: []string{key}}); err != nil {
			t.Fatal(err)
		}
	}
	post("ask 确认|要继续吗|是,否")
	var sid string
	for deadline := time.Now().Add(15 * time.Second); sid == ""; time.Sleep(10 * time.Millisecond) {
		for id := range roomLinks(member.n, r.RoomId) {
			sid = id
		}
		if time.Now().After(deadline) {
			t.Fatal("no session on the member machine")
		}
	}
	waitStatus(t, member.n, sid, sessionv1.SessionStatus_SESSION_STATUS_WAITING_INPUT)
	post("say 二")
	for deadline := time.Now().Add(15 * time.Second); len(roomLinks(member.n, r.RoomId)[sid].Held) != 1; time.Sleep(10 * time.Millisecond) {
		if time.Now().After(deadline) {
			t.Fatalf("not held: %+v", roomLinks(member.n, r.RoomId))
		}
	}
	if err := host.n.DeleteRoom(r.RoomId); err != nil {
		t.Fatal(err)
	}
	for deadline := time.Now().Add(5 * time.Second); len(roomLinks(member.n, r.RoomId)) != 0; time.Sleep(10 * time.Millisecond) {
		if time.Now().After(deadline) {
			t.Fatalf("left on the member machine: %+v", roomLinks(member.n, r.RoomId))
		}
	}
	// Its turn for the room ends; nothing held goes.
	waitStatus(t, member.n, sid, sessionv1.SessionStatus_SESSION_STATUS_IDLE)
}

// 工单 #239 (R-04 across a restart): a reply for a room's host not handed
// to the post office yet is kept on disk, and goes after a restart.
func TestRoomReplyKeptAcrossRestart239(t *testing.T) {
	h := newHarness(t, Limits{})
	n := h.n
	ctx := context.Background()
	b := n.roomBook()
	tried := make(chan struct{}, 1)
	b.send = func(*inboxv1.Message) error {
		select {
		case tried <- struct{}{}:
		default:
		}
		return errNotConnected
	}
	n.roomReply("m_host", "room_x", "s1", "fake", "w1", "做完了", "")
	<-tried
	// aided restarts: the rooms are read again from disk.
	var sent []*inboxv1.Message
	again := &roomBook{dir: b.dir, rooms: map[string]*roomState{}, links: map[string]*roomLink{}, outbox: map[string]*roomOut{}, woken: map[string]time.Time{}, starting: map[string]chan struct{}{},
		send:   func(m *inboxv1.Message) error { sent = append(sent, m); return nil },
		states: func(context.Context, []string) (map[string]string, error) { return map[string]string{}, nil },
		reach:  b.reach}
	again.load(n)
	n.roomsBook = again
	if out := n.roomOutboxInStatus(); len(out) != 1 || out[0].RoomId != "room_x" {
		t.Fatalf("after a restart: %v", out)
	}
	n.roomTick(ctx, time.Now())
	if len(sent) != 1 || sent[0].RoomReply.GetWakeId() != "w1" || sent[0].Text != "做完了" {
		t.Fatalf("sent after the restart: %v", sent)
	}
}

// 工单 #239 (R-01, a turn cut short): a coding agent here whose turn for a
// room is interrupted settles its copy as not answered, said so; it holds
// no place.
func TestRoomInterruptedTurnSettles239(t *testing.T) {
	h := newHarness(t, Limits{})
	n := h.n
	ctx := context.Background()
	r, key := codingRoom(t, n, "room_01interrupt")
	m, err := n.PostRoomMessage(ctx, &machinev1.PostRoomMessageRequest{RoomId: r.RoomId, Text: "sleep 30s", Mentions: []string{key}})
	if err != nil {
		t.Fatal(err)
	}
	sid := roomSession(t, n, r.RoomId, key)
	waitStatus(t, n, sid, sessionv1.SessionStatus_SESSION_STATUS_RUNNING)
	if _, err := n.sessions.Interrupt(ctx, &Principal{Kind: PrincipalOwner}, sid); err != nil {
		t.Fatal(err)
	}
	var d *machinev1.RoomDelivery
	for deadline := time.Now().Add(15 * time.Second); ; time.Sleep(10 * time.Millisecond) {
		for _, x := range roomMsgs(t, n, r.RoomId) {
			if x.MessageId == m.MessageId {
				d = x.Deliveries[0]
			}
		}
		if d.State != machinev1.RoomDeliveryState_ROOM_DELIVERY_STATE_TAKEN {
			break
		}
		if time.Now().After(deadline) {
			t.Fatalf("still taken after the interrupt: %v", d)
		}
	}
	if d.State != machinev1.RoomDeliveryState_ROOM_DELIVERY_STATE_FAILED || !strings.Contains(d.Reason, "打断") {
		t.Fatalf("interrupted: %v", d)
	}
	b := n.roomBook()
	b.mu.Lock()
	busy := b.busy()
	b.mu.Unlock()
	if busy != 0 {
		t.Fatalf("%d at work", busy)
	}
}

// 工单 #239 (R-02, the owner in the session): a room's wake that comes while
// the owner's own turn in the room's session is under way (here: its
// question) is not taken into that turn: it goes as a turn of its own after.
func TestRoomWakeWaitsForOwnersTurn239(t *testing.T) {
	h := newHarness(t, Limits{})
	n := h.n
	ctx := context.Background()
	r, key := codingRoom(t, n, "room_01ownerturn")
	post := func(text string) *machinev1.RoomMessage {
		t.Helper()
		m, err := n.PostRoomMessage(ctx, &machinev1.PostRoomMessageRequest{RoomId: r.RoomId, Text: text, Mentions: []string{key}})
		if err != nil {
			t.Fatal(err)
		}
		return m
	}
	post("say 一")
	waitRoom(t, n, r.RoomId, key, "一")
	sid := roomSession(t, n, r.RoomId, key)
	waitStatus(t, n, sid, sessionv1.SessionStatus_SESSION_STATUS_IDLE)
	owner := &Principal{Kind: PrincipalOwner}
	if _, err := n.sessions.Send(ctx, owner, sid, "ask 确认|要继续吗|是,否", nil); err != nil {
		t.Fatal(err)
	}
	waitStatus(t, n, sid, sessionv1.SessionStatus_SESSION_STATUS_WAITING_INPUT)
	m := post("say 二")
	n.sessions.AnswerQuestion(ctx, owner, &sessionv1.AnswerQuestionRequest{SessionId: sid, Answers: []*sessionv1.Answer{{Selected: []string{"是"}}}})
	if got := waitRoom(t, n, r.RoomId, key, "二"); got.InReplyTo != m.MessageId || strings.Contains(got.Text, "answer:") {
		t.Fatalf("its answer: %v", got)
	}
	for _, x := range roomMsgs(t, n, r.RoomId) {
		if strings.Contains(x.Text, "answer:") {
			t.Fatalf("the owner's own turn put in the room: %v", x)
		}
	}
}

// 工单 #239 (R-02, section 7.2): a message the owner sends in a room's
// session while a turn for the room is under way is not taken into that
// turn: the room gets that turn's answer only, and the owner's message
// gets a turn of its own after it, whose answer stays in the session. Both
// for the turn that made the session and for one in it.
func TestRoomTurnKeepsOwnersMessageOut239(t *testing.T) {
	h := newHarness(t, Limits{})
	n := h.n
	ctx := context.Background()
	r, key := codingRoom(t, n, "room_01ownermsg")
	owner := &Principal{Kind: PrincipalOwner}
	sid := ""
	events := func() []*sessionv1.SessionEvent {
		var out []*sessionv1.SessionEvent
		n.sessions.Stream(ctx, owner, &sessionv1.StreamEventsRequest{SessionId: sid}, func(e *sessionv1.SessionEvent) error {
			out = append(out, e)
			return nil
		})
		return out
	}
	for i, word := range []string{"一", "二"} {
		m, err := n.PostRoomMessage(ctx, &machinev1.PostRoomMessageRequest{RoomId: r.RoomId, Text: "say 开始" + word + "\nsleep 2s\nsay 房间回答" + word, Mentions: []string{key}})
		if err != nil {
			t.Fatal(err)
		}
		waitFor(t, "the room's turn under way", func() bool {
			if sid == "" {
				sid = roomSession(t, n, r.RoomId, key)
			}
			if sid == "" {
				return false
			}
			for _, e := range events() {
				if a := e.GetAgentMessage(); a != nil && a.Text == "开始"+word {
					return true
				}
			}
			return false
		})
		if _, err := n.sessions.Send(ctx, owner, sid, "say 所有者"+word, nil); err != nil {
			t.Fatal(err)
		}
		// Its answer (the room's earlier words come with the letter, and the fake agent runs them too).
		var got *machinev1.RoomMessage
		waitFor(t, "the room's answer", func() bool {
			for _, x := range roomMsgs(t, n, r.RoomId) {
				if x.From == key && x.InReplyTo == m.MessageId {
					got = x
				}
			}
			return got != nil
		})
		if !strings.Contains(got.Text, "房间回答") || strings.Contains(got.Text, "所有者") {
			t.Fatalf("round %d: the room's answer: %v", i, got)
		}
		waitFor(t, "the owner's own turn", func() bool {
			for _, e := range events() {
				if tc := e.GetTurnCompleted(); tc != nil && tc.Result == "所有者"+word {
					return true
				}
			}
			return false
		})
		waitStatus(t, n, sid, sessionv1.SessionStatus_SESSION_STATUS_IDLE)
	}
	for _, x := range roomMsgs(t, n, r.RoomId) {
		if strings.Contains(x.Text, "所有者") {
			t.Fatalf("the owner's message put in the room: %v", x)
		}
	}
}
