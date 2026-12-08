package machine

import (
	"context"
	"fmt"
	"slices"
	"strings"

	"connectrpc.com/connect"
	"google.golang.org/protobuf/proto"
	"google.golang.org/protobuf/types/known/timestamppb"

	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	"github.com/samir2015dzh/aide/internal/reason"
)

// orderedMembers returns the room's members in speaker_order (when configured)
// followed by any remaining members in their declared order (工单 #256).
func orderedMembers(r *machinev1.Room) []*machinev1.RoomMember {
	if len(r.SpeakerOrder) == 0 {
		return r.Members
	}
	out := make([]*machinev1.RoomMember, 0, len(r.Members))
	seen := map[string]bool{}
	for _, k := range r.SpeakerOrder {
		if m := memberOf(r, k); m != nil && !seen[m.BotKey] {
			seen[m.BotKey] = true
			out = append(out, m)
		}
	}
	for _, m := range r.Members {
		if !seen[m.BotKey] {
			seen[m.BotKey] = true
			out = append(out, m)
		}
	}
	return out
}

// visibleRoomMsgs filters out unrevealed blind-review messages so peers never
// see other participants' independent answers before reveal (工单 #256).
func visibleRoomMsgs(msgs []*machinev1.RoomMessage) []*machinev1.RoomMessage {
	out := make([]*machinev1.RoomMessage, 0, len(msgs))
	for _, m := range msgs {
		if m.HiddenBlind {
			continue
		}
		out = append(out, m)
	}
	return out
}

// blindRoundSettledLocked reports whether every delivery on the owner prompt
// for blindRoundID has settled (replied, failed, refused, or skipped).
func blindRoundSettledLocked(st *roomState, blindRoundID string) bool {
	if blindRoundID == "" {
		return false
	}
	var prompt *machinev1.RoomMessage
	for i := len(st.msgs) - 1; i >= 0; i-- {
		if st.msgs[i].MessageId == blindRoundID || (st.msgs[i].From == "owner" && st.msgs[i].BlindRoundId == blindRoundID) {
			prompt = st.msgs[i]
			break
		}
	}
	if prompt == nil || len(prompt.Deliveries) == 0 {
		return false
	}
	for _, d := range prompt.Deliveries {
		switch d.State {
		case machinev1.RoomDeliveryState_ROOM_DELIVERY_STATE_SENT,
			machinev1.RoomDeliveryState_ROOM_DELIVERY_STATE_TAKEN,
			machinev1.RoomDeliveryState_ROOM_DELIVERY_STATE_QUEUED:
			return false
		}
	}
	return true
}

// revealBlindRoundLocked reveals all withheld answers for blindRoundID and
// appends a deterministic summary message listing each participant's verdict (工单 #256).
func revealBlindRoundLocked(st *roomState, blindRoundID string, forced bool) bool {
	if blindRoundID == "" {
		return false
	}
	// Already revealed?
	for _, m := range st.msgs {
		if m.BlindSummary && m.BlindRoundId == blindRoundID {
			return false
		}
	}
	var prompt *machinev1.RoomMessage
	var replies []*machinev1.RoomMessage
	for _, m := range st.msgs {
		if m.MessageId == blindRoundID {
			prompt = m
		}
		if m.BlindRoundId == blindRoundID && m.From != "owner" && !m.System {
			m.HiddenBlind = false
			replies = append(replies, m)
		}
	}
	var sb strings.Builder
	if forced {
		sb.WriteString("[独立评审汇总（提前揭晓）]\n")
	} else {
		sb.WriteString("[独立评审汇总]\n")
	}
	for _, rep := range replies {
		excerpt := strings.TrimSpace(rep.Text)
		if len(excerpt) > 400 {
			excerpt = excerpt[:400] + "…"
		}
		sb.WriteString(fmt.Sprintf("- **%s**: %s\n", rep.FromName, excerpt))
	}
	if prompt != nil {
		for _, d := range prompt.Deliveries {
			if d.State != machinev1.RoomDeliveryState_ROOM_DELIVERY_STATE_REPLIED {
				name := d.BotKey
				if mem := memberOf(st.room, d.BotKey); mem != nil {
					name = mem.Name
				}
				reasonText := d.Reason
				if reasonText == "" {
					reasonText = d.State.String()
				}
				sb.WriteString(fmt.Sprintf("- **%s**（未返回）: %s\n", name, reasonText))
			}
		}
	}
	summary := &machinev1.RoomMessage{
		MessageId:    newID("msg_"),
		RoomId:       st.room.RoomId,
		From:         "system",
		System:       true,
		At:           timestamppb.Now(),
		Round:        st.room.Round,
		BlindRoundId: blindRoundID,
		BlindSummary: true,
		Text:         strings.TrimSpace(sb.String()),
	}
	st.msgs = append(st.msgs, summary)
	st.room.UpdatedAt = summary.At
	return true
}

