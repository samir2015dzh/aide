//! What a room's host keeps an eye on (批 H).
//!
//!   - 工单 #70: no more than ROOM_MAX_BUSY bots at work for the rooms here
//!     at once. A wake past that waits, its copy marked queued in the room,
//!     and goes as soon as one of those at work is done (answered, failed,
//!     the room stopped). And a member woken that shows no sign of life for
//!     ROOM_QUIET is told of to the owner, once.
//!   - 工单 #71: what the post office says of each copy that went there: the
//!     member took it ("taken", or further) — the copy is then taken, not
//!     just sent; the post office refused or let it expire — said so.
//!   - 工单 #160: a copy still not taken ROOM_UNTAKEN on is told of to the
//!     owner, once: it may not arrive (the post office keeps it for its
//!     retention, a month, before it expires); and one that expired is told
//!     of too, not only marked failed.
//!   - 工单 #74: what this machine's coding agents said for a room another
//!     machine hosts, while that host is away, waits at the post office: the
//!     status lists it (RoomOutbox) until the host takes it, so the owner's
//!     devices can show it waits.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use aide_proto::aide::inbox::v1::Message;
use aide_proto::aide::machine::v1::{
    Room, RoomDelivery, RoomDeliveryState as DS, RoomMember, RoomMessage, RoomMode, RoomOutbox, RoomRun,
};
use aide_proto::aide::relay::v1::MessageStatusRequest;
use aide_proto::aide::session::v1::Notice;
use buffa::{EnumValue, MessageField};
use connectrpc::ErrorCode;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use crate::audit::AuditRecord;
use crate::checks::timestamp;
use crate::rooms::{
    Book, BoxFuture, RoomState, Wake, clone_room, last_msgs, member_of, new_id, next_in_turn, pending, save_room,
    settle, settle_run, starts_turn, table_over, time_of, ts_now, wrap_not_sent, wrap_up,
};
use crate::sessionmeta::GoTime;
use crate::sessions::Principal;
use crate::{Machine, Result, plain};

/// `roomMaxBusy`.
pub(crate) const ROOM_MAX_BUSY: usize = 8;
/// `roomQuiet`.
pub(crate) const ROOM_QUIET: Duration = Duration::from_secs(120);
/// `roomWatchGap`.
const ROOM_WATCH_GAP: Duration = Duration::from_secs(5);
/// How often the post office is asked of letters that all wait longer than
/// ROOM_SKIP_AFTER (their agent is away: it says nothing by itself when it
/// takes one); a younger one is asked after at each look.
pub(crate) const ROOM_ASK_GAP: Duration = Duration::from_secs(60);
/// `roomUntaken`: sent and not taken for so long, a copy may not arrive
/// (工单 #160); what the owner is told says "a day".
pub(crate) const ROOM_UNTAKEN: Duration = Duration::from_secs(24 * 3600);
/// `roomSkipAfter`: a member woken at a round table and not answering for
/// so long is skipped, and the table goes on without it (工单 #159). Three
/// minutes: a minute after the owner is told it is quiet (ROOM_QUIET), so
/// the owner has that minute to step in.
pub(crate) const ROOM_SKIP_AFTER: Duration = Duration::from_secs(180);
/// `roomStaleWake`: a room's session here with no turn under way for so
/// long has none coming for the wake it is said to be at work on.
pub(crate) const ROOM_STALE_WAKE: Duration = Duration::from_secs(60);

/// `roomQueued`: a wake waiting for a free place (工单 #70), kept with its
/// room.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct RoomQueued {
    #[serde(default)]
    pub(crate) msg: String,
    #[serde(default)]
    pub(crate) copy: String,
    #[serde(default)]
    pub(crate) bot: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) speaker: String,
    #[serde(default)]
    pub(crate) text: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) light: bool,
    #[serde(default)]
    pub(crate) at: GoTime,
}

/// `roomOut`: a reply this machine sent a room's host (工单 #74).
#[derive(Clone, Debug)]
pub(crate) struct RoomOut {
    pub(crate) room: String,
    pub(crate) host: String,
    pub(crate) at: SystemTime,
    /// The reply, until the post office has it (工单 #239 R-04).
    pub(crate) msg: Option<Message>,
    /// It is being handed it.
    pub(crate) sending: bool,
}

