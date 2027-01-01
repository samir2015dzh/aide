//! Notices for the owner's iPhones. When a session asks
//! something (held back while the owner's desktop has it: hold_question),
//! fails or finishes a turn, the machine seals a notice to the notice key
//! of each trusted device that asked for that kind (its push registration,
//! signed by its device key, which a root key certifies) and hands the
//! ciphertext to the relay for the push service. The relay never sees what
//! it says. A new session is announced too (only agents start sessions).

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use aide_peer::RelayConn;
use aide_proto::aide::identity::v1::PushRegistration;
use aide_proto::aide::relay::v1::{NotifyRequest, PushTargets, SealedNotice};
use aide_proto::aide::session::v1::__buffa::oneof::session_event::Kind;
use aide_proto::aide::session::v1::{FailureKind, Notice, Question, SessionEvent, SessionStatus};
use buffa::MessageField;

use crate::machine::Machine;
use crate::sessions::NoticeSession;

/// `pushTarget`: a verified push registration.
#[derive(Clone, Debug)]
pub(crate) struct PushTarget {
    pub(crate) key_id: String,
    pub(crate) key: Vec<u8>,
    pub(crate) kinds: HashSet<String>,
}

/// `droppedNotice`: when a thread's notice of kind stopped being news.
#[derive(Clone, Debug)]
pub(crate) struct DroppedNotice {
    at: SystemTime,
    kind: String,
}

/// `waitingNotice`: a notice sealed for each device, kept for the relay.
#[derive(Clone, Debug)]
pub(crate) struct WaitingNotice {
    pub(crate) at: SystemTime,
    pub(crate) kind: String,
    pub(crate) sealed: Vec<SealedNotice>,
}

/// What hands the relay a notice (`notices.hand`: handNotice, a test's
/// own).
pub(crate) type Hand =
    Arc<dyn Fn(WaitingNotice) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>> + Send + Sync>;

/// `notices`: the push targets and the notices the relay has not taken.
#[derive(Default)]
pub(crate) struct Notices {
    pub(crate) targets: Vec<PushTarget>,
    /// Per thread, the newest notice the relay has not taken: the machine
    /// was not connected, or the call failed. It goes out once the machine
    /// is connected again (send_waiting_notices).
    pub(crate) waiting: HashMap<String, WaitingNotice>,
    /// Per thread, the kind of notice dropped last and when
    /// (drop_waiting): one of that kind from before then that comes back
    /// unsent, its call failing after the answer, is not kept (keep).
    pub(crate) dropped: HashMap<String, DroppedNotice>,
}

/// `noticeKept`: a notice older than this is not sent any more (the push
/// service keeps one an hour too).
pub(crate) const NOTICE_KEPT: Duration = Duration::from_secs(3600);
/// `noticesKept`: at most this many threads wait; the oldest goes first.
pub(crate) const NOTICES_KEPT: usize = 64;

impl Notices {
    /// `keepNotice`: keeps w for when the machine is connected again,
    /// unless a newer one of its thread waits already.
    pub(crate) fn keep(&mut self, thread: &str, w: WaitingNotice) {
        if self.waiting.get(thread).is_some_and(|cur| cur.at > w.at) {
            return;
        }
        // Dropped while it was on its way: a question answered while the
        // call that failed was still trying (the machine not yet aware the
        // relay had gone).
        if self.dropped.get(thread).is_some_and(|d| d.kind == w.kind && d.at >= w.at) {
            return;
        }
        self.waiting.insert(thread.to_string(), w);
        while self.waiting.len() > NOTICES_KEPT {
            let oldest = self.waiting.iter().min_by_key(|(_, x)| x.at).map(|(t, _)| t.clone());
            match oldest {
                Some(t) => {
                    self.waiting.remove(&t);
                }
                None => break,
            }
        }
    }

    /// `dropWaitingNotice`: forgets the thread's waiting notice if it is of
    /// kind, and one of kind still on its way to the relay if its call
    /// fails.
    pub(crate) fn drop_waiting(&mut self, thread: &str, kind: &str) {
        if self.waiting.get(thread).is_some_and(|w| w.kind == kind) {
            self.waiting.remove(thread);
        }
        let now = SystemTime::now();
        // A call gives up within a minute (hand_notice's timeout): older
        // marks can't matter any more.
        self.dropped.retain(|_, d| now.duration_since(d.at).unwrap_or_default() <= Duration::from_secs(60));
        self.dropped.insert(thread.to_string(), DroppedNotice { at: now, kind: kind.to_string() });
    }

