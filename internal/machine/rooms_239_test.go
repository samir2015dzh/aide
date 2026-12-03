package machine

import (
	"context"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"testing"
	"time"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	inboxv1 "github.com/samir2015dzh/aide/gen/go/aide/inbox/v1"
	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/pkg/identity"
)

// codingRoom is a room of one coding agent here (fake, in project demo),
// woken only when named: the room and the agent's bot key.
func codingRoom(t *testing.T, n *Machine, id string) (*machinev1.Room, string) {
	t.Helper()
	sign, _ := roomTrust(t, n)
	key := "m:" + n.machineID + "/fake"
	charter, cert := sign(&identityv1.RoomCharter{RoomId: id, HostMachineId: n.machineID, Members: []*identityv1.RoomCharterMember{{MachineId: n.machineID, Agent: "fake", ProjectId: "demo"}}})
	r, err := n.CreateRoom(&machinev1.CreateRoomRequest{Name: "修", Members: []*machinev1.CreateRoomMember{{BotKey: key, ProjectId: "demo", Name: "Fake"}}, Charter: charter, CharterDeviceCert: cert})
	if err != nil {
		t.Fatal(err)
	}
	return r, key
}

// roomSession is the session a room's coding agent talks in.
func roomSession(t *testing.T, n *Machine, roomID, key string) string {
	t.Helper()
	for _, r := range n.ListRooms().Rooms {
		if r.RoomId == roomID {
			if m := memberOf(r, key); m != nil {
				return m.SessionId
			}
		}
	}
	return ""
}

// waitStatus waits for a session to reach status.
func waitStatus(t *testing.T, n *Machine, id string, status sessionv1.SessionStatus) {
	t.Helper()
	deadline := time.Now().Add(15 * time.Second)
	for {
		s, err := n.sessions.Get(&Principal{Kind: PrincipalOwner}, id)
		if err == nil && s.Status == status {
			return
		}
		if time.Now().After(deadline) {
			t.Fatalf("session %s is %v, waiting for %v", id, s.GetStatus(), status)
		}
		time.Sleep(10 * time.Millisecond)
	}
}

// 工单 #239 R-01: copies taken and never settled (a direct room's agent
// answering two of the owner's messages without saying which) held their
// place forever: eight of them, and no room here woke anyone again. One
// taken a day ago and not answered holds no place.
func TestR01TakenCopiesAgeOut(t *testing.T) {
	h := newHarness(t, Limits{})
	n := h.n
	ctx := context.Background()
	n.mu.Lock()
	for i := range 5 {
		id := fmt.Sprintf("c_%02d", i)
		n.grants = append(n.grants, &identityv1.Grant{GrantId: "g" + id, ClientId: id, ClientLabel: "Bot " + id, MachineIds: []string{"*"}})
	}
	n.mu.Unlock()
	b := n.roomBook()
	var mu sync.Mutex
	var sent []*inboxv1.Message
	b.send = func(m *inboxv1.Message) error { mu.Lock(); sent = append(sent, m); mu.Unlock(); return nil }
	b.states = func(_ context.Context, ids []string) (map[string]string, error) {
		out := map[string]string{}
		for _, id := range ids {
			out[id] = "taken"
		}
		return out, nil
	}
	post := func(room, text string) *machinev1.RoomMessage {
		t.Helper()
		m, err := n.PostRoomMessage(ctx, &machinev1.PostRoomMessageRequest{RoomId: room, Text: text})
		if err != nil {
			t.Fatal(err)
		}
		return m
	}
	for i := range 4 {
		c := fmt.Sprintf("c_%02d", i)
		r, err := n.OpenDirectRoom(c)
		if err != nil {
			t.Fatal(err)
		}
		post(r.RoomId, "A")
		post(r.RoomId, "B")
		n.roomTick(ctx, time.Now()) // the agent took both
		for _, text := range []string{"about A", "about B"} {
			if got := n.takeRoomLetter(&inboxv1.Message{MessageId: newID("msg_"), To: &inboxv1.Address{Inbox: n.machineID, Session: r.RoomId}, Text: text}, &identity.ContactInfo{Inbox: c}); got != "handled" {
				t.Fatalf("takeRoomLetter: %s", got)
			}
		}
	}
	r, err := n.OpenDirectRoom("c_04")
	if err != nil {
		t.Fatal(err)
	}
	if m := post(r.RoomId, "在吗"); m.Deliveries[0].State != machinev1.RoomDeliveryState_ROOM_DELIVERY_STATE_QUEUED {
		t.Fatalf("eight at work, a ninth: %v", m.Deliveries[0])
	}
	n.roomTick(ctx, time.Now().Add(480*time.Hour))
	if d := roomMsgs(t, n, r.RoomId)[0].Deliveries[0]; d.State != machinev1.RoomDeliveryState_ROOM_DELIVERY_STATE_SENT {
		t.Fatalf("twenty days on, still waiting for a place: %v", d)
	}
}