impl Book {
    /// `busy`: how many wakes of the rooms here wait for their member.
    pub(crate) fn busy(&self) -> usize {
        let mut n = 0;
        for st in self.rooms.values() {
            for m in &st.msgs {
                for d in &m.deliveries {
                    // One at the post office a day and not taken (工单 #160) is
                    // no bot at work: it holds no place, or letters to agents
                    // that can't be reached would keep every room here waiting
                    // (工单 #168). Nor one taken a day ago and still not
                    // answered (工单 #239 R-01).
                    if (d.state == DS::ROOM_DELIVERY_STATE_SENT && !d.untaken)
                        || (d.state == DS::ROOM_DELIVERY_STATE_TAKEN && !self.overdue.contains(&d.copy_id))
                    {
                        n += 1;
                    }
                }
            }
        }
        n
    }
}

/// `admit`: lets go as many of the wakes of the message msg_id of room
/// room_id (pending marked them sent) as there is room for; the others wait
/// in the room's queue, their copies marked queued.
pub(crate) fn admit(b: &mut Book, room_id: &str, msg_id: &str, wakes: Vec<Wake>) -> Vec<Wake> {
    let free = ROOM_MAX_BUSY as i64 - (b.busy() as i64 - wakes.len() as i64);
    let now = SystemTime::now();
    if free >= wakes.len() as i64 {
        for w in &wakes {
            b.woken.insert(w.copy_id.clone(), now);
        }
        return wakes;
    }
    let free = free.max(0) as usize;
    for w in &wakes[..free] {
        b.woken.insert(w.copy_id.clone(), now);
    }
    if let Some(st) = b.rooms.get_mut(room_id) {
        for w in &wakes[free..] {
            if let Some(m) = st.msgs.iter_mut().find(|m| m.message_id == msg_id) {
                for d in &mut m.deliveries {
                    if d.copy_id == w.copy_id {
                        d.state = DS::ROOM_DELIVERY_STATE_QUEUED.into();
                    }
                }
            }
            st.queue.push(RoomQueued {
                msg: msg_id.into(),
                copy: w.copy_id.clone(),
                bot: w.mem.bot_key.clone(),
                speaker: w.speaker.clone(),
                text: w.text.clone(),
                light: w.light,
                at: GoTime(Some(now)),
            });
        }
    }
    let mut wakes = wakes;
    wakes.truncate(free);
    wakes
}

/// `dropQueued`: a stopped room wakes nobody more; its waiting wakes fail,
/// said so.
pub(crate) fn drop_queued(st: &mut RoomState) {
    for q in std::mem::take(&mut st.queue) {
        for m in &mut st.msgs {
            for d in &mut m.deliveries {
                if d.copy_id == q.copy && d.state == DS::ROOM_DELIVERY_STATE_QUEUED {
                    d.state = DS::ROOM_DELIVERY_STATE_FAILED.into();
                    d.reason = "房间停下了：没有再叫醒它".into();
                }
            }
        }
    }
}