    fn dropped_since(&self, thread: &str, w: &WaitingNotice) -> bool {
        self.dropped.get(thread).is_some_and(|d| d.kind == w.kind && d.at >= w.at)
    }
}

/// `sendWaitingNotices` on notices alone: hands hand the notices that
/// waited for a connection, oldest first; those it does not take wait on.
pub(crate) async fn send_waiting(notices: &std::sync::Mutex<Notices>, hand: &Hand, log: &crate::machine::Log) {
    let waiting = std::mem::take(&mut notices.lock().unwrap().waiting);
    let mut threads: Vec<String> = waiting.keys().cloned().collect();
    threads.sort_by_key(|t| waiting[t].at);
    for (i, t) in threads.iter().enumerate() {
        let w = &waiting[t];
        if SystemTime::now().duration_since(w.at).unwrap_or_default() > NOTICE_KEPT {
            continue;
        }
        // Dropped while the ones before it went: a question answered
        // meanwhile (工单 #239 R-L01).
        if notices.lock().unwrap().dropped_since(t, w) {
            continue;
        }
        if let Err(e) = hand(w.clone()).await {
            log("DEBUG", "notices kept for later", &[("count", (threads.len() - i).to_string()), ("err", e)]);
            let mut n = notices.lock().unwrap();
            for t in &threads[i..] {
                n.keep(t, waiting[t].clone());
            }
            return;
        }
    }
}

/// `trimQuestion`: keeps a question small enough for a notification (the
/// push service takes 4 KB): the text and options a lock screen can show.
pub(crate) fn trim_question(q: &Question) -> Question {
    let mut q = q.clone();
    q.items.truncate(3);
    for it in &mut q.items {
        it.text = aide_provider::truncate(&it.text, 500).0;
        it.header = aide_provider::truncate(&it.header, 60).0;
        it.options.truncate(6);
        for o in &mut it.options {
            o.label = aide_provider::truncate(&o.label, 60).0;
        }
    }
    q
}

// The delays of a question's notice to phones (docs/session-states.md
// §7), AIDE_QUESTION_DESKTOP_GRACE and AIDE_QUESTION_ESCALATE_AFTER (a Go
// duration) for tests.

/// `questionDesktopGrace`: how long a desktop has to say it told the owner
/// of a question (MarkSessionSeen) before phones are told at once, as when
/// the owner has no desktop running.
const QUESTION_DESKTOP_GRACE: Duration = Duration::from_secs(10);
/// `questionEscalateAfter`: a question a desktop told of, the owner not
/// there, still unanswered this long after it was asked goes to phones.
const QUESTION_ESCALATE_AFTER: Duration = Duration::from_secs(180);

fn question_delay(env: &str, d: Duration) -> Duration {
    std::env::var(env).ok().and_then(|v| parse_go_duration(&v)).unwrap_or(d)
}

/// Go's `time.ParseDuration`, of a duration not below zero ("10s",
/// "1m30s", "250ms", "0"); None for any other text.
pub(crate) fn parse_go_duration(s: &str) -> Option<Duration> {
    let mut rest = s.strip_prefix('+').unwrap_or(s);
    if rest == "0" {
        return Some(Duration::ZERO);
    }
    if rest.is_empty() || rest.starts_with('-') {
        return None;
    }
    let mut total = 0f64;
    while !rest.is_empty() {
        let n = rest.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(rest.len());
        let num = &rest[..n];
        if num.is_empty() || num == "." || num.matches('.').count() > 1 {
            return None;
        }
        rest = &rest[n..];
        let u = rest.find(|c: char| c.is_ascii_digit() || c == '.').unwrap_or(rest.len());
        let unit = match &rest[..u] {
            "ns" => 1e-9,
            "us" | "µs" | "μs" => 1e-6,
            "ms" => 1e-3,
            "s" => 1.0,
            "m" => 60.0,
            "h" => 3600.0,
            _ => return None,
        };
        rest = &rest[u..];
        total += num.parse::<f64>().ok()? * unit;
    }
    Some(Duration::from_secs_f64(total))
}

