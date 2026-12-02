package machine

import (
	"strings"

	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
)

// A personal agent that connected again (工单 #234): the MCP gateway gives
// each connection a key of its own, so a client id of its own, and revokes
// the app's older connection. The rooms named the older client: its direct
// conversations no longer opened for it (OpenDirectRoom matched the new id),
// what was said and any message stuck in them out of reach, and sent to an
// address that was revoked. The new grant names the clients it took the
// place of (Grant.replaces_client_ids); the rooms are moved to it here, so
// its conversations are its own again and go to where it is now.

// successors is, for each client a live grant here took the place of, the
// client that has its place now.
func (n *Machine) successors() map[string]string {
	next := map[string]string{}
	for _, g := range n.Local().Grants() {
		for _, old := range g.ReplacesClientIds {
			if old != "" && old != g.ClientId {
				next[old] = g.ClientId
			}
		}
	}
	// A client that took the place of one, then had its own place taken: the newest.
	for old, to := range next {
		seen := map[string]bool{old: true}
		for next[to] != "" && !seen[to] {
			seen[to] = true
			to = next[to]
		}
		next[old] = to
	}
	return next
}

// moveRooms moves each room's personal agents that connected again to the
// clients they are now (saved when changed).
func (n *Machine) moveRooms() {
	next := n.successors()
	if len(next) == 0 {
		return
	}
	b := n.roomBook()
	b.mu.Lock()
	defer b.mu.Unlock()
	for _, st := range b.rooms {
		if st.room.Shadow {
			continue
		}
		if moved := moveRoom(st, next); len(moved) > 0 {
			if err := b.save(st); err != nil {
				n.log.Warn("a room whose agent connected again not kept", "room", st.room.RoomId, "err", err)
			}
			n.audit.Log(AuditRecord{Kind: "room.move", Subject: "owner", Session: st.room.RoomId, Decision: "allow", Detail: strings.Join(moved, ",")})
		}
	}
}

func deliveryRank(s machinev1.RoomDeliveryState) int {
	switch s {
	case machinev1.RoomDeliveryState_ROOM_DELIVERY_STATE_REPLIED:
		return 6
	case machinev1.RoomDeliveryState_ROOM_DELIVERY_STATE_TAKEN:
		return 5
	case machinev1.RoomDeliveryState_ROOM_DELIVERY_STATE_SENT:
		return 4
	case machinev1.RoomDeliveryState_ROOM_DELIVERY_STATE_QUEUED:
		return 3
	case machinev1.RoomDeliveryState_ROOM_DELIVERY_STATE_SKIPPED:
		return 2
	case machinev1.RoomDeliveryState_ROOM_DELIVERY_STATE_REFUSED:
		return 1
	default:
		return 0
	}
}

func dedupeStrings(in []string) []string {
	if len(in) <= 1 {
		return in
	}
	seen := make(map[string]bool, len(in))
	out := in[:0]
	for _, s := range in {
		if !seen[s] {
			seen[s] = true
			out = append(out, s)
		}
	}
	return out
}

// moveRoom puts a room's members that connected again under the clients
// they are now: their bot keys and addresses, and theirs in what was said
// (who said it, whom it went to, whom it named). A member there under both
// is there once. It returns "c:old>c:new" for each moved.
func moveRoom(st *roomState, next map[string]string) []string {
	keys := map[string]string{}
	var moved []string
	there := map[string]bool{}
	for _, m := range st.room.Members {
		there[m.BotKey] = true
	}
	kept := make([]*machinev1.RoomMember, 0, len(st.room.Members))
	for _, m := range st.room.Members {
		id, personal := strings.CutPrefix(m.BotKey, "c:")
		to := next[id]
		if !personal || to == "" {
			kept = append(kept, m)
			continue
		}
		from, now := m.BotKey, "c:"+to
		keys[from] = now
		moved = append(moved, from+">"+now)
		if there[now] {
			continue // there already as it is now
		}
		there[now] = true
		m.BotKey, m.Address = now, to
		kept = append(kept, m)
	}
	st.room.Members = kept
	if len(keys) == 0 {
		return nil
	}
	re := func(k string) string {
		if to, ok := keys[k]; ok {
			return to
		}
		return k
	}
	for _, msg := range st.msgs {
		msg.From = re(msg.From)
		if len(msg.Deliveries) > 0 {
			byBot := make(map[string]int, len(msg.Deliveries))
			deduped := make([]*machinev1.RoomDelivery, 0, len(msg.Deliveries))
			for _, d := range msg.Deliveries {
				d.BotKey = re(d.BotKey)
				if idx, ok := byBot[d.BotKey]; ok {
					if deliveryRank(d.State) > deliveryRank(deduped[idx].State) {
						deduped[idx] = d
					}
					continue
				}
				byBot[d.BotKey] = len(deduped)
				deduped = append(deduped, d)
			}
			msg.Deliveries = deduped
		}
		for i, k := range msg.Mentions {
			msg.Mentions[i] = re(k)
		}
		msg.Mentions = dedupeStrings(msg.Mentions)
		for i, k := range msg.Asks {
			msg.Asks[i] = re(k)
		}
		msg.Asks = dedupeStrings(msg.Asks)
	}
	if len(st.queue) > 0 {
		type qKey struct{ msg, bot string }
		queuedCopy := make(map[qKey]string, len(st.queue))
		for _, msg := range st.msgs {
			for _, d := range msg.Deliveries {
				if d.State == machinev1.RoomDeliveryState_ROOM_DELIVERY_STATE_QUEUED {
					queuedCopy[qKey{msg: msg.MessageId, bot: d.BotKey}] = d.CopyId
				}
			}
		}
		seen := make(map[qKey]bool, len(st.queue))
		qOut := make([]roomQueued, 0, len(st.queue))
		for _, q := range st.queue {
			q.Bot = re(q.Bot)
			k := qKey{msg: q.Msg, bot: q.Bot}
			wantCopy, ok := queuedCopy[k]
			if seen[k] || !ok {
				continue
			}
			q.Copy = wantCopy
			seen[k] = true
			qOut = append(qOut, q)
		}
		st.queue = qOut
	}
	return moved
}