impl Machine {
    /// `drainRooms`: wakes those waiting in the rooms' queues, oldest first,
    /// while there is room (工单 #70).
    pub(crate) fn drain_rooms(self: &Arc<Self>) -> BoxFuture<()> {
        let n = self.clone();
        Box::pin(async move {
            struct Next {
                epoch: u64,
                msg: String,
                room: aide_proto::aide::machine::v1::Room,
                w: Wake,
                before: Vec<aide_proto::aide::machine::v1::RoomMessage>,
            }
            let mut go = Vec::new();
            {
                let mut b = n.book();
                let dir = b.dir.clone();
                let mut free = ROOM_MAX_BUSY as i64 - b.busy() as i64;
                while free > 0 {
                    // Of the same instant (Windows' clock is coarse), by the
                    // copies' ids, which only grow.
                    let pick = b
                        .rooms
                        .iter()
                        .filter(|(_, x)| !x.queue.is_empty())
                        .min_by(|(_, x), (_, y)| {
                            let (qx, qy) = (&x.queue[0], &y.queue[0]);
                            qx.at.0.cmp(&qy.at.0).then_with(|| qx.copy.cmp(&qy.copy))
                        })
                        .map(|(id, _)| id.clone());
                    let Some(id) = pick else { break };
                    let now = SystemTime::now();
                    let st = b.rooms.get_mut(&id).unwrap();
                    let q = st.queue.remove(0);
                    let i = st.msgs.iter().position(|m| m.message_id == q.msg);
                    let mem = member_of(&st.room, &q.bot).cloned();
                    let (Some(i), Some(mem)) = (i, mem) else { continue };
                    for d in &mut st.msgs[i].deliveries {
                        if d.copy_id == q.copy {
                            d.state = DS::ROOM_DELIVERY_STATE_SENT.into();
                        }
                    }
                    let w = Wake {
                        mem,
                        speaker: q.speaker.clone(),
                        text: q.text.clone(),
                        copy_id: q.copy.clone(),
                        light: q.light,
                        wrap_up: st.msgs[i].system,
                        ..Default::default()
                    };
                    let x = Next {
                        epoch: st.epoch,
                        msg: q.msg.clone(),
                        room: clone_room(&st.room),
                        w,
                        before: last_msgs(&st.msgs[..i]),
                    };
                    settle_run(st);
                    let _ = save_room(&dir, st);
                    b.woken.insert(q.copy, now);
                    go.push(x);
                    free -= 1;
                }
            }
            for x in go {
                let d: RoomDelivery = n.wake_member(x.room.clone(), x.w, x.before).await;
                let mut b = n.book();
                let dir = b.dir.clone();
                let Some(st) = b.same(&x.room.room_id, x.epoch) else { continue };
                if let Some(m) = st.msgs.iter_mut().find(|m| m.message_id == x.msg) {
                    settle(m, &[d]);
                }
                settle_run(st);
                let _ = save_room(&dir, st);
            }
        })
    }

    /// `roomOutboxInStatus`: what waits at the post office for rooms'
    /// hosts, by room (工单 #74).
    pub(crate) fn room_outbox_in_status(&self) -> Vec<RoomOutbox> {
        let b = self.book();
        let mut by: std::collections::HashMap<String, (RoomOutbox, SystemTime)> = std::collections::HashMap::new();
        for o in b.outbox.values() {
            let x = by.entry(o.room.clone()).or_insert_with(|| {
                (RoomOutbox { room_id: o.room.clone(), host_machine_id: o.host.clone(), ..Default::default() }, o.at)
            });
            x.0.replies += 1;
            if o.at < x.1 {
                x.1 = o.at;
            }
        }
        let mut out: Vec<(RoomOutbox, SystemTime)> = by.into_values().collect();
        out.sort_by_key(|(_, at)| *at);
        out.into_iter()
            .map(|(mut x, at)| {
                x.since = MessageField::some(timestamp(at));
                x
            })
            .collect()
    }
}

/// How long from a to b (zero when b is earlier).
fn since(a: SystemTime, b: SystemTime) -> Duration {
    b.duration_since(a).unwrap_or_default()
}

fn at_work_state(s: &EnumValue<DS>) -> bool {
    *s == DS::ROOM_DELIVERY_STATE_SENT || *s == DS::ROOM_DELIVERY_STATE_TAKEN
}

/// `chain`: the index of the room's first message since the owner last
/// spoke, the owner's word first.
pub(crate) fn chain_start(st: &RoomState) -> usize {
    st.msgs.iter().rposition(starts_turn).unwrap_or(0)
}

/// `chain`: the room's messages since the owner last spoke.
pub(crate) fn chain(st: &RoomState) -> &[RoomMessage] {
    &st.msgs[chain_start(st)..]
}

/// `waitingCopy`: the index of the message since the owner last spoke
/// whose copy id still waits for its member.
pub(crate) fn waiting_copy(st: &RoomState, id: &str) -> Option<usize> {
    let start = chain_start(st);
    st.msgs[start..]
        .iter()
        .position(|m| m.deliveries.iter().any(|d| d.copy_id == id && at_work_state(&d.state)))
        .map(|i| start + i)
}

