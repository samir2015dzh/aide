package machine

import (
	"context"
	"testing"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
)

// A personal agent that connected again (工单 #234): a new client, whose
// grant names the one it replaced. Its rooms move to it: its direct
// conversation is the one it opens again, with what was said, and a message
// stuck there goes to where it is now when sent again.
func TestRoomsMoveToTheAgentConnectedAgain(t *testing.T) {
	h := newResendHarness(t, "c_old", "c_other")
	n, ctx := h.n, context.Background()
	direct, _ := n.OpenDirectRoom("c_old")
	h.set("c_old", true)
	stuck, _ := n.PostRoomMessage(ctx, &machinev1.PostRoomMessageRequest{RoomId: direct.RoomId, Text: "在吗"})
	group, err := n.CreateRoom(&machinev1.CreateRoomRequest{Name: "两个", Members: []*machinev1.CreateRoomMember{{BotKey: "c:c_old"}, {BotKey: "c:c_other"}}})
	if err != nil {
		t.Fatal(err)
	}
	n.PostRoomMessage(ctx, &machinev1.PostRoomMessageRequest{RoomId: group.RoomId, Text: "两位好", Mentions: []string{"c:c_old", "c:c_other"}})

	// It connects again: the old grant is revoked (gone from here), the new one names it.
	n.mu.Lock()
	n.grants = []*identityv1.Grant{
		{GrantId: "g_new", ClientId: "c_new", ClientLabel: "Agent c_old", MachineIds: []string{"*"}, ReplacesClientIds: []string{"c_older", "c_old"}},
		{GrantId: "g_c_other", ClientId: "c_other", ClientLabel: "Agent c_other", MachineIds: []string{"*"}},
	}
	n.mu.Unlock()
	n.moveRooms()

	again, err := n.OpenDirectRoom("c_new")
	if err != nil || again.RoomId != direct.RoomId || again.Members[0].BotKey != "c:c_new" || again.Members[0].Address != "c_new" {
		t.Fatalf("its conversation: %v %v", again, err)
	}
	l, _ := n.ListRoomMessages(&machinev1.ListRoomMessagesRequest{RoomId: direct.RoomId})
	if len(l.Messages) != 1 || l.Messages[0].Deliveries[0].BotKey != "c:c_new" {
		t.Fatalf("what was said: %v", l.Messages)
	}
	sent, err := n.PostRoomMessage(ctx, &machinev1.PostRoomMessageRequest{RoomId: direct.RoomId, ResendOf: stuck.MessageId})
	if err != nil || sent.Deliveries[0].State != delSent || h.count("c_new") != 1 {
		t.Fatalf("sent again to where it is now: %v %v (c_new got %d)", sent, err, h.count("c_new"))
	}
	g, _ := n.ListRoomMessages(&machinev1.ListRoomMessagesRequest{RoomId: group.RoomId})
	if g.Room.Members[0].BotKey != "c:c_new" || g.Room.Members[1].BotKey != "c:c_other" || g.Messages[0].Mentions[0] != "c:c_new" {
		t.Fatalf("the room of several: %v %v", g.Room.Members, g.Messages[0].Mentions)
	}
	// Nothing more to move: nothing changes.
	before := g.Room.Members[0]
	n.moveRooms()
	g, _ = n.ListRoomMessages(&machinev1.ListRoomMessagesRequest{RoomId: group.RoomId})
	if len(g.Room.Members) != 2 || g.Room.Members[0].BotKey != before.BotKey {
		t.Fatalf("moved twice: %v", g.Room.Members)
	}
}

// A room with the agent under both its clients: once, as it is now.
func TestMoveRoomOnce(t *testing.T) {
	st := &roomState{room: &machinev1.Room{Members: []*machinev1.RoomMember{{BotKey: "c:a", Address: "a"}, {BotKey: "c:b", Address: "b"}, {BotKey: "m:m1/claude"}}},
		msgs: []*machinev1.RoomMessage{{From: "c:a"}}}
	moved := moveRoom(st, map[string]string{"a": "b"})
	if len(moved) != 1 || len(st.room.Members) != 2 || st.room.Members[0].BotKey != "c:b" || st.msgs[0].From != "c:b" {
		t.Fatalf("%v %v", moved, st.room.Members)
	}
}

// One replaced, then the one that replaced it: the newest has the place.
func TestSuccessorsChain(t *testing.T) {
	h := newResendHarness(t)
	n := h.n
	n.mu.Lock()
	n.grants = []*identityv1.Grant{
		{GrantId: "g2", ClientId: "c2", MachineIds: []string{"*"}, ReplacesClientIds: []string{"c1"}},
		{GrantId: "g3", ClientId: "c3", MachineIds: []string{"*"}, ReplacesClientIds: []string{"c2"}},
	}
	n.mu.Unlock()
	if s := n.successors(); s["c1"] != "c3" || s["c2"] != "c3" {
		t.Fatalf("%v", s)
	}
}
