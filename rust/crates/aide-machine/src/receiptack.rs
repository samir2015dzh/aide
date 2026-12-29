//! `receiptack.go`: a finished turn its personal agent already reported to
//! the owner is no new result for the owner to open (工单 #285).
//!
//! A turn an agent asked for ends with a receipt to that agent's inbox
//! (news.go). A personal agent (Muse) takes it, reads the result, tells its
//! owner in their conversation, and acknowledges it handled (message_ack).
//! The machine asks the post office what became of such receipts, and once
//! the agent that asked for the turn acknowledged its receipt handled, the
//! turn counts as seen (Session.seen.turns), on every device, as if opened,
//! and the receipt says so (STATE_HANDLED).
//!
//! Only that: a receipt waiting, taken (listed, not yet acknowledged), held
//! for the owner or refused changes nothing, nor one to an agent that did
//! not ask for the turn, nor one to an agent that is not a personal one,
//! nor a failed or interrupted turn. A turn the owner asked for has no
//! receipt and is left to the owner.
//!
//! A DSH session an agent dispatched is archived on that acknowledgement
//! (工单 #317, dshtidy.go), so its receipt is asked after also when the
//! owner saw the turn first, and when the turn was interrupted.

use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use aide_proto::aide::session::v1::receipt_recipient::State;
use aide_proto::aide::session::v1::{SessionSeen, SessionStatus};
use tokio_util::sync::CancellationToken;

use crate::sessionmeta::ReceiptMeta;
use crate::sessions::Sessions;
use crate::{Machine, Result};

/// `receiptAckGap`: how often the post office is asked after a receipt in
/// its first 10 minutes, when an agent at work acknowledges it; then every
/// minute for the hour, then every `RECEIPT_ACK_SLOWEST`. One call asks
/// after every receipt due.
pub(crate) const RECEIPT_ACK_GAP: Duration = Duration::from_secs(10);
pub(crate) const RECEIPT_ACK_SLOWEST: Duration = Duration::from_secs(300);
/// `receiptAckFor`: how long a receipt is asked after before it is let be
/// (the owner opens the session, as before).
pub(crate) const RECEIPT_ACK_FOR: Duration = Duration::from_secs(72 * 3600);

/// What asks the post office what became of messages, by id
/// (`Machine.message_states`); tests stand in for it.
pub(crate) type StatesFn =
    Arc<dyn Fn(Vec<String>) -> Pin<Box<dyn Future<Output = Result<HashMap<String, String>>> + Send>> + Send + Sync>;

/// `receiptAcks`: the sessions whose last receipt may yet be acknowledged.
#[derive(Default)]
pub(crate) struct ReceiptAcks {
    wait: Mutex<HashMap<String, AckWait>>,
    pub(crate) states: Mutex<Option<StatesFn>>,
}

#[derive(Clone, Copy, Debug)]
struct AckWait {
    since: SystemTime,
    next: SystemTime,
}

/// `ackAsk`: a receipt message to ask after: its session and turn, and
/// whether the turn ended with a result, new to the owner until seen.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct AckAsk {
    pub(crate) session: String,
    pub(crate) turn: u32,
    pub(crate) result: bool,
}

fn since(now: SystemTime, t: SystemTime) -> Duration {
    now.duration_since(t).unwrap_or_default()
}

impl ReceiptAcks {
    pub(crate) fn add(&self, id: &str, now: SystemTime) {
        self.wait.lock().unwrap().insert(id.to_string(), AckWait { since: now, next: now });
    }

    /// `forget`: lets sessions be.
    pub(crate) fn forget(&self, ids: &[String]) {
        let mut w = self.wait.lock().unwrap();
        for id in ids {
            w.remove(id);
        }
    }

