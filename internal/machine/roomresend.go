package machine

import (
	"context"
	"errors"
	"fmt"
	"slices"
	"strings"

	"connectrpc.com/connect"
	"google.golang.org/protobuf/proto"
	"google.golang.org/protobuf/types/known/timestamppb"

	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	"github.com/samir2015dzh/aide/internal/reason"
)

// The owner's message that did not reach someone (工单 #233): sent again in
// its place, to each member as it is now, or, when it reached nobody, taken
// back. Before, 重发 posted a copy at the end and left the failed one where
// it was, failed for good, with nothing more to do with it.

// resendRoomMessage sends the owner's message again in its place: the
// members whose copies failed are woken again, each looked up as it is now
// (the room's member, its contact at the post office asked afresh), the
// failure goes from the message and it moves to the end of the room with
// this time. A copy delivered, answered or refused stays as it was.
func (n *Machine) resendRoomMessage(ctx context.Context, req *machinev1.PostRoomMessageRequest) (*machinev1.RoomMessage, error) {
	b := n.roomBook()
	b.mu.Lock()
	st, err := b.get(req.RoomId)
	if err != nil {
		b.mu.Unlock()
		return nil, err
	}
	if st.room.Shadow {
		b.mu.Unlock()
		return nil, reason.New(connect.CodeFailedPrecondition, "room_read_only", "agent-to-agent shadow conversation is read-only")
	}
	i := slices.IndexFunc(st.msgs, func(m *machinev1.RoomMessage) bool { return m.MessageId == req.ResendOf })
	if i < 0 {
		b.mu.Unlock()
		return nil, reason.New(connect.CodeNotFound, "room_message_not_found", fmt.Sprintf("no message %s in room %s", req.ResendOf, req.RoomId))
	}
	msg := st.msgs[i]
	// The same tap twice (a retry of a request whose answer was lost): sent once.
	if req.IdempotencyKey != "" && st.keys[req.IdempotencyKey] == msg.MessageId {
		b.mu.Unlock()
		return proto.Clone(msg).(*machinev1.RoomMessage), nil
	}
	if msg.From != "owner" || msg.System || msg.Final {
		b.mu.Unlock()
		return nil, reason.New(connect.CodeFailedPrecondition, "room_message_not_owners", "only the owner's own message can be sent again")
	}
	r := st.room
	var wakes []wake
	kept := msg.Deliveries[:0:0]
	for _, d := range msg.Deliveries {
		mem := memberOf(r, d.BotKey)
		if d.State != machinev1.RoomDeliveryState_ROOM_DELIVERY_STATE_FAILED || mem == nil {
			kept = append(kept, d)
			continue
		}
		wakes = append(wakes, wake{mem: mem, text: msg.Text, light: msg.LightChat})
	}
	if len(wakes) == 0 {
		b.mu.Unlock()
		return nil, reason.New(connect.CodeFailedPrecondition, "room_nothing_to_resend", "nobody this message failed to reach is in the room")
	}
	msg.Deliveries = kept
	// The owner's word again: the room goes on from it, at the end, now (its answer comes after what was said since).
	st.msgs = append(slices.Delete(st.msgs, i, i+1), msg)
	msg.At = timestamppb.Now()
	r.Round, r.TraceId, r.Run, r.Archived = 0, newID("tr_"), machinev1.RoomRun_ROOM_RUN_UNSPECIFIED, false
	before := slices.Clone(st.msgs[:len(st.msgs)-1])
	wakes = pending(msg, wakes)
	wakes = b.admit(st, msg, wakes)
	if req.IdempotencyKey != "" {
		st.keys[req.IdempotencyKey] = msg.MessageId
	}
	n.settleRun(st)
	r.SeenMessageId = msg.MessageId
	r.UpdatedAt = msg.At
	room := cloneRoom(r)
	b.mu.Unlock()

	n.audit.Log(AuditRecord{Kind: "room.resend", Subject: "owner", Session: room.RoomId, Decision: "allow", Detail: "message=" + msg.MessageId})
	got := n.wakeAll(ctx, room, wakes, before)

	b.mu.Lock()
	defer b.mu.Unlock()
	settle(msg, got)
	n.settleRun(st)
	if err := b.save(st); err != nil {
		return nil, err
	}
	return proto.Clone(msg).(*machinev1.RoomMessage), nil
}