/// `waitWords`: how long, in the room's words.
pub(crate) fn wait_words(d: Duration) -> String {
    let secs = (d.as_millis() + 500) / 1000;
    let (m, s) = (secs / 60, secs % 60);
    match (m, s) {
        (0, s) => format!("{s} 秒"),
        (m, 0) => format!("{m} 分钟"),
        (m, s) => format!("{m} 分 {s} 秒"),
    }
}

/// What the owner is told of a room (工单 #160).
struct Told {
    room: String,
    name: String,
    line: String,
}

impl Machine {
    /// `roomWatch`: the rooms' look, every ROOM_WATCH_GAP while the machine
    /// runs.
    pub(crate) async fn room_watch(self: Arc<Self>, ctx: CancellationToken) {
        loop {
            tokio::select! {
                _ = ctx.cancelled() => return,
                _ = tokio::time::sleep(ROOM_WATCH_GAP) => self.room_tick(SystemTime::now()).await,
            }
        }
    }

    /// The rooms' states: message_states, or the tests' stand-in.
    async fn room_states(&self, ids: Vec<String>) -> Result<HashMap<String, String>> {
        let hook = self.m3_2.states.lock().unwrap().clone();
        match hook {
            Some(f) => f(ids).await,
            None => self.message_states(&ids).await,
        }
    }

    /// `messageStates`: what the post office says of messages (by id):
    /// "waiting", "taken", "handed", …
    pub(crate) async fn message_states(&self, ids: &[String]) -> Result<HashMap<String, String>> {
        let Some(conn) = self.relay_conn() else { return Err(plain("not connected")) };
        let ms = Self::message_service(&conn).await.map_err(plain)?;
        let req = MessageStatusRequest { message_ids: ids.to_vec(), ..Default::default() };
        let res = match tokio::time::timeout(Duration::from_secs(10), ms.status(req)).await {
            Ok(r) => r?.into_owned(),
            Err(_) => return Err(crate::cerr(ErrorCode::DeadlineExceeded, "context deadline exceeded")),
        };
        Ok(res.states.into_iter().map(|s| (s.message_id, s.state)).collect())
    }

