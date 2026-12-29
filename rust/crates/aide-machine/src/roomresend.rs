//! `roomresend.go`: the owner's message that did not reach someone (工单
//! #233): sent again in its place, to each member as it is now, or, when it
//! reached nobody, taken back. Before, 重发 posted a copy at the end and
//! left the failed one where it was, failed for good, with nothing more to
//! do with it.

use std::sync::Arc;

use aide_proto::aide::machine::v1::{PostRoomMessageRequest, RoomDeliveryState as DS, RoomMessage, RoomRun};
use aide_proto::aide::session::v1::{Failure, FailureKind as FK};
use connectrpc::ErrorCode;

use crate::audit::AuditRecord;
use crate::news::SendError;
use crate::rooms::{
    RoomState, Wake, clone_room, delivery_failure, last_msgs, member_of, new_id, pending, read_only, save_room, settle,
    settle_run, ts_now,
};
use crate::sessions::reason;
use crate::{Machine, Result};

fn no_message(room: &str, id: &str) -> crate::Error {
    reason(ErrorCode::NotFound, "room_message_not_found", format!("no message {id} in room {room}"), &[])
}

impl Machine {
    /// `resendRoomMessage`: sends the owner's message again in its place:
    /// the members whose copies failed are woken again, each looked up as it
    /// is now, the failure goes from the message and it moves to the end of
    /// the room with this time. A copy delivered, answered or refused stays
    /// as it was.
    pub(crate) async fn resend_room_message(self: &Arc<Self>, req: PostRoomMessageRequest) -> Result<RoomMessage> {
        let (epoch, mid, room, wakes, before) = {
            let mut b = self.book();
            let st = b.get(&req.room_id)?;
            if st.room.shadow {
                return Err(read_only());
            }
            let Some(i) = st.msgs.iter().position(|m| m.message_id == req.resend_of) else {
                return Err(no_message(&req.room_id, &req.resend_of));
            };
            // The same tap twice (a retry of a request whose answer was
            // lost): sent once. Namespaced under "resend:" so reusing the
            // original post key still resends.
            let resend_key =
                if req.idempotency_key.is_empty() { String::new() } else { format!("resend:{}", req.idempotency_key) };
            if !resend_key.is_empty() && st.keys.get(&resend_key) == Some(&st.msgs[i].message_id) {
                return Ok(st.msgs[i].clone());
            }
            let msg = &st.msgs[i];
            if msg.from != "owner" || msg.system || msg.r#final {
                return Err(reason(
                    ErrorCode::FailedPrecondition,
                    "room_message_not_owners",
                    "only the owner's own message can be sent again",
                    &[],
                ));
            }
            let mut wakes = Vec::new();
            let mut kept = Vec::new();
            for d in &msg.deliveries {
                match member_of(&st.room, &d.bot_key) {
                    Some(mem) if d.state == DS::ROOM_DELIVERY_STATE_FAILED => wakes.push(Wake {
                        mem: mem.clone(),
                        text: msg.text.clone(),
                        light: msg.light_chat,
                        ..Default::default()
                    }),
                    _ => kept.push(d.clone()),
                }
            }
            if wakes.is_empty() {
                return Err(reason(
                    ErrorCode::FailedPrecondition,
                    "room_nothing_to_resend",
                    "nobody this message failed to reach is in the room",
                    &[],
                ));
            }
            let mut msg = st.msgs.remove(i);
            let reached_none = kept.is_empty();
            msg.deliveries = kept;
            let before = if reached_none {
                // Reached nobody yet: the owner's word again, at the end, now
                // (its answer comes after what was said since).
                msg.at = ts_now();
                let r = &mut st.room;
                r.round = 0;
                r.trace_id = new_id("tr_");
                r.run = RoomRun::ROOM_RUN_UNSPECIFIED.into();
                r.archived = false;
                r.seen_message_id = msg.message_id.clone();
                r.updated_at = msg.at.clone();
                let before = last_msgs(&st.msgs);
                st.msgs.push(msg);
                before
            } else {
                // Partially delivered already: keep chronology and active
                // roundtable state.
                st.room.archived = false;
                st.room.updated_at = ts_now();
                let before = last_msgs(&st.msgs[..i]);
                st.msgs.insert(i, msg);
                before
            };
            let mid = req.resend_of.clone();
            if let Some(m) = st.msgs.iter_mut().find(|m| m.message_id == mid) {
                wakes = pending(m, wakes);
            }
            let wakes = crate::roomwatch::admit(&mut b, &req.room_id, &mid, wakes);
            let st = b.rooms.get_mut(&req.room_id).unwrap();
            if !resend_key.is_empty() {
                st.keys.insert(resend_key, mid.clone());
            }
            settle_run(st);
            (st.epoch, mid, clone_room(&st.room), wakes, before)
        };
        self.audit_log(AuditRecord {
            kind: "room.resend".into(),
            subject: "owner".into(),
            session: room.room_id.clone(),
            decision: "allow".into(),
            detail: format!("message={mid}"),
            ..Default::default()
        });
        let got = self.wake_all(&room, &wakes, &before).await;
        let mut b = self.book();
        let dir = b.dir.clone();
        let Some(st) = b.same(&room.room_id, epoch) else {
            return Err(crate::rooms::no_room(&room.room_id));
        };
        let Some(i) = st.msgs.iter().position(|m| m.message_id == mid) else {
            return Err(no_message(&room.room_id, &mid));
        };
        settle(&mut st.msgs[i], &got);
        settle_run(st);
        let out = st.msgs.iter().find(|m| m.message_id == mid).cloned().unwrap_or_default();
        save_room(&dir, st).map_err(crate::plain)?;
        Ok(out)
    }

    /// `DeleteRoomMessage`: takes back the owner's message that reached
    /// nobody: no member has it, so it goes from the room as if never said.
    /// One that reached someone stays (what they were told is part of the
    /// room).
    pub(crate) fn delete_room_message(&self, room_id: &str, message_id: &str) -> Result<()> {
        let mut b = self.book();
        let dir = b.dir.clone();
        let st = b.get(room_id)?;
        if st.room.shadow {
            return Err(read_only());
        }
        let Some(i) = st.msgs.iter().position(|m| m.message_id == message_id) else {
            return Err(no_message(room_id, message_id));
        };
        if !reached_nobody(&st.msgs[i]) {
            return Err(reason(
                ErrorCode::FailedPrecondition,
                "room_message_delivered",
                "only a message that reached nobody can be deleted",
                &[],
            ));
        }
        // Read up to it: read up to the one before it, so what came after and
        // was not read stays unread (工单 #236).
        if st.room.seen_message_id == message_id {
            st.room.seen_message_id = if i > 0 { st.msgs[i - 1].message_id.clone() } else { String::new() };
        }
        st.msgs.remove(i);
        st.keys.retain(|_, id| id != message_id);
        settle_run(st);
        self.audit_log(AuditRecord {
            kind: "room.message.delete".into(),
            subject: "owner".into(),
            session: room_id.into(),
            decision: "allow".into(),
            detail: format!("message={message_id}"),
            ..Default::default()
        });
        save_room(&dir, st).map_err(crate::plain)
    }
}

