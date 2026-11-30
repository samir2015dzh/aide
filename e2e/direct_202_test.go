package e2e

import (
	"context"
	"testing"
	"time"

	"google.golang.org/protobuf/proto"

	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
)

// 工单 #202 E2E: a personal agent's conversations, through the owner daemon as the desktop and the phone reach them.
// Each is told apart by its own title (the owner's first message in it), not the agent's name they share; its page
// opens on the one with news last, which an archived one never is; archived, it stays listed as archived and is
// deleted for good from there (工单 #199).
func TestDirectConversationsTitleArchive202(t *testing.T) {
	if testing.Short() {
		t.Skip("e2e")
	}
	ctx := context.Background()
	w := newOwnerMac(t, []string{"AIDE_FAKE_PROVIDERS=1"}, &localv1.GrantSpec{})
	w.addAgent("Hermes", &localv1.GrantSpec{})
	var clientID string
	eventually(t, 30*time.Second, "Hermes listed", func() bool {
		cs, err := w.app.client.ListClients(ctx, &localv1.ListClientsRequest{})
		for _, c := range cs.GetClients() {
			if err == nil && c.Label == "Hermes" {
				clientID = c.ClientId
			}
		}
		return clientID != ""
	})
	var first *machinev1.Room
	eventually(t, 30*time.Second, "Hermes's conversation", func() bool {
		r, err := w.app.client.OpenDirectRoom(ctx, &localv1.OpenDirectRoomRequest{ClientId: clientID})
		first = r.GetRoom()
		return err == nil && first != nil
	})
	post := func(r *machinev1.Room, text string) {
		t.Helper()
		if _, err := w.app.client.PostRoomMessage(ctx, &localv1.PostRoomMessageRequest{MachineId: r.HostMachineId, RoomId: r.RoomId, Text: text, IdempotencyKey: r.RoomId + text}); err != nil {
			t.Fatal(err)
		}
	}
	direct := func() map[string]*machinev1.Room {
		t.Helper()
		res, err := w.app.client.ListRooms(ctx, &localv1.ListRoomsRequest{})
		if err != nil {
			t.Fatal(err)
		}
		out := map[string]*machinev1.Room{}
		for _, r := range res.Rooms {
			if r.Direct && !r.Shadow {
				out[r.RoomId] = r
			}
		}
		return out
	}
	opens := func() string {
		t.Helper()
		r, err := w.app.client.OpenDirectRoom(ctx, &localv1.OpenDirectRoomRequest{ClientId: clientID})
		if err != nil {
			t.Fatal(err)
		}
		return r.Room.RoomId
	}

	post(first, "查一下明天的航班")
	time.Sleep(1100 * time.Millisecond) // news a second later: rooms are told apart in time to the second
	second, err := w.app.client.CreateRoom(ctx, &localv1.CreateRoomRequest{Name: "Hermes", Members: []*machinev1.CreateRoomMember{{BotKey: "c:" + clientID, Name: "Hermes"}}})
	if err != nil {
		t.Fatal(err)
	}
	post(second, "写周报的提纲")
	rooms := direct()
	if a, b := rooms[first.RoomId], rooms[second.RoomId]; a == nil || b == nil || a.Title != "查一下明天的航班" || b.Title != "写周报的提纲" {
		t.Fatalf("conversations: %v", rooms)
	}
	if got := opens(); got != second.RoomId {
		t.Fatalf("opens on %s, want the newest %s", got, second.RoomId)
	}

	if r, err := w.app.client.UpdateRoom(ctx, &localv1.UpdateRoomRequest{MachineId: second.HostMachineId, Room: &machinev1.UpdateRoomRequest{RoomId: second.RoomId, Archived: proto.Bool(true)}}); err != nil || !r.Archived {
		t.Fatalf("archive: %v %v", r, err)
	}
	if got := opens(); got != first.RoomId {
		t.Fatalf("opens on %s, want the one not archived %s", got, first.RoomId)
	}
	if r := direct()[second.RoomId]; r == nil || !r.Archived || r.Title != "写周报的提纲" {
		t.Fatalf("archived, listed as %v", r)
	}

	if _, err := w.app.client.DeleteRoom(ctx, &localv1.RoomRef{MachineId: second.HostMachineId, RoomId: second.RoomId}); err != nil {
		t.Fatal(err)
	}
	if r := direct()[second.RoomId]; r != nil {
		t.Fatalf("deleted, still listed: %v", r)
	}
	if _, err := w.app.client.ListRoomMessages(ctx, &localv1.ListRoomMessagesRequest{MachineId: second.HostMachineId, RoomId: second.RoomId}); err == nil {
		t.Fatal("deleted, its messages are still read")
	}
	if got := opens(); got != first.RoomId {
		t.Fatalf("after the delete, opens on %s", got)
	}
}