    /// `roomTick`: what the post office says of the copies and replies that
    /// went there; members woken and quiet; then those waiting, woken while
    /// there is room.
    pub(crate) async fn room_tick(self: &Arc<Self>, now: SystemTime) {
        let (mut ids, unsent) = {
            let b = self.book();
            let mut ids = Vec::new();
            // (Asked in a time to come: the clock was set back.)
            let mut ask = b.asked.is_none_or(|t| now.duration_since(t).unwrap_or(ROOM_ASK_GAP) >= ROOM_ASK_GAP);
            for st in b.rooms.values() {
                for m in &st.msgs {
                    for d in &m.deliveries {
                        if d.state != DS::ROOM_DELIVERY_STATE_SENT {
                            continue;
                        }
                        if member_of(&st.room, &d.bot_key)
                            .is_some_and(|mem| !mem.address.is_empty() || mem.machine_id != self.machine_id)
                        {
                            ids.push(d.copy_id.clone());
                            // Young, or about to be told of as not taken.
                            let waits = since(b.woken.get(&d.copy_id).copied().unwrap_or_else(|| time_of(&m.at)), now);
                            ask |= waits < ROOM_SKIP_AFTER || waits >= ROOM_UNTAKEN && !d.untaken;
                        }
                    }
                }
            }
            // Replies not handed to the post office yet are tried again, not
            // asked after (工单 #239 R-04).
            let mut unsent = Vec::new();
            for (id, o) in &b.outbox {
                if o.msg.is_some() {
                    unsent.push(id.clone());
                } else {
                    ids.push(id.clone());
                    ask |= since(o.at, now) < ROOM_SKIP_AFTER;
                }
            }
            if !ask {
                ids.clear();
            }
            (ids, unsent)
        };
        for id in unsent {
            self.send_room_out(&id).await;
        }

        let mut states = HashMap::new();
        while !ids.is_empty() {
            let rest = ids.split_off(ids.len().min(100));
            let batch = std::mem::replace(&mut ids, rest);
            match self.room_states(batch).await {
                Ok(got) => {
                    states.extend(got);
                    self.book().asked = Some(now);
                }
                Err(_) => break, // not connected now: next time
            }
        }

        struct Cand {
            room: String,
            copy: String,
            mem: RoomMember,
            state: EnumValue<DS>,
            woke: SystemTime,
        }
        let mut cands = Vec::new();
        let mut tell = Vec::new();
        {
            let mut guard = self.book();
            let b: &mut Book = &mut guard;
            let mut live = HashSet::new();
            let mut overdue = HashSet::new();
            let before = b.outbox.len();
            b.outbox.retain(|id, o| {
                let gone = states.get(id).is_some_and(|s| s != "waiting") || since(o.at, now) > 7 * ROOM_UNTAKEN;
                !gone
            });
            if b.outbox.len() != before {
                self.save_outbox(b);
            }
            let dir = b.dir.clone();
            for st in b.rooms.values_mut() {
                let mut changed = false;
                // The owner is told, in the room and on their devices (工单 #160).
                let mut notices = Vec::new();
                for m in st.msgs.iter_mut() {
                    let at = time_of(&m.at);
                    for d in m.deliveries.iter_mut() {
                        let mem = member_of(&st.room, &d.bot_key);
                        if d.state == DS::ROOM_DELIVERY_STATE_SENT {
                            match states.get(&d.copy_id).map(String::as_str) {
                                Some("taken" | "handed" | "handled" | "held") => {
                                    d.state = DS::ROOM_DELIVERY_STATE_TAKEN.into();
                                    changed = true;
                                }
                                Some("refused") => {
                                    d.state = DS::ROOM_DELIVERY_STATE_REFUSED.into();
                                    d.reason = "对方没有收下这条".into();
                                    changed = true;
                                }
                                Some("expired") => {
                                    d.state = DS::ROOM_DELIVERY_STATE_FAILED.into();
                                    d.reason = "在邮局放太久过期了，对方一直没来取".into();
                                    changed = true;
                                    if let Some(mem) = mem {
                                        notices
                                            .push(format!("{} 一直没来取信：消息在邮局放到过期，没有送到", mem.name));
                                    }
                                }
                                _ => {}
                            }
                        }
                        if at_work_state(&d.state) {
                            live.insert(d.copy_id.clone());
                        }
                        if !live.contains(&d.copy_id) {
                            continue;
                        }
                        let woke = b.woken.get(&d.copy_id).copied().unwrap_or(at);
                        // At the post office a day and not taken: it may not
                        // arrive. Said instead of quiet, were that not said yet.
                        if d.state == DS::ROOM_DELIVERY_STATE_SENT
                            && !d.untaken
                            && since(woke, now) >= ROOM_UNTAKEN
                            && let Some(mem) = mem
                        {
                            (d.untaken, d.reminded, changed) = (true, true, true);
                            notices.push(format!("{} 已一天没来取信，这条消息可能送不到", mem.name));
                        }
                        // Taken a day ago and not answered (an answer that didn't
                        // say which it answers, a turn cut short): it holds a
                        // place no more (工单 #239 R-01).
                        if d.state == DS::ROOM_DELIVERY_STATE_TAKEN && since(woke, now) >= ROOM_UNTAKEN {
                            overdue.insert(d.copy_id.clone());
                        }
                        if d.reminded {
                            continue;
                        }
                        if let Some(mem) = mem
                            && since(woke, now) >= ROOM_QUIET
                        {
                            cands.push(Cand {
                                room: st.room.room_id.clone(),
                                copy: d.copy_id.clone(),
                                mem: mem.clone(),
                                state: d.state,
                                woke,
                            });
                        }
                    }
                }
                for line in notices {
                    st.room.notice = line.clone();
                    st.room.notice_at = MessageField::some(timestamp(now));
                    tell.push(Told { room: st.room.room_id.clone(), name: st.room.name.clone(), line });
                }
                if changed {
                    settle_run(st);
                    let _ = save_room(&dir, st);
                }
            }
            b.woken.retain(|id, _| live.contains(id));
            b.overdue = overdue;
        }

        // Sessions are read without the rooms' lock (a session's turn ending
        // takes it).
        let quiet: HashSet<String> =
            cands.iter().filter(|c| !self.stirring(&c.mem, c.state, c.woke)).map(|c| c.copy.clone()).collect();
        {
            let mut guard = self.book();
            let b: &mut Book = &mut guard;
            let dir = b.dir.clone();
            for c in &cands {
                if !quiet.contains(&c.copy) {
                    continue;
                }
                let Some(st) = b.rooms.get_mut(&c.room) else { continue };
                let mut told = false;
                for m in st.msgs.iter_mut() {
                    for d in m.deliveries.iter_mut() {
                        if d.copy_id != c.copy || d.reminded || !at_work_state(&d.state) {
                            continue;
                        }
                        d.reminded = true;
                        told = true;
                    }
                }
                if told {
                    let line = format!("{} 被叫醒两分钟了，还没动静", c.mem.name);
                    st.room.notice = line.clone();
                    st.room.notice_at = MessageField::some(timestamp(now));
                    tell.push(Told { room: st.room.room_id.clone(), name: st.room.name.clone(), line });
                    let _ = save_room(&dir, st);
                }
            }
        }
        for x in tell {
            let nt = Notice {
                kind: "room".into(),
                at: MessageField::some(timestamp(now)),
                title: x.name,
                room_id: x.room.clone(),
                room_line: x.line,
                ..Default::default()
            };
            self.notify(nt, &format!("room:{}", x.room), "");
        }
        self.room_stale_wakes(now).await;
        self.skip_quiet(now).await;
        self.drain_rooms().await;
    }