// reachedNobody: the owner's message every copy of which failed or was
// refused, so no member has it.
func reachedNobody(m *machinev1.RoomMessage) bool {
	if m.From != "owner" || m.System || len(m.Deliveries) == 0 {
		return false
	}
	for _, d := range m.Deliveries {
		if d.State != machinev1.RoomDeliveryState_ROOM_DELIVERY_STATE_FAILED && d.State != machinev1.RoomDeliveryState_ROOM_DELIVERY_STATE_REFUSED {
			return false
		}
	}
	return true
}

// DeleteRoomMessage takes back the owner's message that reached nobody: no
// member has it, so it goes from the room as if never said. One that
// reached someone stays (what they were told is part of the room).
func (n *Machine) DeleteRoomMessage(roomID, messageID string) error {
	b := n.roomBook()
	b.mu.Lock()
	defer b.mu.Unlock()
	st, err := b.get(roomID)
	if err != nil {
		return err
	}
	if st.room.Shadow {
		return reason.New(connect.CodeFailedPrecondition, "room_read_only", "agent-to-agent shadow conversation is read-only")
	}
	i := slices.IndexFunc(st.msgs, func(m *machinev1.RoomMessage) bool { return m.MessageId == messageID })
	if i < 0 {
		return reason.New(connect.CodeNotFound, "room_message_not_found", fmt.Sprintf("no message %s in room %s", messageID, roomID))
	}
	if !reachedNobody(st.msgs[i]) {
		return reason.New(connect.CodeFailedPrecondition, "room_message_delivered", "only a message that reached nobody can be deleted")
	}
	st.msgs = slices.Delete(st.msgs, i, i+1)
	for k, id := range st.keys {
		if id == messageID {
			delete(st.keys, k)
		}
	}
	if st.room.SeenMessageId == messageID {
		st.room.SeenMessageId = ""
		if len(st.msgs) > 0 {
			st.room.SeenMessageId = st.msgs[len(st.msgs)-1].MessageId
		}
	}
	n.settleRun(st)
	n.audit.Log(AuditRecord{Kind: "room.message.delete", Subject: "owner", Session: roomID, Decision: "allow", Detail: "message=" + messageID})
	return b.save(st)
}

// plainFailures puts a failure kept from before 工单 #139 into words (工单
// #233): such a room still showed the error's own text, "c_… has no inbox
// yet", under the message. The words are deliveryFailure's for the error the
// text names.
func plainFailures(st *roomState) bool {
	changed := false
	for _, m := range st.msgs {
		for _, d := range m.Deliveries {
			if d.State != machinev1.RoomDeliveryState_ROOM_DELIVERY_STATE_FAILED || d.Reason == "" || inWords(d.Reason) {
				continue
			}
			name := "对方"
			if mem := memberOf(st.room, d.BotKey); mem != nil && mem.Name != "" {
				name = mem.Name
			}
			d.Reason = deliveryFailure(name, legacyFailure(d.Reason))
			changed = true
		}
	}
	return changed
}

// inWords: a failure the machine already says in words (deliveryFailure,
// a turn that did not finish, a room stopped).
func inWords(s string) bool {
	return strings.HasPrefix(s, "没送到 ") || strings.HasPrefix(s, "房间停下了") || strings.Contains(s, " 这一轮没完成：")
}

// legacyFailure is the error an old failure's text stood for.
func legacyFailure(s string) error {
	switch l := strings.ToLower(s); {
	case strings.Contains(l, "no inbox"):
		return errNoInbox
	case strings.Contains(l, "not among the owner's contacts"):
		return errNotContact
	case strings.Contains(l, "not connected"), strings.Contains(l, "unavailable"), strings.Contains(l, "deadline exceeded"):
		return errNotConnected
	}
	return errors.New(s)
}