    /// `later`: puts off asking after the sessions still waited on: the
    /// longer one has waited, the less often it is asked after.
    pub(crate) fn later(&self, now: SystemTime, ids: &[String]) {
        let mut w = self.wait.lock().unwrap();
        for id in ids {
            let Some(a) = w.get_mut(id) else { continue };
            let age = since(now, a.since);
            let gap = if age > Duration::from_secs(3600) {
                RECEIPT_ACK_SLOWEST
            } else if age > Duration::from_secs(600) {
                Duration::from_secs(60)
            } else {
                RECEIPT_ACK_GAP
            };
            a.next = now + gap;
        }
    }

    /// The sessions due now; those waited on too long are let be.
    fn due(&self, now: SystemTime) -> Vec<String> {
        let mut w = self.wait.lock().unwrap();
        w.retain(|_, a| since(now, a.since) <= RECEIPT_ACK_FOR);
        let mut due: Vec<String> = w.iter().filter(|(_, a)| now >= a.next).map(|(id, _)| id.clone()).collect();
        due.sort();
        due
    }

    /// Every session waited on is due now (tests).
    #[cfg(test)]
    pub(crate) fn all_due(&self) {
        for a in self.wait.lock().unwrap().values_mut() {
            a.next = SystemTime::UNIX_EPOCH;
        }
    }

    /// Whether session id is waited on (tests).
    #[cfg(test)]
    pub(crate) fn waits(&self, id: &str) -> bool {
        self.wait.lock().unwrap().contains_key(id)
    }

    /// When session id is asked after next (tests).
    #[cfg(test)]
    pub(crate) fn next(&self, id: &str) -> Option<SystemTime> {
        self.wait.lock().unwrap().get(id).map(|a| a.next)
    }
}

impl Machine {
    /// `awaitReceiptAck`: session id's turn ended with receipt note; it is
    /// asked after while its asker may acknowledge it.
    pub(crate) fn await_receipt_ack(&self, id: &str, note: Option<&ReceiptMeta>) {
        if note.is_some_and(|n| n.to.iter().any(|t| t.asker)) {
            self.acks.add(id, SystemTime::now());
        }
    }

    /// `awaitUnseenReceipts`: asks again after the receipts of sessions
    /// with a result not opened, or to be archived once it is read back,
    /// after a restart.
    pub(crate) fn await_unseen_receipts(&self) {
        let now = SystemTime::now();
        for l in self.sessions.all_live() {
            let due = {
                let st = l.mu.lock().unwrap();
                st.row.progress.turn_count > st.row.seen.turns || crate::dshtidy::dsh_dispatched(&st.row)
            };
            if due {
                self.acks.add(&l.id, now);
            }
        }
    }

    /// `receiptAckWatch`.
    pub(crate) async fn receipt_ack_watch(self: Arc<Self>, ctx: CancellationToken) {
        // Looked at more often than any receipt is due, so that a tick a
        // little early for one does not put it off a whole gap.
        let mut t = tokio::time::interval(RECEIPT_ACK_GAP / 5);
        t.tick().await;
        loop {
            tokio::select! {
                _ = ctx.cancelled() => return,
                _ = t.tick() => self.receipt_ack_tick(SystemTime::now()).await,
            }
        }
    }

