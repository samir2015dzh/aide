package machine

import (
	"cmp"
	"context"
	"errors"
	"fmt"
	"slices"
	"time"

	"connectrpc.com/connect"
	"google.golang.org/protobuf/proto"
	"google.golang.org/protobuf/types/known/timestamppb"

	inboxv1 "github.com/samir2015dzh/aide/gen/go/aide/inbox/v1"
	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	relayv1 "github.com/samir2015dzh/aide/gen/go/aide/relay/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

// What a room's host keeps an eye on (批 H):
//
//   - 工单 #70: no more than roomMaxBusy bots at work for the rooms here at
//     once. A wake past that waits, its copy marked queued in the room, and
//     goes as soon as one of those at work is done (answered, failed, the
//     room stopped). And a member woken that shows no sign of life for
//     roomQuiet is told of to the owner, once.
//   - 工单 #71: what the post office says of each copy that went there: the
//     member took it ("taken", or further) — the copy is then taken, not
//     just sent; the post office refused or let it expire — said so.
//   - 工单 #160: a copy still not taken roomUntaken on is told of to the
//     owner, once: it may not arrive (the post office keeps it for its
//     retention, a month, before it expires); and one that expired is told
//     of too, not only marked failed.
//   - 工单 #74: what this machine's coding agents said for a room another
//     machine hosts, while that host is away, waits at the post office: the
//     status lists it (RoomOutbox) until the host takes it, so the owner's
//     devices can show it waits.

const (
	roomMaxBusy  = 8
	roomQuiet    = 2 * time.Minute
	roomWatchGap = 5 * time.Second
	// roomUntaken: sent and not taken for so long, a copy may not arrive (工单 #160); what the owner is told says
	// "a day".
	roomUntaken = 24 * time.Hour
)

// roomSkipAfter: a member woken at a round table and not answering for so
// long is skipped, and the table goes on without it (工单 #159). Three
// minutes: a minute after the owner is told it is quiet (roomQuiet), so the
// owner has that minute to step in; an agent that takes its letters at once
// answers well within it, and one that doesn't take it in three minutes is
// not coming in this turn. Not a setting; a var only so tests can shorten it.
var roomSkipAfter = 3 * time.Minute

// roomQueued is a wake waiting for a free place (工单 #70), kept with its room.
type roomQueued struct {
	Msg     string    `json:"msg"`
	Copy    string    `json:"copy"`
	Bot     string    `json:"bot"`
	Speaker string    `json:"speaker,omitempty"`
	Text    string    `json:"text"`
	Light   bool      `json:"light,omitempty"`
	At      time.Time `json:"at"`
}

// roomOut is a reply this machine sent a room's host (工单 #74).
type roomOut struct {
	room, host string
	at         time.Time
	// msg: the reply, until the post office has it (工单 #239 R-04); sending: it is being handed it.
	msg     *inboxv1.Message
	sending bool
}

// busy is how many wakes of the rooms here wait for their member (b.mu held).
func (b *roomBook) busy() int {
	n := 0
	for _, st := range b.rooms {
		for _, m := range st.msgs {
			for _, d := range m.Deliveries {
				// One at the post office a day and not taken (工单 #160) is no bot at work: it holds no
				// place, or letters to agents that can't be reached would keep every room here waiting (工单 #168).
				// Nor one taken a day ago and still not answered (工单 #239 R-01).
				if d.State == machinev1.RoomDeliveryState_ROOM_DELIVERY_STATE_SENT && !d.Untaken || d.State == machinev1.RoomDeliveryState_ROOM_DELIVERY_STATE_TAKEN && !b.overdue[d.CopyId] {
					n++
				}
			}
		}
	}
	return n
}

// admit lets go as many of msg's wakes (pending marked them sent) as there is
// room for; the others wait in the room's queue, their copies marked queued
// (b.mu held).
func (b *roomBook) admit(st *roomState, msg *machinev1.RoomMessage, wakes []wake) []wake {
	free := roomMaxBusy - (b.busy() - len(wakes))
	if free >= len(wakes) {
		for _, w := range wakes {
			b.woken[w.copyID] = time.Now()
		}
		return wakes
	}
	free = max(free, 0)
	now := time.Now()
	for _, w := range wakes[:free] {
		b.woken[w.copyID] = now
	}
	for _, w := range wakes[free:] {
		for _, d := range msg.Deliveries {
			if d.CopyId == w.copyID {
				d.State = machinev1.RoomDeliveryState_ROOM_DELIVERY_STATE_QUEUED
			}
		}
		st.queue = append(st.queue, roomQueued{Msg: msg.MessageId, Copy: w.copyID, Bot: w.mem.BotKey, Speaker: w.speaker, Text: w.text, Light: w.light, At: now})
	}
	return wakes[:free]
}

// drainRooms wakes those waiting in the rooms' queues, oldest first, while
// there is room (工单 #70).
func (n *Machine) drainRooms(ctx context.Context) {
	b := n.roomBook()
	type next struct {
		st     *roomState
		msg    *machinev1.RoomMessage
		room   *machinev1.Room
		w      wake
		before []*machinev1.RoomMessage
	}
	b.mu.Lock()
	free := roomMaxBusy - b.busy()
	var go_ []next
	for free > 0 {
		var st *roomState
		for _, x := range b.rooms {
			// Of the same instant (Windows' clock is coarse), by the copies' ids, which only grow.
			if len(x.queue) > 0 && (st == nil || cmp.Or(x.queue[0].At.Compare(st.queue[0].At), cmp.Compare(x.queue[0].Copy, st.queue[0].Copy)) < 0) {
				st = x
			}
		}
		if st == nil {
			break
		}
		q := st.queue[0]
		st.queue = st.queue[1:]
		i := slices.IndexFunc(st.msgs, func(m *machinev1.RoomMessage) bool { return m.MessageId == q.Msg })
		mem := memberOf(st.room, q.Bot)
		if i < 0 || mem == nil {
			continue
		}
		msg := st.msgs[i]
		for _, d := range msg.Deliveries {
			if d.CopyId == q.Copy {
				d.State = machinev1.RoomDeliveryState_ROOM_DELIVERY_STATE_SENT
			}
		}
		b.woken[q.Copy] = time.Now()
		go_ = append(go_, next{st: st, msg: msg, room: cloneRoom(st.room), w: wake{mem: proto.Clone(mem).(*machinev1.RoomMember), speaker: q.Speaker, text: q.Text, copyID: q.Copy, light: q.Light, wrapUp: msg.System}, before: lastMsgs(st.msgs[:i])})
		n.settleRun(st)
		b.save(st)
		free--
	}
	b.mu.Unlock()
	for _, x := range go_ {
		d := n.wakeMember(ctx, x.room, x.w, x.before)
		b.mu.Lock()
		if b.rooms[x.room.RoomId] != x.st {
			b.mu.Unlock()
			continue
		}
		settle(x.msg, []*machinev1.RoomDelivery{d})
		n.settleRun(x.st)
		b.save(x.st)
		b.mu.Unlock()
	}
}

// dropQueued: a stopped room wakes nobody more; its waiting wakes fail, said so (b.mu held).
func dropQueued(st *roomState) {
	for _, q := range st.queue {
		for _, m := range st.msgs {
			for _, d := range m.Deliveries {
				if d.CopyId == q.Copy && d.State == machinev1.RoomDeliveryState_ROOM_DELIVERY_STATE_QUEUED {
					d.State, d.Reason = machinev1.RoomDeliveryState_ROOM_DELIVERY_STATE_FAILED, "房间停下了：没有再叫醒它"
				}
			}
		}
	}
	st.queue = nil
}

// roomWatch looks at the rooms here every few seconds until ctx is done.
func (n *Machine) roomWatch(ctx context.Context) {
	t := time.NewTicker(roomWatchGap)
	defer t.Stop()
	for {
		select {
		case <-ctx.Done():
			return
		case <-t.C:
			n.roomTick(ctx, time.Now())
		}
	}
}

// roomTick: what the post office says of the copies and replies that went
// there; members woken and quiet; then those waiting, woken while there is room.
func (n *Machine) roomTick(ctx context.Context, now time.Time) {
	b := n.roomBook()
	b.mu.Lock()
	var ids []string
	for _, st := range b.rooms {
		for _, m := range st.msgs {
			for _, d := range m.Deliveries {
				if d.State != machinev1.RoomDeliveryState_ROOM_DELIVERY_STATE_SENT {
					continue
				}
				if mem := memberOf(st.room, d.BotKey); mem != nil && (mem.Address != "" || mem.MachineId != n.machineID) {
					ids = append(ids, d.CopyId)
				}
			}
		}
	}
	// Replies not handed to the post office yet are tried again, not asked after (工单 #239 R-04).
	var unsent []string
	for id, o := range b.outbox {
		if o.msg != nil {
			unsent = append(unsent, id)
		} else {
			ids = append(ids, id)
		}
	}
	b.mu.Unlock()
	for _, id := range unsent {
		n.sendRoomOut(id)
	}

	states := map[string]string{}
	for len(ids) > 0 {
		batch := ids[:min(100, len(ids))]
		ids = ids[len(batch):]
		got, err := b.states(ctx, batch)
		if err != nil {
			break // not connected now: next time
		}
		for k, v := range got {
			states[k] = v
		}
	}

	type cand struct {
		room, copy string
		mem        *machinev1.RoomMember
		state      machinev1.RoomDeliveryState
		woke       time.Time
	}
	var cands []cand
	type told struct{ room, name, line string }
	var tell []told
	b.mu.Lock()
	live, overdue := map[string]bool{}, map[string]bool{}
	gone := false
	for id, o := range b.outbox {
		if s, ok := states[id]; (ok && s != "waiting") || now.Sub(o.at) > 7*24*time.Hour {
			delete(b.outbox, id)
			gone = true
		}
	}
	if gone {
		n.saveOutbox(b)
	}
	for _, st := range b.rooms {
		changed := false
		// The owner is told, in the room and on their devices (工单 #160).
		notice := func(line string) {
			st.room.Notice, st.room.NoticeAt = line, timestamppb.New(now)
			tell = append(tell, told{st.room.RoomId, st.room.Name, line})
		}
		for _, m := range st.msgs {
			for _, d := range m.Deliveries {
				mem := memberOf(st.room, d.BotKey)
				if d.State == machinev1.RoomDeliveryState_ROOM_DELIVERY_STATE_SENT {
					switch states[d.CopyId] {
					case "taken", "handed", "handled", "held":
						d.State, changed = machinev1.RoomDeliveryState_ROOM_DELIVERY_STATE_TAKEN, true
					case "refused":
						d.State, d.Reason, changed = machinev1.RoomDeliveryState_ROOM_DELIVERY_STATE_REFUSED, "对方没有收下这条", true
					case "expired":
						d.State, d.Reason, changed = machinev1.RoomDeliveryState_ROOM_DELIVERY_STATE_FAILED, "在邮局放太久过期了，对方一直没来取", true
						if mem != nil {
							notice(fmt.Sprintf("%s 一直没来取信：消息在邮局放到过期，没有送到", mem.Name))
						}
					}
				}
				if d.State == machinev1.RoomDeliveryState_ROOM_DELIVERY_STATE_SENT || d.State == machinev1.RoomDeliveryState_ROOM_DELIVERY_STATE_TAKEN {
					live[d.CopyId] = true
				}
				if !live[d.CopyId] {
					continue
				}
				woke := m.At.AsTime()
				if w, ok := b.woken[d.CopyId]; ok {
					woke = w
				}
				// At the post office a day and not taken: it may not arrive. Said instead of quiet, were that not said yet.
				if d.State == machinev1.RoomDeliveryState_ROOM_DELIVERY_STATE_SENT && !d.Untaken && mem != nil && now.Sub(woke) >= roomUntaken {
					d.Untaken, d.Reminded, changed = true, true, true
					notice(fmt.Sprintf("%s 已一天没来取信，这条消息可能送不到", mem.Name))
				}
				// Taken a day ago and not answered (an answer that didn't say which it answers, a turn cut
				// short): it holds a place no more (工单 #239 R-01).
				if d.State == machinev1.RoomDeliveryState_ROOM_DELIVERY_STATE_TAKEN && now.Sub(woke) >= roomUntaken {
					overdue[d.CopyId] = true
				}
				if d.Reminded {
					continue
				}
				if mem != nil && now.Sub(woke) >= roomQuiet {
					cands = append(cands, cand{room: st.room.RoomId, copy: d.CopyId, mem: proto.Clone(mem).(*machinev1.RoomMember), state: d.State, woke: woke})
				}
			}
		}
		if changed {
			n.settleRun(st)
			b.save(st)
		}
	}
	for id := range b.woken {
		if !live[id] {
			delete(b.woken, id)
		}
	}
	b.overdue = overdue
	b.mu.Unlock()

	// Sessions are read without the rooms' lock (a session's turn ending takes it).
	quiet := map[string]bool{}
	for _, c := range cands {
		if !n.stirring(c.mem, c.state, c.woke) {
			quiet[c.copy] = true
		}
	}
	b.mu.Lock()
	for _, c := range cands {
		st := b.rooms[c.room]
		if !quiet[c.copy] || st == nil {
			continue
		}
		for _, m := range st.msgs {
			for _, d := range m.Deliveries {
				if d.CopyId != c.copy || d.Reminded || (d.State != machinev1.RoomDeliveryState_ROOM_DELIVERY_STATE_SENT && d.State != machinev1.RoomDeliveryState_ROOM_DELIVERY_STATE_TAKEN) {
					continue
				}
				d.Reminded = true
				line := fmt.Sprintf("%s 被叫醒两分钟了，还没动静", c.mem.Name)
				st.room.Notice, st.room.NoticeAt = line, timestamppb.New(now)
				tell = append(tell, told{st.room.RoomId, st.room.Name, line})
				b.save(st)
			}
		}
	}
	b.mu.Unlock()
	for _, x := range tell {
		go n.notify(&sessionv1.Notice{Kind: "room", At: timestamppb.New(now), Title: x.name, RoomId: x.room, RoomLine: x.line}, "room:"+x.room, func() {})
	}
	n.roomStaleWakes(now)
	n.skipQuiet(ctx, now)
	n.drainRooms(ctx)
}

// roomStaleWake: a room's session here with no turn under way for so long
// has none coming for the wake it is said to be at work on.
const roomStaleWake = time.Minute

// roomStaleWakes: a session here said to be at work on a room's wake, or
// holding wakes, though it has had no turn under way for roomStaleWake, or
// is gone (the turn's end lost to a restart, a wake left over from before
// 工单 #239 R-02, the owner's turn it waited for ending as it was held),
// lets that wake go, and a wake held behind it goes: none waits for good.
func (n *Machine) roomStaleWakes(now time.Time) {
	if n.sessions == nil {
		return
	}
	b := n.roomBook()
	b.mu.Lock()
	var sids []string
	inFlight := map[string]bool{}
	for id, l := range b.links {
		if l.Wake != "" || len(l.Held) > 0 {
			sids = append(sids, id)
			inFlight[id] = l.Wake != ""
		}
	}
	b.mu.Unlock()
	// Sessions are read without the rooms' lock (a session's turn ending takes it).
	for _, id := range sids {
		s, err := n.sessions.Get(&Principal{Kind: PrincipalOwner}, id)
		switch {
		case err != nil && connect.CodeOf(err) != connect.CodeNotFound:
			continue
		// Held only, for a turn that was under way as it came (the owner's own, or one ending as it was
		// held): it goes once there is none, its end long told.
		case err == nil && (turnBusy(s.Status) || inFlight[id] && now.Sub(s.GetProgress().GetLastEventAt().AsTime()) < roomStaleWake):
			continue
		}
		b.mu.Lock()
		if l := b.links[id]; l != nil && l.Wake != "" {
			l.Wake, l.Wakes = "", nil
			n.saveRoomLinks(b)
		}
		b.mu.Unlock()
		n.roomWakeNext(id)
	}
}

// skipQuiet: at a round table under way, a member woken and silent for
// roomSkipAfter is skipped and the table goes on (工单 #159, skip). A coding
// agent here whose session is still at work is not silent: it counts from
// its session's last event.
func (n *Machine) skipQuiet(ctx context.Context, now time.Time) {
	b := n.roomBook()
	type cand struct {
		room, copy string
		mem        *machinev1.RoomMember
		woke       time.Time
	}
	var cands []cand
	b.mu.Lock()
	for _, st := range b.rooms {
		if st.room.Mode != machinev1.RoomMode_ROOM_MODE_ROUNDTABLE || st.room.Direct || st.room.Run != machinev1.RoomRun_ROOM_RUN_RUNNING {
			continue
		}
		for _, m := range chain(st) {
			for _, d := range m.Deliveries {
				if d.State != machinev1.RoomDeliveryState_ROOM_DELIVERY_STATE_SENT && d.State != machinev1.RoomDeliveryState_ROOM_DELIVERY_STATE_TAKEN {
					continue
				}
				woke := m.At.AsTime()
				if w, ok := b.woken[d.CopyId]; ok {
					woke = w
				}
				if mem := memberOf(st.room, d.BotKey); mem != nil && now.Sub(woke) >= roomSkipAfter {
					cands = append(cands, cand{room: st.room.RoomId, copy: d.CopyId, mem: proto.Clone(mem).(*machinev1.RoomMember), woke: woke})
				}
			}
		}
	}
	b.mu.Unlock()

	// Sessions are read without the rooms' lock (a session's turn ending takes it).
	since := map[string]time.Time{}
	for _, c := range cands {
		since[c.copy] = c.woke
		if t := n.atWork(c.mem); t.After(c.woke) {
			since[c.copy] = t
		}
	}
	type next struct {
		st      *roomState
		carrier *machinev1.RoomMessage
		room    *machinev1.Room
		wakes   []wake
		before  []*machinev1.RoomMessage
		notice  string
	}
	var todo []next
	b.mu.Lock()
	for _, c := range cands {
		st := b.rooms[c.room]
		if st == nil || st.room.Run != machinev1.RoomRun_ROOM_RUN_RUNNING || now.Sub(since[c.copy]) < roomSkipAfter {
			continue
		}
		m, d := waitingCopy(st, c.copy)
		if d == nil {
			continue // answered meanwhile
		}
		x := next{st: st}
		x.carrier, x.wakes, x.notice = n.skip(st, m, d, now.Sub(c.woke))
		if x.carrier != nil {
			x.wakes = pending(x.carrier, x.wakes)
			x.wakes = b.admit(st, x.carrier, x.wakes)
			x.before = lastMsgs(st.msgs[:slices.Index(st.msgs, x.carrier)])
		}
		n.settleRun(st)
		st.room.UpdatedAt = timestamppb.Now()
		if x.notice != "" {
			st.room.Notice, st.room.NoticeAt = x.notice, timestamppb.Now()
		}
		b.save(st)
		x.room = cloneRoom(st.room)
		todo = append(todo, x)
	}
	b.mu.Unlock()
	for _, x := range todo {
		got := n.wakeAll(ctx, x.room, x.wakes, x.before)
		b.mu.Lock()
		if b.rooms[x.room.RoomId] != x.st {
			b.mu.Unlock()
			continue
		}
		if x.carrier != nil {
			settle(x.carrier, got)
			if x.carrier.System {
				wrapNotSent(x.st, x.carrier)
			}
		}
		n.settleRun(x.st)
		b.save(x.st)
		b.mu.Unlock()
		if x.notice != "" {
			go n.notify(&sessionv1.Notice{Kind: "room", At: timestamppb.Now(), Title: x.room.Name, RoomId: x.room.RoomId, RoomLine: x.notice}, "room:"+x.room.RoomId, func() {})
		}
	}
}

// skip marks a member's wake skipped, the room saying who and how long it
// was waited for (工单 #159). When the table waits on nobody else, the same
// word goes to the next in the room's order it has not reached yet (nor the
// one who said it); with nobody left, the last bot to speak wraps the table
// up, or, before any did, it stops. What to wake, on which message (b.mu held).
func (n *Machine) skip(st *roomState, msg *machinev1.RoomMessage, d *machinev1.RoomDelivery, waited time.Duration) (carrier *machinev1.RoomMessage, wakes []wake, notice string) {
	r := st.room
	name := d.BotKey
	if m := memberOf(r, d.BotKey); m != nil {
		name = m.Name
	}
	d.State, d.Reason = machinev1.RoomDeliveryState_ROOM_DELIVERY_STATE_SKIPPED, fmt.Sprintf("%s 超时未回复（等了 %s），已跳过", name, waitWords(waited))
	n.audit.Log(AuditRecord{Kind: "room.skip", Subject: "owner", Session: r.RoomId, Decision: "allow", Detail: "to=" + d.BotKey})
	say := func(text string) {
		st.msgs = append(st.msgs, &machinev1.RoomMessage{MessageId: newID("msg_"), RoomId: r.RoomId, From: "system", System: true, Round: r.Round, At: timestamppb.Now(), Text: text})
	}
	for _, m := range chain(st) {
		for _, x := range m.Deliveries {
			if x.State == machinev1.RoomDeliveryState_ROOM_DELIVERY_STATE_SENT || x.State == machinev1.RoomDeliveryState_ROOM_DELIVERY_STATE_TAKEN || x.State == machinev1.RoomDeliveryState_ROOM_DELIVERY_STATE_QUEUED {
				say(d.Reason + "；圆桌在等别的成员。")
				return nil, nil, ""
			}
		}
	}
	not := []string{msg.From}
	for _, x := range msg.Deliveries {
		not = append(not, x.BotKey)
	}
	speaker := memberOf(r, msg.From)
	if to := nextInTurn(r, d.BotKey, not...); to != nil {
		w := wake{mem: proto.CloneOf(to), text: msg.Text}
		if msg.System { // a call to wrap up
			w.wrapUp, w.text = true, fmt.Sprintf("原本请来收口的 %s 超时未回复", name)
			say(fmt.Sprintf("%s；改请 %s 汇总共识收口。", d.Reason, to.Name))
			return msg, []wake{w}, ""
		}
		if speaker != nil {
			w.speaker = speaker.Name
		}
		say(fmt.Sprintf("%s；圆桌继续，交给 %s 接力。", d.Reason, to.Name))
		return msg, []wake{w}, ""
	}
	if speaker == nil {
		// Nobody answered the owner, or nobody is left to wrap up.
		say(d.Reason + "；没有别的成员接得上，圆桌停下了。你说一句，就从头开始。")
		if msg.System {
			tableOver(r)
		}
		return nil, nil, "圆桌停下了：没有成员接得上"
	}
	call, w := wrapUp(r, proto.CloneOf(speaker), "没有别的成员能接力了", d.Reason+"；没有别的成员能接力，")
	st.msgs = append(st.msgs, call)
	return call, []wake{w}, ""
}

// waitingCopy is the message since the owner last spoke whose copy id still
// waits for its member, and that delivery; nil when none (b.mu held).
func waitingCopy(st *roomState, id string) (*machinev1.RoomMessage, *machinev1.RoomDelivery) {
	for _, m := range chain(st) {
		for _, d := range m.Deliveries {
			if d.CopyId == id && (d.State == machinev1.RoomDeliveryState_ROOM_DELIVERY_STATE_SENT || d.State == machinev1.RoomDeliveryState_ROOM_DELIVERY_STATE_TAKEN) {
				return m, d
			}
		}
	}
	return nil, nil
}

// chain is the room's messages since the owner last spoke, the owner's word
// first (b.mu held).
func chain(st *roomState) []*machinev1.RoomMessage {
	for i := len(st.msgs) - 1; i >= 0; i-- {
		if startsTurn(st.msgs[i]) {
			return st.msgs[i:]
		}
	}
	return st.msgs
}

// waitWords is how long, in the room's words.
func waitWords(d time.Duration) string {
	d = d.Round(time.Second)
	m, s := int(d/time.Minute), int(d%time.Minute/time.Second)
	switch {
	case m == 0:
		return fmt.Sprintf("%d 秒", s)
	case s == 0:
		return fmt.Sprintf("%d 分钟", m)
	}
	return fmt.Sprintf("%d 分 %d 秒", m, s)
}

// atWork is when a coding agent here last showed its session at work; zero
// for any other member. Called without b.mu.
func (n *Machine) atWork(mem *machinev1.RoomMember) time.Time {
	if mem.MachineId != n.machineID || mem.SessionId == "" || n.sessions == nil {
		return time.Time{}
	}
	s, err := n.sessions.Get(&Principal{Kind: PrincipalOwner}, mem.SessionId)
	if err != nil || s.GetProgress().GetLastEventAt() == nil {
		return time.Time{}
	}
	return s.GetProgress().GetLastEventAt().AsTime()
}

// stirring tells whether a member woken at woke shows a sign of life (工单
// #70): one elsewhere has taken its copy from the post office; one here has
// had its session at work since. Called without b.mu.
func (n *Machine) stirring(mem *machinev1.RoomMember, state machinev1.RoomDeliveryState, woke time.Time) bool {
	if state != machinev1.RoomDeliveryState_ROOM_DELIVERY_STATE_TAKEN {
		return false
	}
	if mem.MachineId != n.machineID || mem.SessionId == "" || n.sessions == nil {
		return true
	}
	s, err := n.sessions.Get(&Principal{Kind: PrincipalOwner}, mem.SessionId)
	if err != nil {
		return false
	}
	last := s.GetProgress().GetLastEventAt()
	return last != nil && last.AsTime().After(woke)
}

// messageStates is what the post office says of messages (by id): "waiting", "taken", "handed", …
func (n *Machine) messageStates(ctx context.Context, ids []string) (map[string]string, error) {
	n.mu.Lock()
	conn := n.conn
	n.mu.Unlock()
	if conn == nil {
		return nil, errors.New("not connected")
	}
	ms, err := n.messageService(conn)
	if err != nil {
		return nil, err
	}
	ctx, cancel := context.WithTimeout(ctx, 10*time.Second)
	defer cancel()
	res, err := ms.Status(ctx, &relayv1.MessageStatusRequest{MessageIds: ids})
	if err != nil {
		return nil, err
	}
	out := map[string]string{}
	for _, s := range res.States {
		out[s.MessageId] = s.State
	}
	return out, nil
}

// roomOutboxInStatus is what waits at the post office for rooms' hosts, by room (工单 #74).
func (n *Machine) roomOutboxInStatus() []*machinev1.RoomOutbox {
	b := n.roomBook()
	b.mu.Lock()
	defer b.mu.Unlock()
	by := map[string]*machinev1.RoomOutbox{}
	for _, o := range b.outbox {
		x := by[o.room]
		if x == nil {
			x = &machinev1.RoomOutbox{RoomId: o.room, HostMachineId: o.host, Since: timestamppb.New(o.at)}
			by[o.room] = x
		}
		x.Replies++
		if o.at.Before(x.Since.AsTime()) {
			x.Since = timestamppb.New(o.at)
		}
	}
	out := make([]*machinev1.RoomOutbox, 0, len(by))
	for _, x := range by {
		out = append(out, x)
	}
	slices.SortFunc(out, func(a, b *machinev1.RoomOutbox) int { return a.Since.AsTime().Compare(b.Since.AsTime()) })
	return out
}