// 工单 #239 R-02: a room's second wake for a coding agent whose turn is
// under way (here: waiting on its question) went into that turn; the one
// turn's end answered the first, and every answer after was put down as
// the answer to the message before it. Each wake has a turn of its own.
func TestR02EachWakeItsOwnTurn(t *testing.T) {
	h := newHarness(t, Limits{})
	n := h.n
	ctx := context.Background()
	r, key := codingRoom(t, n, "room_01r02")
	post := func(text string) *machinev1.RoomMessage {
		t.Helper()
		m, err := n.PostRoomMessage(ctx, &machinev1.PostRoomMessageRequest{RoomId: r.RoomId, Text: text, Mentions: []string{key}})
		if err != nil {
			t.Fatal(err)
		}
		return m
	}
	m1 := post("ask 确认|要继续吗|是,否")
	sid := roomSession(t, n, r.RoomId, key)
	waitStatus(t, n, sid, sessionv1.SessionStatus_SESSION_STATUS_WAITING_INPUT)
	m2 := post("say 二")
	// The owner answers the question in the session (an error: the room's word answered it).
	n.sessions.AnswerQuestion(ctx, &Principal{Kind: PrincipalOwner}, &sessionv1.AnswerQuestionRequest{SessionId: sid, Answers: []*sessionv1.Answer{{Selected: []string{"是"}}}})
	waitRoom(t, n, r.RoomId, key, "answer: 是")
	waitStatus(t, n, sid, sessionv1.SessionStatus_SESSION_STATUS_IDLE)
	m3 := post("say 三")
	if got := waitRoom(t, n, r.RoomId, key, "三"); got.InReplyTo != m3.MessageId {
		t.Fatalf("三 answers %s; the third message is %s, the second %s", got.InReplyTo, m3.MessageId, m2.MessageId)
	}
	if got := waitRoom(t, n, r.RoomId, key, "二"); got.InReplyTo != m2.MessageId {
		t.Fatalf("二 answers %s, not the second message %s", got.InReplyTo, m2.MessageId)
	}
	for _, m := range roomMsgs(t, n, r.RoomId) {
		if m.MessageId == m1.MessageId || m.MessageId == m2.MessageId || m.MessageId == m3.MessageId {
			if d := m.Deliveries[0]; d.State != machinev1.RoomDeliveryState_ROOM_DELIVERY_STATE_REPLIED {
				t.Fatalf("%q: %v", m.Text, d)
			}
		}
	}
	b := n.roomBook()
	b.mu.Lock()
	l := *b.links[sid]
	b.mu.Unlock()
	if l.Wake != "" || len(l.Wakes) != 0 || len(l.Held) != 0 {
		t.Fatalf("wakes left over: %+v", l)
	}
}

// 工单 #239 R-03: a room's letter was expanded as the owner's prompt: a
// #s_ that names no session failed the wake and threw the member's session
// away; one that names a session put its result in the letter, on nothing
// but the room's words. The letter goes as it is.
func TestR03RoomLetterNotExpanded(t *testing.T) {
	h := newHarness(t, Limits{})
	n := h.n
	ctx := context.Background()
	other := h.start("say 机密结果")
	h.wait(other, idle)
	r, key := codingRoom(t, n, "room_01r03")
	post := func(text string) *machinev1.RoomMessage {
		t.Helper()
		m, err := n.PostRoomMessage(ctx, &machinev1.PostRoomMessageRequest{RoomId: r.RoomId, Text: text, Mentions: []string{key}})
		if err != nil {
			t.Fatal(err)
		}
		return m
	}
	post("say 一 #" + other)
	waitRoom(t, n, r.RoomId, key, "一")
	if p := h.rec.spec(-1).Prompt; strings.Contains(p, "机密结果") || strings.Contains(p, "Referenced session") {
		t.Fatalf("another session's result in the letter:\n%s", p)
	}
	sid := roomSession(t, n, r.RoomId, key)
	waitStatus(t, n, sid, sessionv1.SessionStatus_SESSION_STATUS_IDLE)
	m := post("say 二 #s_nosuchsession")
	if d := m.Deliveries[0]; d.State != machinev1.RoomDeliveryState_ROOM_DELIVERY_STATE_TAKEN {
		t.Fatalf("a #s_ naming no session: %v", d)
	}
	if got := waitRoom(t, n, r.RoomId, key, "二"); got.InReplyTo != m.MessageId {
		t.Fatalf("its answer: %v", got)
	}
	if s := roomSession(t, n, r.RoomId, key); s != sid {
		t.Fatalf("the member's session %s became %s", sid, s)
	}
	if h.rec.count() != 2 {
		t.Fatalf("%d sessions started", h.rec.count())
	}
}