    /// `receiptAckTick`: asks the post office after the receipts due, and
    /// takes in those their asker acknowledged handled.
    pub(crate) async fn receipt_ack_tick(&self, now: SystemTime) {
        let due = self.acks.due(now);
        if due.is_empty() {
            return;
        }
        let mut asks: BTreeMap<String, AckAsk> = BTreeMap::new();
        let mut done = Vec::new();
        for id in &due {
            let (msgs, ask, keep) = self.receipt_to_ask(id);
            if !keep {
                done.push(id.clone());
                continue;
            }
            for m in msgs {
                asks.insert(m, ask.clone());
            }
        }
        self.acks.forget(&done);
        if asks.is_empty() {
            self.acks.later(now, &due);
            return;
        }
        let states = self.acks.states.lock().unwrap().clone();
        let ids: Vec<String> = asks.keys().cloned().collect();
        let mut got = HashMap::new();
        for chunk in ids.chunks(100) {
            let res = match &states {
                Some(f) => f(chunk.to_vec()).await,
                None => self.message_states(chunk).await,
            };
            match res {
                Ok(st) => got.extend(st),
                Err(e) => {
                    (self.log)("DEBUG", "receipts' acknowledgements not read", &[("err", crate::go_text(&e))]);
                    self.acks.later(now, &due);
                    return;
                }
            }
        }
        for m in &ids {
            let a = &asks[m];
            match got.get(m).map(String::as_str) {
                Some("handled") => {
                    self.sessions.receipt_delivered(&a.session, m, State::STATE_HANDLED, "", "", "");
                    if a.result && self.sessions.seen_through(&a.session, a.turn).await {
                        self.info(
                            "a finished turn counts as seen: the personal agent that asked for it acknowledged its receipt handled",
                            &[("session", a.session.clone()), ("turn", a.turn.to_string())],
                        );
                    }
                    self.acks.forget(std::slice::from_ref(&a.session));
                }
                // The agent won't report it, or the post office forgot it:
                // the owner opens it, as before.
                Some("refused" | "expired" | "unknown") => self.acks.forget(std::slice::from_ref(&a.session)),
                _ => {}
            }
        }
        self.acks.later(now, &due);
    }

    /// `receiptToAsk`: what to ask after for session id: its last receipt's
    /// messages to the personal agent that asked for its turn, delivered and
    /// not yet acknowledged, and what they are of; keep is false once there
    /// is nothing to wait for (the owner saw the turn, but for a session to
    /// be archived on it; the session is archived or gone, the turn failed,
    /// or no such agent is written to).
    pub(crate) fn receipt_to_ask(&self, id: &str) -> (Vec<String>, AckAsk, bool) {
        let s = &self.sessions;
        let Some(l) = s.live(id) else { return (Vec::new(), AckAsk::default(), false) };
        let (seen, done) = {
            let st = l.mu.lock().unwrap();
            (st.row.seen.turns, st.row.progress.turn_count)
        };
        let mut r = None;
        s.edit_meta(id, |m| {
            r = m.receipt.clone();
            false
        });
        let Some(r) = r.filter(|r| r.turn <= done) else { return (Vec::new(), AckAsk::default(), false) };
        let ask = AckAsk {
            session: id.to_string(),
            turn: r.turn,
            result: r.kind == "turn_done" || r.kind == "turn_unfinished",
        };
        let tidy = crate::dshtidy::awaits_read_back(&l.mu.lock().unwrap(), &r);
        if !tidy && (r.turn <= seen || !ask.result) {
            return (Vec::new(), ask, false);
        }
        let personal: HashMap<String, bool> = self
            .grants()
            .iter()
            .map(|g| (g.client_id.clone(), aide_identity::is_personal_agent(&g.client_label, &g.client_category)))
            .collect();
        let mut msgs = Vec::new();
        let mut waiting = false;
        for t in &r.to {
            if !t.asker || !personal.get(&t.inbox).copied().unwrap_or(false) {
                continue;
            }
            if t.state == State::STATE_SENT as i32 {
                msgs.push(t.message_id.clone());
            } else if t.state == State::STATE_WAITING as i32 {
                waiting = true;
            }
        }
        let keep = !msgs.is_empty() || waiting;
        (msgs, ask, keep)
    }
}

impl Sessions {
    /// `seenThrough`: counts session id's finished turns up to turn as seen
    /// by the owner (Session.seen), unless they are already or the session
    /// is archived; whether it changed anything. Not activity (MarkSeen).
    pub(crate) async fn seen_through(&self, id: &str, turn: u32) -> bool {
        let Some(l) = self.live(id) else { return false };
        let mut changed = false;
        let (_, _, res) = self
            .change_row(&l, true, |r| {
                if r.status == SessionStatus::SESSION_STATUS_ARCHIVED
                    || turn > r.progress.turn_count
                    || r.seen.turns >= turn
                {
                    return false;
                }
                r.seen = SessionSeen { turns: turn, ..r.seen.clone() };
                changed = true;
                true
            })
            .await;
        res.is_ok() && changed
    }
}