    /// `roomStaleWakes`: a session here said to be at work on a room's
    /// wake, or holding wakes, though it has had no turn under way for
    /// ROOM_STALE_WAKE, or is gone (the turn's end lost to a restart, a wake
    /// left over from before 工单 #239 R-02, the owner's turn it waited for
    /// ending as it was held), lets that wake go, and a wake held behind it
    /// goes: none waits for good.
    pub(crate) async fn room_stale_wakes(self: &Arc<Self>, now: SystemTime) {
        let sids: Vec<(String, bool)> = {
            let b = self.book();
            b.links
                .iter()
                .filter(|(_, l)| !l.wake.is_empty() || !l.held.is_empty())
                .map(|(id, l)| (id.clone(), !l.wake.is_empty()))
                .collect()
        };
        // Sessions are read without the rooms' lock (a session's turn ending
        // takes it).
        for (id, in_flight) in sids {
            match self.sessions.get(&Principal::owner(), &id) {
                Err(e) if e.code != ErrorCode::NotFound => continue,
                // Held only, for a turn that was under way as it came (the
                // owner's own, or one ending as it was held): it goes once
                // there is none, its end long told.
                Ok(s)
                    if crate::sessions::turn_busy(s.status)
                        || in_flight
                            && since(
                                s.progress.as_option().map_or(SystemTime::UNIX_EPOCH, |p| time_of(&p.last_event_at)),
                                now,
                            ) < ROOM_STALE_WAKE =>
                {
                    continue;
                }
                _ => {}
            }
            {
                let mut b = self.book();
                if let Some(l) = b.links.get_mut(&id)
                    && !l.wake.is_empty()
                {
                    l.wake.clear();
                    l.wakes.clear();
                    self.save_room_links(&b);
                }
            }
            self.room_wake_next(id).await;
        }
    }