// 工单 #239 R-04: a reply for a room's host that could not be sent while
// the relay was away was tried three times in 15 seconds and dropped. It
// waits, and goes once the relay is back.
func TestR04RoomReplyWaitsForTheRelay(t *testing.T) {
	h := newHarness(t, Limits{})
	n := h.n
	ctx := context.Background()
	b := n.roomBook()
	var mu sync.Mutex
	up, tries := false, 0
	var sent []*inboxv1.Message
	b.send = func(m *inboxv1.Message) error {
		mu.Lock()
		defer mu.Unlock()
		tries++
		if !up {
			return errNotConnected
		}
		sent = append(sent, m)
		return nil
	}
	b.states = func(_ context.Context, ids []string) (map[string]string, error) {
		mu.Lock()
		defer mu.Unlock()
		if !up {
			return nil, errNotConnected
		}
		out := map[string]string{}
		for _, id := range ids {
			out[id] = "unknown"
			for _, m := range sent {
				if m.MessageId == id {
					out[id] = "waiting"
				}
			}
		}
		return out, nil
	}
	n.roomReply("m_host", "room_x", "s1", "fake", "w1", "做完了", "")
	for deadline := time.Now().Add(5 * time.Second); ; time.Sleep(10 * time.Millisecond) {
		mu.Lock()
		tried := tries
		mu.Unlock()
		if tried > 0 {
			break
		}
		if time.Now().After(deadline) {
			t.Fatal("never tried")
		}
	}
	n.roomTick(ctx, time.Now()) // still away
	mu.Lock()
	up = true
	mu.Unlock()
	n.roomTick(ctx, time.Now())
	mu.Lock()
	got := len(sent)
	mu.Unlock()
	if got != 1 || sent[0].RoomReply.GetWakeId() != "w1" {
		t.Fatalf("relay back: %d sent", got)
	}
	if out := n.roomOutboxInStatus(); len(out) != 1 || out[0].RoomId != "room_x" {
		t.Fatalf("it waits for its host: %v", out)
	}
	n.roomTick(ctx, time.Now())
	mu.Lock()
	got = len(sent)
	mu.Unlock()
	if got != 1 {
		t.Fatalf("sent again: %d", got)
	}
}

// 工单 #239 R-05: two wakes for one member that came before its session was
// made each made one. The second waits for the first's.
func TestR05OneSessionPerMember(t *testing.T) {
	h := newHarness(t, Limits{})
	n := h.n
	ctx := context.Background()
	room := &machinev1.Room{RoomId: "room_01r05", Name: "并发"}
	mem := &machinev1.RoomMember{BotKey: "m:" + n.machineID + "/fake", Agent: "fake", ProjectId: "demo", MachineId: n.machineID}
	entered, second := make(chan struct{}), make(chan struct{})
	release := make(chan struct{})
	var calls int
	var mu sync.Mutex
	account := n.sessions.account
	n.sessions.account = func(agent string) string {
		mu.Lock()
		calls++
		c := calls
		mu.Unlock()
		switch c {
		case 1:
			close(entered)
			<-release // the first start, before its session is known
		case 2:
			close(second)
		}
		if account != nil {
			return account(agent)
		}
		return ""
	}
	errs := make(chan error, 2)
	go func() { errs <- n.roomWakeHere(ctx, room, mem, "say 一", "w1", n.machineID) }()
	<-entered
	go func() { errs <- n.roomWakeHere(ctx, room, mem, "say 二", "w2", n.machineID) }()
	select {
	case <-second: // it went on to start one of its own
	case <-time.After(time.Second): // it waits
	}
	close(release)
	for range 2 {
		if err := <-errs; err != nil {
			t.Fatal(err)
		}
	}
	b := n.roomBook()
	b.mu.Lock()
	var sids []string
	for id, l := range b.links {
		if l.Room == room.RoomId {
			sids = append(sids, id)
		}
	}
	b.mu.Unlock()
	if len(sids) != 1 {
		t.Fatalf("%d sessions for one member: %v", len(sids), sids)
	}
	// The second wake went as a turn of its own after the first.
	for deadline := time.Now().Add(15 * time.Second); ; time.Sleep(10 * time.Millisecond) {
		b.mu.Lock()
		l := *b.links[sids[0]]
		b.mu.Unlock()
		if l.Wake == "" && len(l.Held) == 0 {
			break
		}
		if time.Now().After(deadline) {
			t.Fatalf("wakes left: %+v", l)
		}
	}
	waitStatus(t, n, sids[0], sessionv1.SessionStatus_SESSION_STATUS_IDLE)
	if c := h.rec.count(); c != 1 {
		t.Fatalf("%d agent processes started", c)
	}
}