// PauseRoom pauses an active roundtable discussion without discarding context (工单 #256).
func (n *Machine) PauseRoom(ctx context.Context, id string) (*machinev1.Room, error) {
	b := n.roomBook()
	b.mu.Lock()
	defer b.mu.Unlock()
	st, err := b.get(id)
	if err != nil {
		return nil, err
	}
	if st.room.Shadow {
		return nil, reason.New(connect.CodeFailedPrecondition, "room_read_only", "agent-to-agent shadow conversation is read-only")
	}
	st.room.Run = machinev1.RoomRun_ROOM_RUN_PAUSED
	sysMsg := &machinev1.RoomMessage{
		MessageId: newID("msg_"),
		RoomId:    id,
		From:      "system",
		System:    true,
		At:        timestamppb.Now(),
		Round:     st.room.Round,
		Text:      "讨论已暂停：不再自动轮转下一位发言，可随时恢复或结束。",
	}
	st.msgs = append(st.msgs, sysMsg)
	st.room.UpdatedAt = sysMsg.At
	if err := b.save(st); err != nil {
		return nil, err
	}
	return roomView(st), nil
}

// ResumeRoom resumes a paused roundtable discussion from the next speaker in order (工单 #256).
func (n *Machine) ResumeRoom(ctx context.Context, id string) (*machinev1.Room, error) {
	b := n.roomBook()
	b.mu.Lock()
	st, err := b.get(id)
	if err != nil {
		b.mu.Unlock()
		return nil, err
	}
	if st.room.Shadow {
		b.mu.Unlock()
		return nil, reason.New(connect.CodeFailedPrecondition, "room_read_only", "agent-to-agent shadow conversation is read-only")
	}
	if st.room.Run != machinev1.RoomRun_ROOM_RUN_PAUSED {
		view := roomView(st)
		b.mu.Unlock()
		return view, nil
	}
	r := st.room
	r.Run = machinev1.RoomRun_ROOM_RUN_RUNNING
	sysMsg := &machinev1.RoomMessage{
		MessageId: newID("msg_"),
		RoomId:    id,
		From:      "system",
		System:    true,
		At:        timestamppb.Now(),
		Round:     r.Round,
		Text:      "讨论已恢复，继续轮转发言。",
	}
	st.msgs = append(st.msgs, sysMsg)
	var wakes []wake
	if r.Mode == machinev1.RoomMode_ROOM_MODE_ROUNDTABLE && r.Round < r.MaxRounds {
		// Find last non-system speaker and wake the next speaker in speaker_order.
		var lastSpeaker, lastText string
		for i := len(st.msgs) - 1; i >= 0; i-- {
			m := st.msgs[i]
			if !m.System && m.From != "" {
				lastSpeaker, lastText = m.From, m.Text
				break
			}
		}
		var nextMem *machinev1.RoomMember
		if lastSpeaker == "" || lastSpeaker == "owner" {
			ord := orderedMembers(r)
			if len(ord) > 0 {
				nextMem = ord[0]
			}
		} else {
			nextMem = nextInTurn(r, lastSpeaker)
		}
		if nextMem != nil {
			r.Round++
			speakerName := ""
			if lastMem := memberOf(r, lastSpeaker); lastMem != nil {
				speakerName = lastMem.Name
			}
			wakes = append(wakes, wake{
				mem:     proto.Clone(nextMem).(*machinev1.RoomMember),
				speaker: speakerName,
				text:    cmpOr(lastText, "请继续讨论"),
			})
		}
	}
	before := lastMsgs(visibleRoomMsgs(st.msgs[:len(st.msgs)-1]))
	wakes = pending(sysMsg, wakes)
	wakes = b.admit(st, sysMsg, wakes)
	n.settleRun(st)
	r.UpdatedAt = sysMsg.At
	room := cloneRoom(r)
	if err := b.save(st); err != nil {
		b.mu.Unlock()
		return nil, err
	}
	b.mu.Unlock()

	if len(wakes) > 0 {
		got := n.wakeAll(ctx, room, wakes, before)
		b.mu.Lock()
		if b.rooms[id] == st {
			settle(sysMsg, got)
			n.settleRun(st)
			_ = b.save(st)
		}
		view := roomView(st)
		b.mu.Unlock()
		go n.drainRooms(context.Background())
		return view, nil
	}
	go n.drainRooms(context.Background())
	b.mu.Lock()
	defer b.mu.Unlock()
	return roomView(st), nil
}