    /// `skipQuiet`: at a round table under way, a member woken and silent
    /// for ROOM_SKIP_AFTER is skipped and the table goes on (工单 #159,
    /// skip). A coding agent here whose session is still at work is not
    /// silent: it counts from its session's last event.
    pub(crate) async fn skip_quiet(self: &Arc<Self>, now: SystemTime) {
        struct Cand {
            room: String,
            copy: String,
            mem: RoomMember,
            woke: SystemTime,
        }
        let cands: Vec<Cand> = {
            let b = self.book();
            let mut out = Vec::new();
            for st in b.rooms.values() {
                if st.room.mode != RoomMode::ROOM_MODE_ROUNDTABLE
                    || st.room.direct
                    || st.room.run != RoomRun::ROOM_RUN_RUNNING
                {
                    continue;
                }
                for m in chain(st) {
                    for d in &m.deliveries {
                        if !at_work_state(&d.state) {
                            continue;
                        }
                        let woke = b.woken.get(&d.copy_id).copied().unwrap_or_else(|| time_of(&m.at));
                        if let Some(mem) = member_of(&st.room, &d.bot_key)
                            && since(woke, now) >= ROOM_SKIP_AFTER
                        {
                            out.push(Cand {
                                room: st.room.room_id.clone(),
                                copy: d.copy_id.clone(),
                                mem: mem.clone(),
                                woke,
                            });
                        }
                    }
                }
            }
            out
        };
        // Sessions are read without the rooms' lock (a session's turn ending
        // takes it).
        let from: HashMap<String, SystemTime> = cands
            .iter()
            .map(|c| (c.copy.clone(), self.at_work(&c.mem).filter(|t| *t > c.woke).unwrap_or(c.woke)))
            .collect();
        struct Next {
            epoch: u64,
            carrier: Option<String>,
            room: Room,
            wakes: Vec<Wake>,
            before: Vec<RoomMessage>,
            notice: String,
        }
        let mut todo = Vec::new();
        {
            let mut guard = self.book();
            let b: &mut Book = &mut guard;
            let dir = b.dir.clone();
            for c in &cands {
                let Some(st) = b.rooms.get_mut(&c.room) else { continue };
                if st.room.run != RoomRun::ROOM_RUN_RUNNING || since(from[&c.copy], now) < ROOM_SKIP_AFTER {
                    continue;
                }
                let Some(mi) = waiting_copy(st, &c.copy) else { continue }; // answered meanwhile
                let (carrier, wakes, notice) = self.skip(st, mi, &c.copy, since(c.woke, now));
                let epoch = st.epoch;
                let mut x = Next { epoch, carrier, room: Room::default(), wakes, before: Vec::new(), notice };
                if let Some(cid) = &x.carrier {
                    let ci = st.msgs.iter().position(|m| &m.message_id == cid).unwrap();
                    x.wakes = pending(&mut st.msgs[ci], std::mem::take(&mut x.wakes));
                    x.before = last_msgs(&st.msgs[..ci]);
                }
                if let Some(cid) = x.carrier.clone() {
                    x.wakes = crate::roomwatch::admit(b, &c.room, &cid, std::mem::take(&mut x.wakes));
                }
                let st = b.rooms.get_mut(&c.room).unwrap();
                settle_run(st);
                st.room.updated_at = ts_now();
                if !x.notice.is_empty() {
                    st.room.notice = x.notice.clone();
                    st.room.notice_at = ts_now();
                }
                let _ = save_room(&dir, st);
                x.room = clone_room(&st.room);
                todo.push(x);
            }
        }
        for x in todo {
            let got = self.wake_all(&x.room, &x.wakes, &x.before).await;
            {
                let mut b = self.book();
                let dir = b.dir.clone();
                let Some(st) = b.same(&x.room.room_id, x.epoch) else { continue };
                if let Some(cid) = &x.carrier
                    && let Some(ci) = st.msgs.iter().position(|m| &m.message_id == cid)
                {
                    settle(&mut st.msgs[ci], &got);
                    if st.msgs[ci].system {
                        wrap_not_sent(st, cid);
                    }
                }
                settle_run(st);
                let _ = save_room(&dir, st);
            }
            if !x.notice.is_empty() {
                let nt = Notice {
                    kind: "room".into(),
                    at: ts_now(),
                    title: x.room.name.clone(),
                    room_id: x.room.room_id.clone(),
                    room_line: x.notice,
                    ..Default::default()
                };
                self.notify(nt, &format!("room:{}", x.room.room_id), "");
            }
        }
    }

