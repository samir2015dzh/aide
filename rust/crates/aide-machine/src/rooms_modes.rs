//! `rooms_modes.go`: the rooms' discussion modes (工单 #256): the speaking
//! order, who an owner's word wakes in each mode, the independent review's
//! blind rounds and their reveal, and pausing and resuming a round table.

use std::sync::Arc;

use aide_proto::aide::machine::v1::{Room, RoomDeliveryState as DS, RoomMember, RoomMessage, RoomMode, RoomRun};

use crate::rooms::{
    RoomState, Wake, clone_room, cmp_or, last_msgs, member_of, new_id, next_in_turn, pending, read_only, room_view,
    save_room, settle, settle_run, starts_turn, ts_now,
};
use crate::{Machine, Result};

/// The independent review's prompt prefix.
const INDEPENDENT: &str = "[独立评审模式：请独立分析并给出你的结论，不要假设或参考其他成员的回答]\n\n";

/// `orderedMembers`: the room's members in speaker_order (when configured)
/// followed by any remaining members in their declared order (工单 #256).
pub(crate) fn ordered_members(r: &Room) -> Vec<RoomMember> {
    if r.speaker_order.is_empty() {
        return r.members.clone();
    }
    let mut out = Vec::with_capacity(r.members.len());
    let mut seen = std::collections::HashSet::new();
    for k in &r.speaker_order {
        if let Some(m) = member_of(r, k)
            && seen.insert(m.bot_key.clone())
        {
            out.push(m.clone());
        }
    }
    for m in &r.members {
        if seen.insert(m.bot_key.clone()) {
            out.push(m.clone());
        }
    }
    out
}

/// `visibleRoomMsgs`: filters out unrevealed blind-review messages so peers
/// never see other participants' independent answers before reveal (工单
/// #256).
pub(crate) fn visible_room_msgs(msgs: &[RoomMessage]) -> Vec<RoomMessage> {
    msgs.iter().filter(|m| !m.hidden_blind).cloned().collect()
}

/// `blindRoundSettledLocked`: every delivery on the owner prompt for
/// blind_round_id has settled (replied, failed, refused, or skipped).
pub(crate) fn blind_round_settled(st: &RoomState, blind_round_id: &str) -> bool {
    if blind_round_id.is_empty() {
        return false;
    }
    let prompt = st
        .msgs
        .iter()
        .rev()
        .find(|m| m.message_id == blind_round_id || (starts_turn(m) && m.blind_round_id == blind_round_id));
    let Some(prompt) = prompt.filter(|p| !p.deliveries.is_empty()) else { return false };
    !prompt.deliveries.iter().any(|d| {
        d.state == DS::ROOM_DELIVERY_STATE_SENT
            || d.state == DS::ROOM_DELIVERY_STATE_TAKEN
            || d.state == DS::ROOM_DELIVERY_STATE_QUEUED
    })
}

/// At most n bytes of s, cut where a character ends.
fn cut_bytes(s: &str, n: usize) -> &str {
    let mut i = n.min(s.len());
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    &s[..i]
}