/// `reachedNobody`: the owner's message every copy of which failed or was
/// refused, so no member has it.
pub(crate) fn reached_nobody(m: &RoomMessage) -> bool {
    if m.from != "owner" || m.system || m.deliveries.is_empty() {
        return false;
    }
    m.deliveries.iter().all(|d| d.state == DS::ROOM_DELIVERY_STATE_FAILED || d.state == DS::ROOM_DELIVERY_STATE_REFUSED)
}

/// `plainFailures`: puts a failure kept from before 工单 #139 into words
/// (工单 #233): such a room still showed the error's own text, "c_… has no
/// inbox yet", under the message. The words are delivery_failure's for the
/// error the text names.
pub(crate) fn plain_failures(st: &mut RoomState) -> bool {
    let mut changed = false;
    let room = st.room.clone();
    for m in &mut st.msgs {
        // A member's turn that did not finish, kept with the agent's own text
        // (工单 #235).
        if let Some(rest) = m.text.strip_prefix("这一轮没完成：")
            && m.from != "owner"
            && plain_turn_failure(rest) != rest
        {
            m.text = format!("这一轮没完成：{}", plain_turn_failure(rest));
            changed = true;
        }
        for d in &mut m.deliveries {
            if d.state == DS::ROOM_DELIVERY_STATE_FAILED
                && let Some((head, rest)) = d.reason.split_once(" 这一轮没完成：")
                && plain_turn_failure(rest) != rest
            {
                d.reason = format!("{head} 这一轮没完成：{}", plain_turn_failure(rest));
                changed = true;
                continue;
            }
            if d.state != DS::ROOM_DELIVERY_STATE_FAILED || d.reason.is_empty() || in_words(&d.reason) {
                continue;
            }
            let name =
                member_of(&room, &d.bot_key).filter(|m| !m.name.is_empty()).map_or("对方", |m| m.name.as_str());
            d.reason = delivery_failure(name, &legacy_failure(&d.reason));
            changed = true;
        }
    }
    changed
}

