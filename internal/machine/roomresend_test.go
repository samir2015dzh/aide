package machine

import (
	"context"
	"fmt"
	"path/filepath"
	"strings"
	"sync"
	"testing"
	"time"

	"connectrpc.com/connect"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	inboxv1 "github.com/samir2015dzh/aide/gen/go/aide/inbox/v1"
	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

const (
	delFailed = machinev1.RoomDeliveryState_ROOM_DELIVERY_STATE_FAILED
	delSent   = machinev1.RoomDeliveryState_ROOM_DELIVERY_STATE_SENT
)

// resendHarness: a machine whose personal agents' inboxes fail while down
// says so, each wake send counted by inbox (async FYI copies tracked separately
// so tests asserting wake/resend counts never race with tellOthers, 工单 #253).
type resendHarness struct {
	n    *Machine
	mu   sync.Mutex
	down map[string]bool
	sent map[string]int
	fyi  map[string]int
}

func newResendHarness(t *testing.T, agents ...string) *resendHarness {
	h := &resendHarness{n: newHarness(t, Limits{}).n, down: map[string]bool{}, sent: map[string]int{}, fyi: map[string]int{}}
	h.n.mu.Lock()
	for _, a := range agents {
		h.n.grants = append(h.n.grants, &identityv1.Grant{GrantId: "g_" + a, ClientId: a, ClientLabel: "Agent " + a, MachineIds: []string{"*"}})
	}
	h.n.mu.Unlock()
	h.n.roomBook().send = func(m *inboxv1.Message) error {
		h.mu.Lock()
		defer h.mu.Unlock()
		if h.down[m.To.Inbox] {
			return fmt.Errorf("%s has no inbox yet: %w", m.To.Inbox, errNoInbox)
		}
		if m.Fyi {
			h.fyi[m.To.Inbox]++
			return nil
		}
		h.sent[m.To.Inbox]++
		return nil
	}
	return h
}

func (h *resendHarness) set(inbox string, down bool) {
	h.mu.Lock()
	h.down[inbox] = down
	h.mu.Unlock()
}

func (h *resendHarness) count(inbox string) int {
	h.mu.Lock()
	defer h.mu.Unlock()
	return h.sent[inbox]
}

// The owner's screenshot (工单 #233): a light chat that failed when the agent
// had no inbox yet, the agent reachable since (a later message went through),
// 重发 tapped. It is sent again in its place, to the agent as it is now: the
// same message, delivered, the failure gone from it, at the end of the room;
// not a copy beside a message failed for good.
func TestResendInPlace(t *testing.T) {
	h := newResendHarness(t, "c_wmexon2lzsr2bmydpo3n4uka")
	n, ctx := h.n, context.Background()
	r, err := n.OpenDirectRoom("c_wmexon2lzsr2bmydpo3n4uka")
	if err != nil {
		t.Fatal(err)
	}
	h.set("c_wmexon2lzsr2bmydpo3n4uka", true)
	old, err := n.PostRoomMessage(ctx, &machinev1.PostRoomMessageRequest{RoomId: r.RoomId, Text: "测试", IdempotencyKey: "k1", LightChat: true})
	if err != nil || old.Deliveries[0].State != delFailed {
		t.Fatalf("first: %v %v", old, err)
	}
	h.set("c_wmexon2lzsr2bmydpo3n4uka", false)
	later, err := n.PostRoomMessage(ctx, &machinev1.PostRoomMessageRequest{RoomId: r.RoomId, Text: "测试", IdempotencyKey: "k2", LightChat: true})
	if err != nil || later.Deliveries[0].State != delSent {
		t.Fatalf("later: %v %v", later, err)
	}

	tapped := time.Now()
	again, err := n.PostRoomMessage(ctx, &machinev1.PostRoomMessageRequest{RoomId: r.RoomId, ResendOf: old.MessageId, IdempotencyKey: "k3"})
	if err != nil {
		t.Fatal(err)
	}
	if again.MessageId != old.MessageId || len(again.Deliveries) != 1 || again.Deliveries[0].State != delSent || again.Deliveries[0].Reason != "" {
		t.Fatalf("sent again: %v", again)
	}
	if again.Deliveries[0].CopyId == old.Deliveries[0].CopyId || !again.LightChat || again.Text != "测试" {
		t.Fatalf("its copy, as it was said: %v", again)
	}
	// Its time is the tap's, not the first send's. Two posts a moment apart can
	// read the same on a coarse clock (Windows, 工单 #299), so the facts are that
	// it is not before the tap nor before the later message; where it stands in
	// the room is the list's order, checked next.
	if at := again.At.AsTime(); at.Before(tapped) || at.Before(later.At.AsTime()) {
		t.Fatalf("now: %v, tapped %v, the later one %v", at, tapped, later.At.AsTime())
	}
	l, _ := n.ListRoomMessages(&machinev1.ListRoomMessagesRequest{RoomId: r.RoomId})
	if len(l.Messages) != 2 || l.Messages[0].MessageId != later.MessageId || l.Messages[1].MessageId != old.MessageId {
		t.Fatalf("the room: %v", l.Messages)
	}
	if l.Room.SeenMessageId != old.MessageId {
		t.Fatalf("seen: %q", l.Room.SeenMessageId)
	}
	if got := h.count("c_wmexon2lzsr2bmydpo3n4uka"); got != 2 {
		t.Fatalf("sent %d times, want 2", got)
	}
	// The same tap twice: once.
	if x, err := n.PostRoomMessage(ctx, &machinev1.PostRoomMessageRequest{RoomId: r.RoomId, ResendOf: old.MessageId, IdempotencyKey: "k3"}); err != nil || x.MessageId != old.MessageId {
		t.Fatalf("again with the same key: %v %v", x, err)
	}
	if got := h.count("c_wmexon2lzsr2bmydpo3n4uka"); got != 2 {
		t.Fatalf("sent %d times after the same key, want 2", got)
	}
	// Delivered, nothing to send again.
	if _, err := n.PostRoomMessage(ctx, &machinev1.PostRoomMessageRequest{RoomId: r.RoomId, ResendOf: old.MessageId, IdempotencyKey: "k4"}); connect.CodeOf(err) != connect.CodeFailedPrecondition {
		t.Fatalf("delivered, sent again: %v", err)
	}
	if _, err := n.PostRoomMessage(ctx, &machinev1.PostRoomMessageRequest{RoomId: r.RoomId, ResendOf: "msg_nope"}); connect.CodeOf(err) != connect.CodeNotFound {
		t.Fatalf("no such message: %v", err)
	}
}

// Still unreachable: sent again, it fails again, in words, and stays one
// message (at the end), not one more each tap.
func TestResendStillFailing(t *testing.T) {
	h := newResendHarness(t, "c_a")
	n, ctx := h.n, context.Background()
	r, _ := n.OpenDirectRoom("c_a")
	h.set("c_a", true)
	m, _ := n.PostRoomMessage(ctx, &machinev1.PostRoomMessageRequest{RoomId: r.RoomId, Text: "在吗"})
	for range 2 {
		again, err := n.PostRoomMessage(ctx, &machinev1.PostRoomMessageRequest{RoomId: r.RoomId, ResendOf: m.MessageId})
		if err != nil || again.MessageId != m.MessageId || len(again.Deliveries) != 1 || again.Deliveries[0].State != delFailed || !strings.HasPrefix(again.Deliveries[0].Reason, "没送到 Agent c_a：") {
			t.Fatalf("failed again: %v %v", again, err)
		}
	}
	l, _ := n.ListRoomMessages(&machinev1.ListRoomMessagesRequest{RoomId: r.RoomId})
	if len(l.Messages) != 1 {
		t.Fatalf("the room: %v", l.Messages)
	}
}

// A room where one copy went and one failed: only the failed one is sent
// again; the one that went is not woken twice and keeps its state.
func TestResendOnlyTheFailed(t *testing.T) {
	h := newResendHarness(t, "c_a", "c_b")
	n, ctx := h.n, context.Background()
	r, err := n.CreateRoom(&machinev1.CreateRoomRequest{Name: "两个", Members: []*machinev1.CreateRoomMember{{BotKey: "c:c_a"}, {BotKey: "c:c_b"}}})
	if err != nil {
		t.Fatal(err)
	}
	h.set("c_b", true)
	m, err := n.PostRoomMessage(ctx, &machinev1.PostRoomMessageRequest{RoomId: r.RoomId, Text: "两位好", Mentions: []string{"c:c_a", "c:c_b"}})
	if err != nil || len(m.Deliveries) != 2 {
		t.Fatalf("%v %v", m, err)
	}
	h.set("c_b", false)
	again, err := n.PostRoomMessage(ctx, &machinev1.PostRoomMessageRequest{RoomId: r.RoomId, ResendOf: m.MessageId})
	if err != nil {
		t.Fatal(err)
	}
	if h.count("c_a") != 1 || h.count("c_b") != 1 {
		t.Fatalf("sent: a %d, b %d", h.count("c_a"), h.count("c_b"))
	}
	for _, d := range again.Deliveries {
		if d.State != delSent || d.Reason != "" {
			t.Fatalf("deliveries: %v", again.Deliveries)
		}
	}
	// It reached someone: it is part of the room, not taken back.
	if err := n.DeleteRoomMessage(r.RoomId, m.MessageId); connect.CodeOf(err) != connect.CodeFailedPrecondition {
		t.Fatalf("deleted a delivered message: %v", err)
	}
}

// A message that reached nobody can be taken back: it goes from the room
// (and from what the room was last read up to).
func TestDeleteMessageThatReachedNobody(t *testing.T) {
	h := newResendHarness(t, "c_a")
	n, ctx := h.n, context.Background()
	r, _ := n.OpenDirectRoom("c_a")
	ok, _ := n.PostRoomMessage(ctx, &machinev1.PostRoomMessageRequest{RoomId: r.RoomId, Text: "一"})
	h.set("c_a", true)
	bad, _ := n.PostRoomMessage(ctx, &machinev1.PostRoomMessageRequest{RoomId: r.RoomId, Text: "二", IdempotencyKey: "k2"})
	if err := n.DeleteRoomMessage(r.RoomId, bad.MessageId); err != nil {
		t.Fatal(err)
	}
	l, _ := n.ListRoomMessages(&machinev1.ListRoomMessagesRequest{RoomId: r.RoomId})
	if len(l.Messages) != 1 || l.Messages[0].MessageId != ok.MessageId || l.Room.SeenMessageId != ok.MessageId {
		t.Fatalf("the room: %v seen %q", l.Messages, l.Room.SeenMessageId)
	}
	if err := n.DeleteRoomMessage(r.RoomId, ok.MessageId); connect.CodeOf(err) != connect.CodeFailedPrecondition {
		t.Fatalf("deleted a delivered message: %v", err)
	}
	if err := n.DeleteRoomMessage(r.RoomId, bad.MessageId); connect.CodeOf(err) != connect.CodeNotFound {
		t.Fatalf("deleted twice: %v", err)
	}
	// Its key is free: the same words with it are a message again, not the deleted one.
	h.set("c_a", false)
	again, err := n.PostRoomMessage(ctx, &machinev1.PostRoomMessageRequest{RoomId: r.RoomId, Text: "二", IdempotencyKey: "k2"})
	if err != nil || again.MessageId == bad.MessageId {
		t.Fatalf("the key after: %v %v", again, err)
	}
}

// A failure kept from before 工单 #139 (the owner's room still read "c_… has
// no inbox yet"): in words when the machine reads its rooms, and kept so.
func TestOldFailureInWords(t *testing.T) {
	h := newResendHarness(t, "c_wmexon2lzsr2bmydpo3n4uka")
	n, ctx := h.n, context.Background()
	r, _ := n.OpenDirectRoom("c_wmexon2lzsr2bmydpo3n4uka")
	h.set("c_wmexon2lzsr2bmydpo3n4uka", true)
	m, _ := n.PostRoomMessage(ctx, &machinev1.PostRoomMessageRequest{RoomId: r.RoomId, Text: "测试"})
	b := n.roomBook()
	b.mu.Lock()
	st := b.rooms[r.RoomId]
	st.msgs[0].Deliveries[0].Reason = "c_wmexon2lzsr2bmydpo3n4uka has no inbox yet"
	if err := b.save(st); err != nil {
		t.Fatal(err)
	}
	b.mu.Unlock()

	for range 2 { // read, and read again from what the first read kept
		fresh := &roomBook{dir: filepath.Join(n.cfg.DataDir, "rooms"), rooms: map[string]*roomState{}, links: map[string]*roomLink{}}
		fresh.load(n)
		got := fresh.rooms[r.RoomId].msgs[0]
		if got.MessageId != m.MessageId {
			t.Fatalf("message: %v", got)
		}
		why := got.Deliveries[0].Reason
		if !strings.HasPrefix(why, "没送到 Agent c_wmexon2lzsr2bmydpo3n4uka：") {
			t.Fatalf("in words: %q", why)
		}
		if after := strings.TrimPrefix(why, "没送到 Agent c_wmexon2lzsr2bmydpo3n4uka："); strings.Contains(after, "c_") || strings.Contains(after, "inbox") {
			t.Fatalf("raw: %q", why)
		}
	}
}

func TestLegacyFailure(t *testing.T) {
	for _, c := range []struct{ raw, want string }{
		{"c_x has no inbox yet", "收不了消息"},
		{"c_x is not among the owner's contacts", "已不在你的联系人里"},
		{"unavailable: dial tcp 10.0.0.1:443: i/o timeout", "连不上中继"},
		{"something odd: sealed to another key", "可以稍后重发"},
	} {
		got := deliveryFailure("H", legacyFailure(c.raw))
		if !strings.HasPrefix(got, "没送到 H：") || !strings.Contains(got, c.want) {
			t.Errorf("%q: %q", c.raw, got)
		}
	}
	for _, s := range []string{"没送到 H：可以稍后重发", "房间停下了：没有再叫醒它", "H 这一轮没完成：超时"} {
		if !inWords(s) {
			t.Errorf("%q taken for raw", s)
		}
	}
}

// A member's turn that did not finish (工单 #235): said in words, the agent's
// own text left in its session; what a machine from before sent, and what
// rooms kept from before, put into words too.
func TestTurnFailureInWords(t *testing.T) {
	if got := turnFailureWords(&sessionv1.Failure{Kind: sessionv1.FailureKind_FAILURE_KIND_QUOTA, Message: "429 You exceeded your current quota, see https://x"}); got != "额度已用完（详情在它的会话里）" {
		t.Fatalf("%q", got)
	}
	if got := turnFailureWords(&sessionv1.Failure{Message: "panic: runtime error"}); strings.Contains(got, "panic") {
		t.Fatalf("%q", got)
	}
	if plainTurnFailure("额度已用完（详情在它的会话里）") != "额度已用完（详情在它的会话里）" || strings.Contains(plainTurnFailure("dial tcp 10.0.0.1:443: refused"), "dial") {
		t.Fatal("plainTurnFailure")
	}
	st := &roomState{room: &machinev1.Room{Members: []*machinev1.RoomMember{{BotKey: "m:m1/claude", Name: "Claude"}}}, msgs: []*machinev1.RoomMessage{
		{From: "owner", Deliveries: []*machinev1.RoomDelivery{{BotKey: "m:m1/claude", State: delFailed, Reason: "Claude 这一轮没完成：API Error: 529 overloaded"}}},
		{From: "m:m1/claude", Text: "这一轮没完成：API Error: 529 overloaded"},
	}}
	if !plainFailures(st) || strings.Contains(st.msgs[0].Deliveries[0].Reason, "API") || strings.Contains(st.msgs[1].Text, "API") || !strings.HasPrefix(st.msgs[0].Deliveries[0].Reason, "Claude 这一轮没完成：") {
		t.Fatalf("%q %q", st.msgs[0].Deliveries[0].Reason, st.msgs[1].Text)
	}
	if plainFailures(st) {
		t.Fatal("changed twice")
	}
}

// Taken back where it was the last read (工单 #236): what came after it and
// was not read stays unread; the room's last line is what is there now.
func TestDeleteKeepsUnread(t *testing.T) {
	h := newResendHarness(t, "c_a")
	n, ctx := h.n, context.Background()
	r, _ := n.OpenDirectRoom("c_a")
	first, _ := n.PostRoomMessage(ctx, &machinev1.PostRoomMessageRequest{RoomId: r.RoomId, Text: "一"})
	h.set("c_a", true)
	bad, _ := n.PostRoomMessage(ctx, &machinev1.PostRoomMessageRequest{RoomId: r.RoomId, Text: "二"})
	b := n.roomBook()
	b.mu.Lock()
	st := b.rooms[r.RoomId]
	st.msgs = append(st.msgs, &machinev1.RoomMessage{MessageId: "msg_reply", From: "c:c_a", FromName: "Agent c_a", Text: "在"})
	b.mu.Unlock()
	if err := n.DeleteRoomMessage(r.RoomId, bad.MessageId); err != nil {
		t.Fatal(err)
	}
	l, _ := n.ListRoomMessages(&machinev1.ListRoomMessagesRequest{RoomId: r.RoomId})
	if l.Room.SeenMessageId != first.MessageId || l.Room.Unread != 1 || l.Room.LastLine != "Agent c_a：在" {
		t.Fatalf("seen %q, unread %d, last %q", l.Room.SeenMessageId, l.Room.Unread, l.Room.LastLine)
	}
}