impl Machine {
    /// `acceptPushTargets`.
    pub(crate) fn accept_push_targets(&self, pts: &PushTargets) {
        let (trust, owner) = {
            let c = self.mu.lock().unwrap();
            (c.trust.clone(), c.owner_id.clone())
        };
        let Some(trust) = trust else { return };
        let mut ts = Vec::new();
        for pt in &pts.targets {
            let Ok((dc, _)) = trust.verify_device_cert(&pt.device_cert) else { continue };
            let Ok((reg, pub_key)) =
                aide_identity::self_signed::<PushRegistration>(&pt.registration, |r| &r.device_public_key)
            else {
                continue;
            };
            if reg.owner_id != owner
                || reg.device_public_key != dc.device_public_key
                || reg.notice_public_key.len() != 32
            {
                continue;
            }
            let key_id = aide_identity::key_id(&pub_key);
            if self.device_signed_out(&key_id) {
                continue;
            }
            ts.push(PushTarget {
                key_id,
                key: reg.notice_public_key.clone(),
                kinds: reg.kinds.iter().cloned().collect(),
            });
        }
        self.m3_5.notices.lock().unwrap().targets = ts;
    }

    /// `prunePushTargets`: the targets of the devices revoked go.
    pub(crate) fn prune_push_targets(&self, revoked: &[String]) {
        if revoked.is_empty() {
            return;
        }
        self.m3_5.notices.lock().unwrap().targets.retain(|t| !revoked.contains(&t.key_id));
    }

    /// `sessionNotice`: tells the owner's devices of event e, if it is one
    /// they asked for. How a session they put off goes on is none of it
    /// (later.rs).
    pub(crate) fn session_notice(self: &Arc<Self>, s: &NoticeSession, e: &SessionEvent) {
        let mut nt = Notice {
            at: MessageField::some(SystemTime::now().into()),
            session_id: s.id.clone(),
            title: s.title.clone(),
            project: s.project.clone(),
            agent: s.agent.clone(),
            ..Default::default()
        };
        match &e.kind {
            Some(Kind::QuestionAsked(qa)) => {
                nt.kind = "question".into();
                let q = qa.question.as_option().cloned().unwrap_or_default();
                nt.question = MessageField::some(trim_question(&q));
                self.hold_question(nt, s.clone(), q.question_id);
                return;
            }
            Some(Kind::TurnCompleted(tc)) => {
                nt.turn = tc.turn;
                if let Some(f) = tc.failure.as_option() {
                    if f.kind == FailureKind::FAILURE_KIND_INTERRUPTED {
                        return;
                    }
                    nt.kind = "failure".into();
                    nt.failure = f.kind;
                    nt.failure_message = aide_provider::truncate(&f.message, 300).0;
                } else {
                    nt.kind = "turn_done".into();
                    nt.diff_stat = tc.diff_stat.clone();
                }
            }
            Some(Kind::Status(sc)) => {
                if sc.status == SessionStatus::SESSION_STATUS_QUEUED {
                    // Only from Start.
                    nt.kind = "session_started".into();
                } else if sc.status == SessionStatus::SESSION_STATUS_CRASHED {
                    nt.kind = "failure".into();
                    if let Some(f) = &s.failure {
                        nt.failure = f.kind;
                        nt.failure_message = aide_provider::truncate(&f.message, 300).0;
                    }
                } else {
                    return;
                }
            }
            Some(Kind::QuestionResolved(_)) => {
                // Answered meanwhile: nothing to ask.
                self.m3_5.notices.lock().unwrap().drop_waiting(&s.id, "question");
                return;
            }
            _ => return,
        }
        if nt.kind != "session_started" && self.sessions.put_off(&s.id) {
            return;
        }
        let created_by = s.created_by.clone();
        self.notify(nt, &s.id, &created_by);
    }

    /// `fillSessionNotice`: what a notice says once a device takes it.
    fn fill_session_notice(&self, nt: &mut Notice, created_by: &str) {
        nt.grant = self.known_clients().get(created_by).map(|k| k.label.clone()).unwrap_or_default();
        nt.machine = self.name();
    }

    /// `holdQuestion`: tells phones of a question only if the owner's
    /// desktop did not take it: at once (after the desktop's grace) when no
    /// desktop told of it, after QUESTION_ESCALATE_AFTER when one did but
    /// the owner was not at it and it is still unanswered, and never once
    /// it is answered or the owner was at a desktop (or opened the session)
    /// while it waited.
    fn hold_question(self: &Arc<Self>, nt: Notice, s: NoticeSession, qid: String) {
        let asked = Instant::now();
        let after = question_delay("AIDE_QUESTION_ESCALATE_AFTER", QUESTION_ESCALATE_AFTER);
        let grace = question_delay("AIDE_QUESTION_DESKTOP_GRACE", QUESTION_DESKTOP_GRACE);
        let n = Arc::downgrade(self);
        crate::sessions::go(async move {
            tokio::time::sleep(grace).await;
            loop {
                let Some(m) = n.upgrade() else { return };
                let (pending, seen) = m.sessions.question_seen(&s.id);
                if pending != qid || seen.question_id == qid && seen.question_present || m.sessions.put_off(&s.id) {
                    return; // answered, or the owner was there, or put it off
                }
                if seen.question_id == qid {
                    // A desktop told the owner, who was away.
                    let wait = (asked + after).saturating_duration_since(Instant::now());
                    if !wait.is_zero() {
                        drop(m);
                        tokio::time::sleep(wait).await;
                        continue;
                    }
                }
                m.notify(nt, &s.id, &s.created_by);
                return;
            }
        });
    }