/// `revealBlindRoundLocked`: reveals all withheld answers for
/// blind_round_id and appends a deterministic summary message listing each
/// participant's verdict (工单 #256).
pub(crate) fn reveal_blind_round(st: &mut RoomState, blind_round_id: &str, forced: bool) -> bool {
    if blind_round_id.is_empty() {
        return false;
    }
    // Already revealed?
    if st.msgs.iter().any(|m| m.blind_summary && m.blind_round_id == blind_round_id) {
        return false;
    }
    let mut prompt: Option<RoomMessage> = None;
    let mut replies: Vec<(String, String)> = Vec::new();
    for m in &mut st.msgs {
        if m.message_id == blind_round_id {
            prompt = Some(m.clone());
        }
        if m.blind_round_id == blind_round_id && !starts_turn(m) && !m.system {
            m.hidden_blind = false;
            replies.push((m.from_name.clone(), m.text.clone()));
        }
    }
    let mut sb =
        String::from(if forced { "[独立评审汇总（提前揭晓）]\n" } else { "[独立评审汇总]\n" });
    for (name, text) in &replies {
        let mut excerpt = text.trim().to_string();
        if excerpt.len() > 400 {
            excerpt = format!("{}…", cut_bytes(&excerpt, 400));
        }
        sb.push_str(&format!("- **{name}**: {excerpt}\n"));
    }
    if let Some(prompt) = &prompt {
        for d in &prompt.deliveries {
            if d.state != DS::ROOM_DELIVERY_STATE_REPLIED {
                let name = member_of(&st.room, &d.bot_key).map_or_else(|| d.bot_key.clone(), |m| m.name.clone());
                let reason_text = if d.reason.is_empty() {
                    d.state.as_known().map_or_else(
                        || d.state.to_i32().to_string(),
                        |s| buffa::Enumeration::proto_name(&s).to_string(),
                    )
                } else {
                    d.reason.clone()
                };
                sb.push_str(&format!("- **{name}**（未返回）: {reason_text}\n"));
            }
        }
    }
    let summary = RoomMessage {
        message_id: new_id("msg_"),
        room_id: st.room.room_id.clone(),
        from: "system".into(),
        system: true,
        at: ts_now(),
        round: st.room.round,
        blind_round_id: blind_round_id.into(),
        blind_summary: true,
        text: sb.trim().to_string(),
        ..Default::default()
    };
    st.room.updated_at = summary.at.clone();
    st.msgs.push(summary);
    true
}

/// `selectWakesForMode`: picks which room members to wake for an owner
/// message according to the room's discussion mode (工单 #256).
pub(crate) fn select_wakes_for_mode(r: &Room, msg: &mut RoomMessage, text: &str, light: bool) -> Vec<Wake> {
    let mut wakes = Vec::new();
    let mut add = |mem: &RoomMember, prompt: &str| {
        wakes.push(Wake { mem: mem.clone(), text: prompt.into(), light, ..Default::default() });
    };
    if r.direct {
        for mem in &r.members {
            add(mem, text);
        }
        return wakes;
    }
    if !msg.mentions.is_empty() {
        let mut prompt = text.to_string();
        if r.mode == RoomMode::ROOM_MODE_INDEPENDENT {
            msg.blind_round_id = msg.message_id.clone();
            prompt = format!("{INDEPENDENT}{text}");
        }
        for mem in ordered_members(r) {
            if msg.mentions.contains(&mem.bot_key) {
                add(&mem, &prompt);
            }
        }
        return wakes;
    }
    match r.mode.as_known() {
        Some(RoomMode::ROOM_MODE_DESIGNATED) => {
            if let Some(target) = member_of(r, &r.default_speaker).or(r.members.first()) {
                add(target, text);
            }
        }
        Some(RoomMode::ROOM_MODE_PARALLEL) => {
            for mem in ordered_members(r) {
                add(&mem, text);
            }
        }
        Some(RoomMode::ROOM_MODE_INDEPENDENT) => {
            msg.blind_round_id = msg.message_id.clone();
            let prompt = format!("{INDEPENDENT}{text}");
            for mem in ordered_members(r) {
                add(&mem, &prompt);
            }
        }
        Some(RoomMode::ROOM_MODE_ROUNDTABLE) => {
            if let Some(first) = ordered_members(r).first() {
                add(first, text);
            }
        }
        _ => {
            if light {
                for mem in &r.members {
                    add(mem, text);
                }
            }
        }
    }
    wakes
}

/// A system line in a room.
fn system_line(st: &RoomState, text: &str) -> RoomMessage {
    RoomMessage {
        message_id: new_id("msg_"),
        room_id: st.room.room_id.clone(),
        from: "system".into(),
        system: true,
        at: ts_now(),
        round: st.room.round,
        text: text.into(),
        ..Default::default()
    }
}

impl Machine {
    /// `PauseRoom`: pauses an active roundtable discussion without
    /// discarding context (工单 #256).
    pub(crate) fn pause_room(&self, id: &str) -> Result<Room> {
        let mut b = self.book();
        let dir = b.dir.clone();
        let st = b.get(id)?;
        if st.room.shadow {
            return Err(read_only());
        }
        st.room.run = RoomRun::ROOM_RUN_PAUSED.into();
        let m = system_line(st, "讨论已暂停：不再自动轮转下一位发言，可随时恢复或结束。");
        st.room.updated_at = m.at.clone();
        st.msgs.push(m);
        save_room(&dir, st).map_err(crate::plain)?;
        Ok(room_view(st))
    }

