//! `roommove.go`: a personal agent that connected again (工单 #234): the
//! MCP gateway gives each connection a key of its own, so a client id of
//! its own, and revokes the app's older connection. The rooms named the
//! older client: its direct conversations no longer opened for it, what was
//! said and any message stuck in them out of reach, and sent to an address
//! that was revoked. The new grant names the clients it took the place of
//! (Grant.replaces_client_ids); the rooms are moved to it here, so its
//! conversations are its own again and go to where it is now.
//! (`successors` is in receipts277.rs.)

use std::collections::{HashMap, HashSet};

use aide_proto::aide::machine::v1::{RoomDelivery, RoomDeliveryState as DS};

use crate::Machine;
use crate::audit::AuditRecord;
use crate::rooms::{RoomState, save_room};
use crate::roomwatch::RoomQueued;

impl Machine {
    /// `moveRooms`: moves each room's personal agents that connected again
    /// to the clients they are now (saved when changed).
    pub(crate) fn move_rooms(&self) {
        let next = self.successors();
        if next.is_empty() {
            return;
        }
        let mut b = self.book();
        let dir = b.dir.clone();
        for st in b.rooms.values_mut() {
            if st.room.shadow {
                continue;
            }
            let moved = move_room(st, &next);
            if moved.is_empty() {
                continue;
            }
            if let Err(e) = save_room(&dir, st) {
                self.warn(
                    "a room whose agent connected again not kept",
                    &[("room", st.room.room_id.clone()), ("err", e.to_string())],
                );
            }
            self.audit_log(AuditRecord {
                kind: "room.move".into(),
                subject: "owner".into(),
                session: st.room.room_id.clone(),
                decision: "allow".into(),
                detail: moved.join(","),
                ..Default::default()
            });
        }
    }
}

/// `deliveryRank`.
pub(crate) fn delivery_rank(s: &buffa::EnumValue<DS>) -> u8 {
    match s.as_known() {
        Some(DS::ROOM_DELIVERY_STATE_REPLIED) => 6,
        Some(DS::ROOM_DELIVERY_STATE_TAKEN) => 5,
        Some(DS::ROOM_DELIVERY_STATE_SENT) => 4,
        Some(DS::ROOM_DELIVERY_STATE_QUEUED) => 3,
        Some(DS::ROOM_DELIVERY_STATE_SKIPPED) => 2,
        Some(DS::ROOM_DELIVERY_STATE_REFUSED) => 1,
        _ => 0,
    }
}

/// `dedupeStrings`.
pub(crate) fn dedupe_strings(v: &mut Vec<String>) {
    let mut seen = HashSet::new();
    v.retain(|s| seen.insert(s.clone()));
}

/// `moveRoom`: puts a room's members that connected again under the
/// clients they are now: their bot keys and addresses, and theirs in what
/// was said (who said it, whom it went to, whom it named). A member there
/// under both is there once. "c:old>c:new" for each moved.
pub(crate) fn move_room(st: &mut RoomState, next: &HashMap<String, String>) -> Vec<String> {
    let mut keys: HashMap<String, String> = HashMap::new();
    let mut moved = Vec::new();
    let mut there: HashSet<String> = st.room.members.iter().map(|m| m.bot_key.clone()).collect();
    let mut kept = Vec::with_capacity(st.room.members.len());
    for mut m in std::mem::take(&mut st.room.members) {
        let to = m.bot_key.strip_prefix("c:").and_then(|id| next.get(id)).filter(|t| !t.is_empty()).cloned();
        let Some(to) = to else {
            kept.push(m);
            continue;
        };
        let (from, now) = (m.bot_key.clone(), format!("c:{to}"));
        keys.insert(from.clone(), now.clone());
        moved.push(format!("{from}>{now}"));
        if !there.insert(now.clone()) {
            continue; // there already as it is now
        }
        m.bot_key = now;
        m.address = to;
        kept.push(m);
    }
    st.room.members = kept;
    if keys.is_empty() {
        return Vec::new();
    }
    let re = |k: &str| keys.get(k).cloned().unwrap_or_else(|| k.to_string());
    for msg in &mut st.msgs {
        msg.from = re(&msg.from);
        if !msg.deliveries.is_empty() {
            let mut by_bot: HashMap<String, usize> = HashMap::new();
            let mut deduped: Vec<RoomDelivery> = Vec::with_capacity(msg.deliveries.len());
            for mut d in std::mem::take(&mut msg.deliveries) {
                d.bot_key = re(&d.bot_key);
                if let Some(&i) = by_bot.get(&d.bot_key) {
                    if delivery_rank(&d.state) > delivery_rank(&deduped[i].state) {
                        deduped[i] = d;
                    }
                    continue;
                }
                by_bot.insert(d.bot_key.clone(), deduped.len());
                deduped.push(d);
            }
            msg.deliveries = deduped;
        }
        for k in &mut msg.mentions {
            *k = re(k);
        }
        dedupe_strings(&mut msg.mentions);
        for k in &mut msg.asks {
            *k = re(k);
        }
        dedupe_strings(&mut msg.asks);
    }
    if !st.queue.is_empty() {
        let mut queued_copy: HashMap<(String, String), String> = HashMap::new();
        for msg in &st.msgs {
            for d in &msg.deliveries {
                if d.state == DS::ROOM_DELIVERY_STATE_QUEUED {
                    queued_copy.insert((msg.message_id.clone(), d.bot_key.clone()), d.copy_id.clone());
                }
            }
        }
        let mut seen = HashSet::new();
        let mut q_out: Vec<RoomQueued> = Vec::with_capacity(st.queue.len());
        for mut q in std::mem::take(&mut st.queue) {
            q.bot = re(&q.bot);
            let k = (q.msg.clone(), q.bot.clone());
            let Some(want) = queued_copy.get(&k) else { continue };
            if !seen.insert(k) {
                continue;
            }
            q.copy = want.clone();
            q_out.push(q);
        }
        st.queue = q_out;
    }
    moved
}