    /// `notify`: seals nt to the notice key of each device that asked for
    /// its kind, completed (fill_session_notice) once one did, and hands
    /// the ciphertexts to the relay.
    pub(crate) fn notify(self: &Arc<Self>, mut nt: Notice, thread: &str, created_by: &str) {
        let targets = self.m3_5.notices.lock().unwrap().targets.clone();
        let mut out = Vec::new();
        for t in &targets {
            if !t.kinds.contains(&nt.kind) {
                continue;
            }
            if out.is_empty() {
                self.fill_session_notice(&mut nt, created_by);
            }
            let Ok(sealed) = aide_identity::seal_notice(&t.key, &nt) else { continue };
            out.push(SealedNotice {
                device_key_id: t.key_id.clone(),
                sealed,
                kind: nt.kind.clone(),
                thread: thread.to_string(),
                ..Default::default()
            });
        }
        if out.is_empty() {
            return;
        }
        let w = WaitingNotice { at: SystemTime::now(), kind: nt.kind.clone(), sealed: out };
        // This one is newer.
        self.m3_5.notices.lock().unwrap().waiting.remove(thread);
        let Some(conn) = self.relay_conn() else {
            self.m3_5.notices.lock().unwrap().keep(thread, w);
            return;
        };
        let (n, thread) = (self.clone(), thread.to_string());
        crate::sessions::go(async move {
            if let Err(e) = Machine::hand_notice(&conn, &w).await {
                (n.log)(
                    "DEBUG",
                    "notice kept for later",
                    &[("kind", w.kind.clone()), ("thread", thread.clone()), ("err", e)],
                );
                n.m3_5.notices.lock().unwrap().keep(&thread, w);
            }
        });
    }

    /// `handNotice`: hands a sealed notice to the relay.
    pub(crate) async fn hand_notice(conn: &RelayConn, w: &WaitingNotice) -> Result<(), String> {
        let call = async {
            let c = Machine::control(conn).await.map_err(|e| e.to_string())?;
            c.notify(NotifyRequest { notices: w.sealed.clone(), ..Default::default() })
                .await
                .map(|_| ())
                .map_err(|e| e.to_string())
        };
        match tokio::time::timeout(Duration::from_secs(20), call).await {
            Ok(r) => r,
            Err(_) => Err("context deadline exceeded".into()),
        }
    }

    /// `sendWaitingNotices`: hands the relay the notices that waited for a
    /// connection.
    pub(crate) async fn send_waiting_notices(self: Arc<Self>, conn: RelayConn) {
        let hand = self.m3_5.hand.lock().unwrap().clone();
        let hand: Hand = hand.unwrap_or_else(|| {
            Arc::new(move |w: WaitingNotice| {
                let conn = conn.clone();
                Box::pin(async move { Machine::hand_notice(&conn, &w).await })
            })
        });
        send_waiting(&self.m3_5.notices, &hand, &self.log).await;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, SystemTime};

    use super::*;

    fn w(at: SystemTime, kind: &str) -> WaitingNotice {
        WaitingNotice { at, kind: kind.into(), sealed: Vec::new() }
    }

    fn waiting(n: &Notices, thread: &str) -> String {
        n.waiting.get(thread).map(|w| w.kind.clone()).unwrap_or_default()
    }