    /// `ResumeRoom`: resumes a paused roundtable discussion from the next
    /// speaker in order (工单 #256).
    pub(crate) async fn resume_room(self: &Arc<Self>, id: &str) -> Result<Room> {
        let (epoch, sys_id, room, wakes, before) = {
            let mut b = self.book();
            let dir = b.dir.clone();
            let st = b.get(id)?;
            if st.room.shadow {
                return Err(read_only());
            }
            if st.room.run != RoomRun::ROOM_RUN_PAUSED {
                return Ok(room_view(st));
            }
            st.room.run = RoomRun::ROOM_RUN_RUNNING.into();
            let mut sys = system_line(st, "讨论已恢复，继续轮转发言。");
            st.msgs.push(sys.clone());
            let mut wakes = Vec::new();
            let r = &mut st.room;
            if r.mode == RoomMode::ROOM_MODE_ROUNDTABLE && r.round < r.max_rounds {
                // Find last non-system speaker and wake the next speaker in speaker_order.
                let (last_speaker, last_text) = st
                    .msgs
                    .iter()
                    .rev()
                    .find(|m| !m.system && !m.from.is_empty())
                    .map(|m| (m.from.clone(), m.text.clone()))
                    .unwrap_or_default();
                let next = if last_speaker.is_empty() || last_speaker == "owner" {
                    ordered_members(r).into_iter().next()
                } else {
                    next_in_turn(r, &last_speaker, &[])
                };
                if let Some(next) = next {
                    r.round += 1;
                    let speaker = member_of(r, &last_speaker).map(|m| m.name.clone()).unwrap_or_default();
                    wakes.push(Wake {
                        mem: next,
                        speaker,
                        text: cmp_or(&last_text, "请继续讨论"),
                        ..Default::default()
                    });
                }
            }
            let before = last_msgs(&visible_room_msgs(&st.msgs[..st.msgs.len() - 1]));
            let wakes = pending(&mut sys, wakes);
            let last = st.msgs.len() - 1;
            st.msgs[last] = sys.clone();
            let wakes = crate::roomwatch::admit(&mut b, id, &sys.message_id, wakes);
            let st = b.rooms.get_mut(id).unwrap();
            settle_run(st);
            st.room.updated_at = sys.at.clone();
            let room = clone_room(&st.room);
            save_room(&dir, st).map_err(crate::plain)?;
            (st.epoch, sys.message_id, room, wakes, before)
        };
        if !wakes.is_empty() {
            let got = self.wake_all(&room, &wakes, &before).await;
            let view = {
                let mut b = self.book();
                let dir = b.dir.clone();
                if let Some(st) = b.same(id, epoch) {
                    if let Some(m) = st.msgs.iter_mut().find(|m| m.message_id == sys_id) {
                        settle(m, &got);
                    }
                    settle_run(st);
                    let _ = save_room(&dir, st);
                }
                b.rooms.get(id).map(room_view)
            };
            crate::sessions::go(self.drain_rooms());
            return Ok(view.unwrap_or_default());
        }
        crate::sessions::go(self.drain_rooms());
        let b = self.book();
        Ok(b.rooms.get(id).map(room_view).unwrap_or_default())
    }

    /// `RevealIndependentRound`: forces reveal of the latest blind-review
    /// round (工单 #256).
    pub(crate) fn reveal_independent_round(&self, id: &str) -> Result<Room> {
        let mut b = self.book();
        let dir = b.dir.clone();
        let st = b.get(id)?;
        let target = st
            .msgs
            .iter()
            .rev()
            .find(|m| starts_turn(m) && !m.blind_round_id.is_empty())
            .map(|m| m.blind_round_id.clone());
        if let Some(target) = target {
            reveal_blind_round(st, &target, true);
            settle_run(st);
            save_room(&dir, st).map_err(crate::plain)?;
        }
        Ok(room_view(st))
    }
}