// 工单 #239 R-L03: the agent was woken, its wake then failed to be written
// down: the copy is not failed for that.
func TestRL03WokenThoughLinksNotWritten(t *testing.T) {
	h := newHarness(t, Limits{})
	n := h.n
	ctx := context.Background()
	r, key := codingRoom(t, n, "room_01rl03")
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
	waitStatus(t, n, roomSession(t, n, r.RoomId, key), sessionv1.SessionStatus_SESSION_STATUS_IDLE)
	// links.json can't be written any more.
	if err := os.Mkdir(filepath.Join(n.roomBook().dir, "links.json.tmp"), 0o700); err != nil {
		t.Fatal(err)
	}
	m := post("say 二")
	if d := m.Deliveries[0]; d.State != machinev1.RoomDeliveryState_ROOM_DELIVERY_STATE_TAKEN {
		t.Fatalf("woken, said failed: %v", d)
	}
	waitRoom(t, n, r.RoomId, key, "二")
}

// 工单 #239 R-L04: a room deleted left its sessions' links behind.
func TestRL04DeleteRoomForgetsLinks(t *testing.T) {
	h := newHarness(t, Limits{})
	n := h.n
	ctx := context.Background()
	r, key := codingRoom(t, n, "room_01rl04")
	if _, err := n.PostRoomMessage(ctx, &machinev1.PostRoomMessageRequest{RoomId: r.RoomId, Text: "say 一", Mentions: []string{key}}); err != nil {
		t.Fatal(err)
	}
	waitRoom(t, n, r.RoomId, key, "一")
	if err := n.DeleteRoom(r.RoomId); err != nil {
		t.Fatal(err)
	}
	b := n.roomBook()
	b.mu.Lock()
	defer b.mu.Unlock()
	for id, l := range b.links {
		if l.Room == r.RoomId {
			t.Fatalf("link %s left for a deleted room", id)
		}
	}
	raw, err := os.ReadFile(filepath.Join(b.dir, "links.json"))
	if err != nil || strings.Contains(string(raw), r.RoomId) {
		t.Fatalf("links.json: %s %v", raw, err)
	}
}

// 工单 #239 R-02: a wake a session here is said to be at work on, though no
// turn for it is coming (left over from before, or its turn's end lost to a
// restart), keeps none held behind it waiting for good: once the session
// has had no turn under way a while, it is let go and the held one goes.
func TestR02LeftoverWakeLetGo(t *testing.T) {
	h := newHarness(t, Limits{})
	n := h.n
	ctx := context.Background()
	r, key := codingRoom(t, n, "room_01r02b")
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
	b := n.roomBook()
	b.mu.Lock()
	b.links[sid].pushWake("msg_leftover")
	b.mu.Unlock()
	m := post("say 二")
	n.roomTick(ctx, time.Now()) // just now at work: it may yet end
	b.mu.Lock()
	held := len(b.links[sid].Held)
	b.mu.Unlock()
	if held != 1 {
		t.Fatalf("%d held", held)
	}
	n.roomTick(ctx, time.Now().Add(roomStaleWake+time.Second))
	if got := waitRoom(t, n, r.RoomId, key, "二"); got.InReplyTo != m.MessageId {
		t.Fatalf("its answer: %v", got)
	}
}
