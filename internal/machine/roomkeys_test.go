package machine

import (
	"context"
	"fmt"
	"testing"

	"google.golang.org/protobuf/types/known/timestamppb"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	inboxv1 "github.com/samir2015dzh/aide/gen/go/aide/inbox/v1"
	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
)

// 工单 #297 #25: a message the room no longer keeps takes its idempotency
// key with it; the keys of those kept stay.
func TestRoomKeysGoWithTheirMessages(t *testing.T) {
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
	if _, err := n.PostRoomMessage(context.Background(), &machinev1.PostRoomMessageRequest{RoomId: r.RoomId, Text: "第一条", IdempotencyKey: "first"}); err != nil {
		t.Fatal(err)
	}
	b := n.roomBook()
	b.mu.Lock()
	defer b.mu.Unlock()
	st, err := b.get(r.RoomId)
	if err != nil {
		t.Fatal(err)
	}
	for i := range roomKeep {
		id := fmt.Sprintf("msg_hook%04d", i)
		st.msgs = append(st.msgs, &machinev1.RoomMessage{MessageId: id, RoomId: r.RoomId, From: "hook", Text: "event", At: timestamppb.Now()})
		st.keys[fmt.Sprintf("hook:%d", i)] = id
	}
	if err := b.save(st); err != nil {
		t.Fatal(err)
	}
	if _, ok := st.keys["first"]; ok || len(st.keys) != roomKeep || len(st.msgs) != roomKeep {
		t.Fatalf("%d keys, %d messages; the first's key kept: %v", len(st.keys), len(st.msgs), ok)
	}
}
