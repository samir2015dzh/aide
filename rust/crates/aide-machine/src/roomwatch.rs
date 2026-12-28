//! `roomwatch.go`: what a room's host keeps an eye on (批 H).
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

use std::sync::Arc;
use std::time::SystemTime;

use aide_proto::aide::inbox::v1::Message;
use aide_proto::aide::machine::v1::{RoomDelivery, RoomDeliveryState as DS, RoomOutbox};
use buffa::MessageField;
use serde::{Deserialize, Serialize};

use crate::Machine;
use crate::checks::timestamp;
use crate::rooms::{Book, BoxFuture, RoomState, Wake, clone_room, last_msgs, member_of, save_room, settle, settle_run};
use crate::sessionmeta::GoTime;

/// `roomMaxBusy`.
pub(crate) const ROOM_MAX_BUSY: usize = 8;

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
