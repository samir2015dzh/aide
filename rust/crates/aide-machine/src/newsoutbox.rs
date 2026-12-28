//! `newsoutbox.go`: the news outbox (工单 #273). A session's news is kept
//! in the machine's store from when it is written until the post office
//! has it, so a receipt written while the machine is offline, or the post
//! office can't be reached, goes out once it can, after a restart too. The
//! post office keeps it in the agent's inbox from then until the agent
//! takes it (30 days at most); it keeps one message id once, so sending
//! again what it may have had already never doubles it.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use aide_proto::aide::inbox::v1::Message;
use aide_proto::aide::session::v1::receipt_recipient::State;
use buffa::Message as _;
use futures_util::future::BoxFuture;

use crate::Machine;
use crate::audit::AuditRecord;
use crate::feed::as_time;
use crate::news::SendError;

/// `newsOutboxPrefix`.
pub(crate) const NEWS_OUTBOX_PREFIX: &str = "news_outbox/";
/// `newsOutboxKept`: news older than this is not sent any more.
const NEWS_OUTBOX_KEPT: Duration = Duration::from_secs(7 * 24 * 3600);
/// `newsOutboxMax`: at most this many wait; the oldest goes first.
const NEWS_OUTBOX_MAX: usize = 500;

/// What hands one message to the post office (a test's own).
pub(crate) type SendFn = Arc<dyn Fn(Message) -> BoxFuture<'static, Result<(), SendError>> + Send + Sync>;

/// How long a news waits before it is tried again, by its try.
pub(crate) type RetryFn = Arc<dyn Fn(usize) -> Duration + Send + Sync>;

/// `newsOutbox`: what of the outbox is being sent now, so that one message
/// is handed over by one call at a time, and the news work under way,
/// which the machine waits for as it closes.
#[derive(Default)]
pub(crate) struct NewsOutbox {
    mu: Mutex<OutboxState>,
    /// Told as news work ends, for close.
    idle: tokio::sync::Notify,
    /// send: hands one message to the post office (send_message when
    /// None); retry: how long a news waits before it is tried again, per
    /// try.
    pub(crate) send: Mutex<Option<SendFn>>,
    pub(crate) retry: Mutex<Option<RetryFn>>,
}

#[derive(Default)]
struct OutboxState {
    sending: HashSet<String>,
    closed: bool,
    work: usize,
}

/// One piece of news work under way, counted out when dropped.
pub(crate) struct NewsWork<'a>(&'a NewsOutbox);

impl Drop for NewsWork<'_> {
    fn drop(&mut self) {
        let mut st = self.0.mu.lock().unwrap();
        st.work -= 1;
        if st.work == 0 {
            self.0.idle.notify_waiters();
        }
    }
}

impl NewsOutbox {
    fn claim(&self, id: &str) -> bool {
        self.mu.lock().unwrap().sending.insert(id.to_string())
    }

    fn release(&self, id: &str) {
        self.mu.lock().unwrap().sending.remove(id);
    }

    /// `begin`: counts one piece of news work in; None once the machine
    /// closes.
    pub(crate) fn begin(&self) -> Option<NewsWork<'_>> {
        let mut st = self.mu.lock().unwrap();
        if st.closed {
            return None;
        }
        st.work += 1;
        Some(NewsWork(self))
    }

    /// What close does without waiting: no new news work starts.
    pub(crate) fn close_now(&self) {
        self.mu.lock().unwrap().closed = true;
    }

    /// `close`: lets no new news work start and waits for what is under
    /// way.
    pub(crate) async fn close(&self) {
        loop {
            let idle = self.idle.notified();
            {
                let mut st = self.mu.lock().unwrap();
                st.closed = true;
                if st.work == 0 {
                    return;
                }
            }
            idle.await;
        }
    }
}

/// `newsFatal`: m can never be handed over as it is (its recipient is no
/// contact of the owner's, has no inbox, or the owner's boundary stops
/// it), so it is dropped, and the owner's audit log says so.
fn news_fatal(e: &SendError) -> bool {
    matches!(e, SendError::NotContact(_) | SendError::NoInbox(_) | SendError::Boundary(_))
}

