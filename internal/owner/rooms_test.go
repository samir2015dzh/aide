package owner

import (
	"testing"
	"time"

	"google.golang.org/protobuf/types/known/timestamppb"

	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
)

// 工单 #123: a bot has several direct conversations on its host, which lists
// them in no order; the one a bot's page opens on is the newest, every time
// (the audit saw a random one).
func TestNewestDirectRoom(t *testing.T) {
	now := time.Now()
	room := func(id, client string, ago time.Duration, direct, shadow bool) *machinev1.Room {
		return &machinev1.Room{RoomId: id, Direct: direct, Shadow: shadow, UpdatedAt: timestamppb.New(now.Add(-ago)),
			Members: []*machinev1.RoomMember{{BotKey: "c:" + client, Address: client}}}
	}
	rooms := []*machinev1.Room{
		room("room_old", "c_muse", 3*time.Hour, true, false),
		room("room_new", "c_muse", time.Minute, true, false),
		room("room_mid", "c_muse", time.Hour, true, false),
		room("room_group", "c_muse", 0, false, false),
		room("room_other", "c_hermes", 0, true, false),
	}
	// Whichever order the host gives them in.
	for i := range len(rooms) {
		order := append(append([]*machinev1.Room{}, rooms[i:]...), rooms[:i]...)
		if got := newestDirectRoom(order, "c_muse"); got == nil || got.RoomId != "room_new" {
			t.Fatalf("order %d: got %v, want room_new", i, got)
		}
	}
	if got := newestDirectRoom(rooms, "c_nobody"); got != nil {
		t.Fatalf("no direct room with c_nobody, got %v", got)
	}
}

// 工单 #202: an archived conversation is not the one a bot's page opens on, even with news last; the newest of the
// rest is, whichever machine hosts it (the desktop and the phone open on the same one).
func TestNewestDirectRoomLeavesArchivedOut(t *testing.T) {
	now := time.Now()
	at := func(id, host string, ago time.Duration, archived bool) *machinev1.Room {
		return &machinev1.Room{RoomId: id, HostMachineId: host, Direct: true, Archived: archived, UpdatedAt: timestamppb.New(now.Add(-ago)),
			Members: []*machinev1.RoomMember{{BotKey: "c:c_hermes", Address: "c_hermes"}}}
	}
	// This computer's machine first, as OpenDirectRoom reads them: its newest is older than the other machine's.
	rooms := []*machinev1.Room{at("room_here", "m_desk", time.Hour, false), at("room_put_away", "m_desk", 0, true), at("room_there", "m_home", time.Minute, false)}
	if got := newestDirectRoom(rooms, "c_hermes"); got == nil || got.RoomId != "room_there" {
		t.Fatalf("got %v, want room_there", got)
	}
	if got := newestDirectRoom(rooms[1:2], "c_hermes"); got != nil {
		t.Fatalf("only an archived one, got %v", got)
	}
}
