package machine

import (
	"context"
	"testing"

	"google.golang.org/protobuf/proto"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	inboxv1 "github.com/samir2015dzh/aide/gen/go/aide/inbox/v1"
	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
)

// 工单 #202: a personal agent's conversations are told apart by their own titles (the owner's first message), not
// the agent's name they all have; one is archived without moving it in time, is then not the one the bot's page
// opens on (with all archived, a new one is), comes back when the owner writes in it, and is deleted for good.
func TestDirectRoomTitleArchiveDelete202(t *testing.T) {
	h := newHarness(t, Limits{})
	n := h.n
	ctx := context.Background()
	n.mu.Lock()
	n.grants = append(n.grants, &identityv1.Grant{GrantId: "g_hermes", ClientId: "c_hermes", ClientLabel: "Hermes Agent", MachineIds: []string{"*"}})
	n.mu.Unlock()
	n.roomBook().send = func(*inboxv1.Message) error { return nil }
	post := func(roomID, text string) {
		t.Helper()
		if _, err := n.PostRoomMessage(ctx, &machinev1.PostRoomMessageRequest{RoomId: roomID, Text: text, IdempotencyKey: roomID + text}); err != nil {
			t.Fatal(err)
		}
	}
	room := func(id string) *machinev1.Room {
		t.Helper()
		for _, r := range n.ListRooms().Rooms {
			if r.RoomId == id {
				return r
			}
		}
		return nil
	}

	first, err := n.OpenDirectRoom("c_hermes")
	if err != nil {
		t.Fatal(err)
	}
	if first.Title != "" || first.Name != "Hermes Agent" {
		t.Fatalf("before the owner writes: %q %q", first.Title, first.Name)
	}
	post(first.RoomId, "  帮我查一下\n明天的航班  ")
	second, err := n.CreateRoom(&machinev1.CreateRoomRequest{Name: "Hermes Agent", Members: []*machinev1.CreateRoomMember{{BotKey: "c:c_hermes", Name: "Hermes Agent"}}})
	if err != nil {
		t.Fatal(err)
	}
	post(second.RoomId, "周报的提纲")
	if a, b := room(first.RoomId), room(second.RoomId); a.Title != "帮我查一下 明天的航班" || b.Title != "周报的提纲" || a.Name != b.Name {
		t.Fatalf("titles: %q, %q (names %q, %q)", a.Title, b.Title, a.Name, b.Name)
	}
	if open, _ := n.OpenDirectRoom("c_hermes"); open.RoomId != second.RoomId {
		t.Fatalf("opened on %s, want the newest %s", open.RoomId, second.RoomId)
	}

	// Archived: kept in time, off the default.
	was := room(second.RoomId).UpdatedAt
	got, err := n.UpdateRoom(&machinev1.UpdateRoomRequest{RoomId: second.RoomId, Archived: proto.Bool(true)})
	if err != nil {
		t.Fatal(err)
	}
	if !got.Archived || !room(second.RoomId).Archived || !proto.Equal(room(second.RoomId).UpdatedAt, was) {
		t.Fatalf("archived: %v, updated %v (was %v)", room(second.RoomId).Archived, room(second.RoomId).UpdatedAt, was)
	}
	if open, _ := n.OpenDirectRoom("c_hermes"); open.RoomId != first.RoomId {
		t.Fatalf("opened on %s, want the one not archived %s", open.RoomId, first.RoomId)
	}
	// Every one archived: a new one.
	if _, err := n.UpdateRoom(&machinev1.UpdateRoomRequest{RoomId: first.RoomId, Archived: proto.Bool(true)}); err != nil {
		t.Fatal(err)
	}
	fresh, _ := n.OpenDirectRoom("c_hermes")
	if fresh.RoomId == first.RoomId || fresh.RoomId == second.RoomId || fresh.Archived || !fresh.Direct {
		t.Fatalf("with all archived, opened on %+v", fresh)
	}
	// The owner's word brings one back.
	post(second.RoomId, "接着写")
	if room(second.RoomId).Archived {
		t.Fatal("written in, it stays archived")
	}
	// Unarchived by hand too.
	if r, _ := n.UpdateRoom(&machinev1.UpdateRoomRequest{RoomId: first.RoomId, Archived: proto.Bool(false)}); r.Archived {
		t.Fatal("not brought back")
	}
	// Deleted: gone, with its messages.
	if err := n.DeleteRoom(first.RoomId); err != nil {
		t.Fatal(err)
	}
	if room(first.RoomId) != nil {
		t.Fatal("still listed")
	}
	if _, err := n.ListRoomMessages(&machinev1.ListRoomMessagesRequest{RoomId: first.RoomId}); err == nil {
		t.Fatal("its messages are still read")
	}
}