/// `deliveryWhy`: why news can never be delivered, as the session shows
/// it.
pub(crate) fn delivery_why(e: &SendError) -> String {
    match e {
        SendError::NotContact(_) => {
            "the agent is not among the owner's contacts any more (disconnected, or removed)".into()
        }
        SendError::NoInbox(_) => "the agent has no inbox yet".into(),
        SendError::Boundary(cat) => format!("the owner's information boundary stops it: {cat}"),
        e => e.to_string(),
    }
}

fn news_of(m: &Message) -> (String, String) {
    m.session_news.as_option().map(|n| (n.session_id.clone(), n.kind.clone())).unwrap_or_default()
}

fn to_inbox(m: &Message) -> String {
    m.to.as_option().map(|a| a.inbox.clone()).unwrap_or_default()
}

impl Machine {
    /// `newsSend`.
    async fn news_send(&self, m: &mut Message) -> Result<(), SendError> {
        let f = self.m3_6.news_out.send.lock().unwrap().clone();
        match f {
            Some(f) => f(m.clone()).await,
            None => self.send_message(m).await,
        }
    }

    /// `sendNews`: keeps m in the outbox and hands it to the post office,
    /// trying three times; what is still not handed over then waits for
    /// the machine to connect again (send_waiting_news).
    pub(crate) async fn send_news(self: &Arc<Self>, mut m: Message, session: &str) {
        self.keep_news(&m);
        let mut last = SendError::NotConnected;
        for attempt in 0..3 {
            match self.try_send_news(&mut m).await {
                Ok(sent) => {
                    if sent {
                        let n = self.clone();
                        tokio::spawn(async move { n.send_waiting_news().await });
                    }
                    return;
                }
                Err(e) if news_fatal(&e) => return,
                Err(e) => {
                    (self.log)(
                        "DEBUG",
                        "session news not sent yet",
                        &[
                            ("session", session.into()),
                            ("to", to_inbox(&m)),
                            ("attempt", attempt.to_string()),
                            ("err", e.to_string()),
                        ],
                    );
                    last = e;
                }
            }
            let retry = self.m3_6.news_out.retry.lock().unwrap().clone();
            let d = retry.map_or(Duration::from_secs(5 * (attempt as u64 + 1)), |f| f(attempt));
            tokio::select! {
                _ = self.link.stop.cancelled() => return, // closing: it waits in the outbox for the next start
                _ = tokio::time::sleep(d) => {}
            }
        }
        self.info(
            "session news waits for the post office",
            &[("session", session.into()), ("to", to_inbox(&m)), ("message", m.message_id.clone())],
        );
        // Kept with the session too (工单 #277): not lost, not there yet.
        self.news_delivered(&m, State::STATE_WAITING, &format!("the post office can't be reached yet: {last}"), "");
    }

    /// `trySendNews`: hands m over once: sent, it leaves the outbox;
    /// refused for good, it leaves it with a warning and an audit record.
    /// Ok(false): another call is sending it now.
    async fn try_send_news(&self, m: &mut Message) -> Result<bool, SendError> {
        if !self.m3_6.news_out.claim(&m.message_id) {
            return Ok(false);
        }
        let id = m.message_id.clone();
        let r = self.try_send_claimed(m).await;
        self.m3_6.news_out.release(&id);
        r
    }

    async fn try_send_claimed(&self, m: &mut Message) -> Result<bool, SendError> {
        let mut r = self.news_send(m).await;
        let mut redirected = String::new();
        if matches!(r, Err(SendError::NotContact(_))) {
            // Its agent connected again since (a client of its own per
            // connection): it goes where the agent is now (工单 #277).
            redirected = self.redirect(m);
            if !redirected.is_empty() {
                self.info(
                    "session news goes to the agent's new connection",
                    &[("session", news_of(m).0), ("was", redirected.clone()), ("to", to_inbox(m))],
                );
                self.keep_news(m);
                r = self.news_send(m).await;
            }
        }
        match r {
            Ok(()) => {
                self.drop_news(&m.message_id);
                self.news_delivered(m, State::STATE_SENT, "", &redirected);
                Ok(true)
            }
            Err(e) if news_fatal(&e) => {
                self.drop_news(&m.message_id);
                let (session, kind) = news_of(m);
                self.warn(
                    "session news can't be sent: dropped",
                    &[
                        ("session", session.clone()),
                        ("kind", kind.clone()),
                        ("to", to_inbox(m)),
                        ("err", e.to_string()),
                    ],
                );
                self.audit_log(AuditRecord {
                    kind: "session.news".into(),
                    subject: to_inbox(m),
                    session,
                    action: kind,
                    decision: "drop".into(),
                    reason: e.to_string(),
                    ..Default::default()
                });
                self.news_delivered(m, State::STATE_DROPPED, &delivery_why(&e), &redirected);
                Err(e)
            }
            Err(e) => Err(e),
        }
    }

