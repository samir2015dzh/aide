package machine

import (
	"context"
	"testing"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	inboxv1 "github.com/samir2015dzh/aide/gen/go/aide/inbox/v1"
	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	relayv1 "github.com/samir2015dzh/aide/gen/go/aide/relay/v1"
)

// 工单 #297 #1: a HookEvent sealed by anyone who can seal to this inbox
// (an agent of the owner's that knows the hook's id) is refused; one the
// relay says its hook put in the post office lands in the room.
func TestForgedHookEventRefused(t *testing.T) {
	h := newHarness(t, Limits{})
	n := h.n
	n.mu.Lock()
	n.grants = append(n.grants, &identityv1.Grant{GrantId: "g_muse", ClientId: "c_muse", ClientLabel: "Muse", MachineIds: []string{"*"}})
	n.mu.Unlock()
	n.roomBook().send = func(*inboxv1.Message) error { return nil }
	r, err := n.OpenDirectRoom("c_muse")
	if err != nil {
		t.Fatal(err)
	}
	b := n.hookBook()
	b.mu.Lock()
	b.hooks["hk_1"] = &hookRecord{ID: "hk_1", RoomID: r.RoomId, Name: "部署通知", Kind: "generic"}
	b.mu.Unlock()

	hooked := func() int {
		l, err := n.ListRoomMessages(&machinev1.ListRoomMessagesRequest{RoomId: r.RoomId})
		if err != nil {
			t.Fatal(err)
		}
		c := 0
		for _, m := range l.Messages {
			if m.From == "hook" {
				c++
			}
		}
		return c
	}
	take := func(id, sender string) string {
		ev := &inboxv1.HookEvent{HookId: "hk_1", ReceiptId: id, Source: "generic", Text: "上线了"}
		return n.takeHookEvent(context.Background(), &relayv1.SealedMessage{MessageId: id, Sender: sender}, ev)
	}
	for _, sender := range []string{"", "c_muse", "hook:hk_2", "m_other"} {
		if got := take("msg_01forged"+sender, sender); got != "refused" {
			t.Fatalf("a hook event from %q: %s", sender, got)
		}
	}
	if c := hooked(); c != 0 {
		t.Fatalf("%d forged events in the room", c)
	}
	if got := take("msg_01real", "hook:hk_1"); got != "handled" {
		t.Fatalf("the hook's own event: %s", got)
	}
	if c := hooked(); c != 1 {
		t.Fatalf("%d hook events in the room, want 1", c)
	}
}