    /// TestWaitingNotices: notices the relay did not take wait per thread:
    /// the newest of a thread replaces the one waiting, a late older one
    /// does not; an answered question's notice is dropped; and no more than
    /// NOTICES_KEPT threads wait, the oldest giving way.
    #[test]
    fn waiting_notices() {
        let mut n = Notices::default();
        let base = SystemTime::now();
        let s = Duration::from_secs(1);
        n.keep("s_1", w(base, "question"));
        n.keep("s_1", w(base + s, "turn_done"));
        n.keep("s_1", w(base - s, "session_started")); // sent late
        assert_eq!(waiting(&n, "s_1"), "turn_done", "waiting for s_1: want the newest");

        n.keep("s_2", w(base, "question"));
        n.drop_waiting("s_1", "question"); // not a question: stays
        n.drop_waiting("s_2", "question");
        assert!(waiting(&n, "s_1") == "turn_done" && waiting(&n, "s_2").is_empty(), "after the answer");

        for i in 0..NOTICES_KEPT + 5 {
            n.keep(&format!("t_{i}"), w(base + s * (i as u32 + 2), "failure"));
        }
        assert_eq!(n.waiting.len(), NOTICES_KEPT);
        assert!(
            waiting(&n, "s_1").is_empty()
                && waiting(&n, "t_0").is_empty()
                && waiting(&n, &format!("t_{}", NOTICES_KEPT + 4)) == "failure",
            "the oldest threads did not give way to the newest"
        );
    }

    /// TestAnsweredNoticeOnItsWayIsNotKept: a question answered while its
    /// notice's call to a relay that has gone is still trying: the call
    /// fails after the answer, and the notice is not kept for when the
    /// relay is back. One asked after the answer is kept.
    #[test]
    fn answered_notice_on_its_way_is_not_kept() {
        let mut n = Notices::default();
        let asked = SystemTime::now();
        n.drop_waiting("s_1", "question"); // answered: nothing waits yet, the call is on its way
        n.keep("s_1", w(asked, "question"));
        n.keep("s_2", w(asked, "question"));
        assert!(!n.waiting.contains_key("s_1") && n.waiting.contains_key("s_2"), "waiting: {:?}", n.waiting.keys());
        n.keep("s_1", w(SystemTime::now() + Duration::from_secs(1), "question")); // a new question
        n.keep("s_1", w(asked, "turn_done"));
        assert_eq!(waiting(&n, "s_1"), "question", "after a new question");
    }

    /// TestRL01AnsweredWhileOthersGoIsNotSent (工单 #239 R-L01): the
    /// notices that waited for the relay go one call at a time; a question
    /// answered while an earlier one is on its way is not news any more,
    /// and its notice does not go.
    #[tokio::test]
    async fn rl01_answered_while_others_go_is_not_sent() {
        let notices = Arc::new(Mutex::new(Notices::default()));
        // Both kept while the relay was away.
        let base = SystemTime::now() - Duration::from_secs(60);
        notices.lock().unwrap().keep("s_1", w(base, "turn_done"));
        notices.lock().unwrap().keep("s_2", w(base + Duration::from_secs(1), "question"));
        let handed = Arc::new(Mutex::new(Vec::<String>::new()));
        let (n2, h2) = (notices.clone(), handed.clone());
        let hand: Hand = Arc::new(move |w: WaitingNotice| {
            h2.lock().unwrap().push(w.kind.clone());
            if w.kind == "turn_done" {
                // Answered while s_1's call was under way.
                n2.lock().unwrap().drop_waiting("s_2", "question");
            }
            Box::pin(async { Ok(()) })
        });
        let log: crate::machine::Log = Arc::new(|_, _, _| {});
        send_waiting(&notices, &hand, &log).await;
        assert_eq!(*handed.lock().unwrap(), vec!["turn_done".to_string()]);
    }

    /// trimQuestion keeps what a lock screen can show.
    #[test]
    fn trim_question_keeps_it_small() {
        use aide_proto::aide::session::v1::{QuestionItem, QuestionOption};
        let item = QuestionItem {
            text: "x".repeat(600),
            header: "h".repeat(70),
            options: (0..8)
                .map(|i| QuestionOption { label: format!("{i}{}", "l".repeat(70)), ..Default::default() })
                .collect(),
            ..Default::default()
        };
        let q = Question { items: vec![item; 5], ..Default::default() };
        let t = trim_question(&q);
        assert!(t.items.len() == 3 && t.items[0].text.len() == 500 && t.items[0].header.len() == 60);
        assert!(t.items[0].options.len() == 6 && t.items[0].options[0].label.len() == 60);
    }

    #[test]
    fn go_durations() {
        assert_eq!(parse_go_duration("10s"), Some(Duration::from_secs(10)));
        assert_eq!(parse_go_duration("1m30s"), Some(Duration::from_secs(90)));
        assert_eq!(parse_go_duration("250ms"), Some(Duration::from_millis(250)));
        assert_eq!(parse_go_duration("0"), Some(Duration::ZERO));
        assert_eq!(parse_go_duration("-1s"), None);
        assert_eq!(parse_go_duration("10"), None);
    }
}