    fn keep_news(&self, m: &Message) {
        if let Err(e) = self.st.set_proto(&format!("{NEWS_OUTBOX_PREFIX}{}", m.message_id), m) {
            self.warn("keeping session news", &[("message", m.message_id.clone()), ("err", crate::go_text(&e))]);
        }
    }

    fn drop_news(&self, id: &str) {
        if let Err(e) = self.st.delete(&format!("{NEWS_OUTBOX_PREFIX}{id}")) {
            self.warn("dropping sent session news", &[("message", id.into()), ("err", crate::go_text(&e))]);
        }
    }

    /// `waitingNews`: the outbox, oldest first; news too old to send, and
    /// the oldest past NEWS_OUTBOX_MAX, leave it.
    pub(crate) fn waiting_news(&self) -> Vec<Message> {
        let kv = match self.st.with_prefix(NEWS_OUTBOX_PREFIX) {
            Ok(kv) => kv,
            Err(e) => {
                self.warn("reading the session news outbox", &[("err", crate::go_text(&e))]);
                return Vec::new();
            }
        };
        let mut ms = Vec::new();
        for (k, v) in kv {
            let Ok(m) = Message::decode_from_slice(&v) else {
                let _ = self.st.delete(&k);
                continue;
            };
            let sent = m.sent_at.as_option().map(as_time).unwrap_or(SystemTime::UNIX_EPOCH);
            if sent.elapsed().unwrap_or_default() > NEWS_OUTBOX_KEPT {
                let _ = self.st.delete(&k);
                self.news_expired(&m, "not delivered in 7 days");
                continue;
            }
            ms.push(m);
        }
        ms.sort_by(|a, b| a.message_id.cmp(&b.message_id)); // ULIDs: by time
        while ms.len() > NEWS_OUTBOX_MAX {
            let m = ms.remove(0);
            let _ = self.st.delete(&format!("{NEWS_OUTBOX_PREFIX}{}", m.message_id));
            self.news_expired(&m, "more than 500 waited");
        }
        ms
    }

    /// `sendWaitingNews`: hands the post office the news that waited for
    /// it, oldest first, until one can't be handed over for now.
    pub(crate) async fn send_waiting_news(&self) {
        let Some(_work) = self.m3_6.news_out.begin() else { return };
        for mut m in self.waiting_news() {
            if let Err(e) = self.try_send_news(&mut m).await
                && !news_fatal(&e)
            {
                if !e.to_string().contains("context") {
                    (self.log)(
                        "DEBUG",
                        "session news still waits",
                        &[("message", m.message_id.clone()), ("err", e.to_string())],
                    );
                }
                return;
            }
        }
    }

    /// `newsExpired`: m waited too long, or among too many, and is
    /// dropped; said in the log, the audit log and its session (工单
    /// #277), never silently.
    fn news_expired(&self, m: &Message, why: &str) {
        let (session, kind) = news_of(m);
        self.warn(
            "session news dropped from the outbox",
            &[("session", session.clone()), ("kind", kind.clone()), ("to", to_inbox(m)), ("why", why.into())],
        );
        self.audit_log(AuditRecord {
            kind: "session.news".into(),
            subject: to_inbox(m),
            session,
            action: kind,
            decision: "drop".into(),
            reason: why.into(),
            ..Default::default()
        });
        self.news_delivered(m, State::STATE_DROPPED, why, "");
    }
}