    /// `skip`: marks a member's wake skipped, the room saying who and how
    /// long it was waited for (工单 #159). When the table waits on nobody
    /// else, the same word goes to the next in the room's order it has not
    /// reached yet (nor the one who said it); with nobody left, the last bot
    /// to speak wraps the table up, or, before any did, it stops. What to
    /// wake, on which message (its id), and what the owner is told.
    fn skip(&self, st: &mut RoomState, mi: usize, copy: &str, waited: Duration) -> (Option<String>, Vec<Wake>, String) {
        let room_id = st.room.room_id.clone();
        let bot =
            st.msgs[mi].deliveries.iter().find(|d| d.copy_id == copy).map(|d| d.bot_key.clone()).unwrap_or_default();
        let name = member_of(&st.room, &bot).map_or_else(|| bot.clone(), |m| m.name.clone());
        let reason = format!("{name} 超时未回复（等了 {}），已跳过", wait_words(waited));
        for d in st.msgs[mi].deliveries.iter_mut().filter(|d| d.copy_id == copy) {
            d.state = DS::ROOM_DELIVERY_STATE_SKIPPED.into();
            d.reason = reason.clone();
        }
        self.audit_log(AuditRecord {
            kind: "room.skip".into(),
            subject: "owner".into(),
            session: room_id.clone(),
            decision: "allow".into(),
            detail: format!("to={bot}"),
            ..Default::default()
        });
        let say = |st: &mut RoomState, text: String| {
            let round = st.room.round;
            st.msgs.push(RoomMessage {
                message_id: new_id("msg_"),
                room_id: room_id.clone(),
                from: "system".into(),
                system: true,
                round,
                at: ts_now(),
                text,
                ..Default::default()
            });
        };
        let others = chain(st)
            .iter()
            .any(|m| m.deliveries.iter().any(|x| at_work_state(&x.state) || x.state == DS::ROOM_DELIVERY_STATE_QUEUED));
        if others {
            say(st, format!("{reason}；圆桌在等别的成员。"));
            return (None, Vec::new(), String::new());
        }
        let msg = st.msgs[mi].clone();
        let mut not = vec![msg.from.clone()];
        not.extend(msg.deliveries.iter().map(|x| x.bot_key.clone()));
        let speaker = member_of(&st.room, &msg.from).cloned();
        if let Some(to) = next_in_turn(&st.room, &bot, &not) {
            let mut w = Wake { mem: to.clone(), text: msg.text.clone(), ..Default::default() };
            if msg.system {
                // a call to wrap up
                (w.wrap_up, w.text) = (true, format!("原本请来收口的 {name} 超时未回复"));
                say(st, format!("{reason}；改请 {} 汇总共识收口。", to.name));
                return (Some(msg.message_id), vec![w], String::new());
            }
            if let Some(s) = &speaker {
                w.speaker = s.name.clone();
            }
            say(st, format!("{reason}；圆桌继续，交给 {} 接力。", to.name));
            return (Some(msg.message_id), vec![w], String::new());
        }
        let Some(speaker) = speaker else {
            // Nobody answered the owner, or nobody is left to wrap up.
            say(st, format!("{reason}；没有别的成员接得上，圆桌停下了。你说一句，就从头开始。"));
            if msg.system {
                table_over(&mut st.room);
            }
            return (None, Vec::new(), "圆桌停下了：没有成员接得上".into());
        };
        let (call, w) = wrap_up(&st.room, speaker, "没有别的成员能接力了", &format!("{reason}；没有别的成员能接力，"));
        let id = call.message_id.clone();
        st.msgs.push(call);
        (Some(id), vec![w], String::new())
    }

    /// `atWork`: when a coding agent here last showed its session at work;
    /// None for any other member. Called without the book's lock.
    pub(crate) fn at_work(&self, mem: &RoomMember) -> Option<SystemTime> {
        if mem.machine_id != self.machine_id || mem.session_id.is_empty() {
            return None;
        }
        let s = self.sessions.get(&Principal::owner(), &mem.session_id).ok()?;
        let p = s.progress.as_option()?;
        p.last_event_at.as_option().map(crate::feed::as_time)
    }

    /// `stirring`: whether a member woken at woke shows a sign of life (工单
    /// #70): one elsewhere has taken its copy from the post office; one here
    /// has had its session at work since. Called without the book's lock.
    pub(crate) fn stirring(&self, mem: &RoomMember, state: EnumValue<DS>, woke: SystemTime) -> bool {
        if state != DS::ROOM_DELIVERY_STATE_TAKEN {
            return false;
        }
        if mem.machine_id != self.machine_id || mem.session_id.is_empty() {
            return true;
        }
        self.at_work(mem).is_some_and(|t| t > woke)
    }
}