// RevealIndependentRound forces reveal of the latest blind-review round (工单 #256).
func (n *Machine) RevealIndependentRound(_ context.Context, id string) (*machinev1.Room, error) {
	b := n.roomBook()
	b.mu.Lock()
	defer b.mu.Unlock()
	st, err := b.get(id)
	if err != nil {
		return nil, err
	}
	var targetRound string
	for i := len(st.msgs) - 1; i >= 0; i-- {
		if st.msgs[i].From == "owner" && st.msgs[i].BlindRoundId != "" {
			targetRound = st.msgs[i].BlindRoundId
			break
		}
	}
	if targetRound != "" {
		revealBlindRoundLocked(st, targetRound, true)
		n.settleRun(st)
		if err := b.save(st); err != nil {
			return nil, err
		}
	}
	return roomView(st), nil
}

// selectWakesForMode picks which room members to wake for an owner message
// according to the room's discussion mode (工单 #256).
func selectWakesForMode(r *machinev1.Room, msg *machinev1.RoomMessage, text string, light bool) []wake {
	var wakes []wake
	add := func(mem *machinev1.RoomMember, prompt string) {
		wakes = append(wakes, wake{mem: proto.Clone(mem).(*machinev1.RoomMember), text: prompt, light: light})
	}
	if r.Direct {
		for _, mem := range r.Members {
			add(mem, text)
		}
		return wakes
	}
	if len(msg.Mentions) > 0 {
		prompt := text
		if r.Mode == machinev1.RoomMode_ROOM_MODE_INDEPENDENT {
			msg.BlindRoundId = msg.MessageId
			prompt = "[独立评审模式：请独立分析并给出你的结论，不要假设或参考其他成员的回答]\n\n" + text
		}
		for _, mem := range orderedMembers(r) {
			if slices.Contains(msg.Mentions, mem.BotKey) {
				add(mem, prompt)
			}
		}
		return wakes
	}
	switch r.Mode {
	case machinev1.RoomMode_ROOM_MODE_DESIGNATED:
		target := memberOf(r, r.DefaultSpeaker)
		if target == nil && len(r.Members) > 0 {
			target = r.Members[0]
		}
		if target != nil {
			add(target, text)
		}
	case machinev1.RoomMode_ROOM_MODE_PARALLEL:
		for _, mem := range orderedMembers(r) {
			add(mem, text)
		}
	case machinev1.RoomMode_ROOM_MODE_INDEPENDENT:
		msg.BlindRoundId = msg.MessageId
		prompt := "[独立评审模式：请独立分析并给出你的结论，不要假设或参考其他成员的回答]\n\n" + text
		for _, mem := range orderedMembers(r) {
			add(mem, prompt)
		}
	case machinev1.RoomMode_ROOM_MODE_ROUNDTABLE:
		ord := orderedMembers(r)
		if len(ord) > 0 {
			add(ord[0], text)
		}
	default:
		if light {
			for _, mem := range r.Members {
				add(mem, text)
			}
		}
	}
	return wakes
}