/// `inWords`: a failure the machine already says in words.
pub(crate) fn in_words(s: &str) -> bool {
    s.starts_with("没送到 ")
        || s.starts_with("房间停下了")
        || s.starts_with("在邮局放太久过期了")
        || s.contains(" 这一轮没完成：")
}

/// `legacyFailure`: the error an old failure's text stood for.
pub(crate) fn legacy_failure(s: &str) -> SendError {
    let l = s.to_lowercase();
    if l.contains("no inbox") {
        SendError::NoInbox(s.into())
    } else if l.contains("not among the owner's contacts") {
        SendError::NotContact(s.into())
    } else if l.contains("not connected") || l.contains("unavailable") || l.contains("deadline exceeded") {
        SendError::NotConnected
    } else {
        SendError::Other(s.into())
    }
}

/// `turnFailureWords`: how a member's turn that did not finish is said to
/// the owner in a room (工单 #235): what kind of failure, in words, where
/// to read the rest; never the agent's or the provider's own text.
pub(crate) fn turn_failure_words(f: Option<&Failure>) -> String {
    let w = match f.and_then(|f| f.kind.as_known()) {
        Some(FK::FAILURE_KIND_AUTH) => "它在那台机器上没登录",
        Some(FK::FAILURE_KIND_MISSING_CREDENTIALS) => "它在那台机器上没配置密钥",
        Some(FK::FAILURE_KIND_QUOTA) => "额度已用完",
        Some(FK::FAILURE_KIND_RATE_LIMIT) => "模型服务限流",
        Some(FK::FAILURE_KIND_PROVIDER_ERROR) => "模型服务出错",
        Some(FK::FAILURE_KIND_NETWORK) => "网络出错",
        Some(FK::FAILURE_KIND_CONTEXT_OVERFLOW) => "上下文已满",
        Some(FK::FAILURE_KIND_MODEL_UNAVAILABLE) => "模型不可用",
        Some(FK::FAILURE_KIND_INVALID_REQUEST) => "请求被模型服务拒绝",
        Some(FK::FAILURE_KIND_REFUSED) => "模型拒绝执行",
        Some(FK::FAILURE_KIND_LIMIT_REACHED) => "达到步数上限",
        Some(FK::FAILURE_KIND_RESUME_REJECTED) => "没能接着原来的对话",
        Some(FK::FAILURE_KIND_AGENT_CRASHED) => "Agent 进程意外退出",
        Some(FK::FAILURE_KIND_STALLED) => "长时间没有进展",
        Some(FK::FAILURE_KIND_TIMEOUT) => "超过时长上限",
        Some(FK::FAILURE_KIND_START_FAILED) => "Agent 没能启动",
        Some(FK::FAILURE_KIND_BASE_REF_UNAVAILABLE) => "找不到要基于的代码版本",
        Some(FK::FAILURE_KIND_INTERRUPTED) => "被打断了，没有回答",
        Some(FK::FAILURE_KIND_MEMORY_LIMIT) => "内存超过上限，被内存护栏停下了",
        _ => "出错了",
    };
    format!("{w}（详情在它的会话里）")
}

/// `plainTurnFailure`: a member's failure as the host says it (工单 #235).
pub(crate) fn plain_turn_failure(s: &str) -> String {
    if s.is_empty() || has_han(s) {
        return s.to_string();
    }
    "出错了（详情在它的会话里）".into()
}

/// `hasHan`: a Han character in s (the CJK ideograph blocks).
pub(crate) fn has_han(s: &str) -> bool {
    s.chars().any(|c| {
        matches!(c as u32,
            0x2E80..=0x2E99 | 0x2E9B..=0x2EF3 | 0x2F00..=0x2FD5 | 0x3005 | 0x3007 | 0x3021..=0x3029
            | 0x3038..=0x303B | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFA6D | 0xFA70..=0xFAD9
            | 0x20000..=0x2A6DF | 0x2A700..=0x2EBE0 | 0x2F800..=0x2FA1D | 0x30000..=0x323AF)
    })
}
