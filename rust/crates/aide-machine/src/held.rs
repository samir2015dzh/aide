//! `held.go`: messages held for the owner before they reach a session
//! (docs/agent-messages.md §15.5). The owner's ruling holds a message from
//! an agent let in less than newAgentDays() ago, and one in a chain at hop
//! holdHop or more, to a session that agent did not start; the owner's
//! information boundary holds one that matches a rule for the session's
//! coding agent. They wait here until the owner releases one to its
//! session or discards it; a day later, unreleased, they expire.
//!
//! What held.go asks of other batches stands at the end of this file:
//! handing a released message to its session and telling its sender
//! (letters.go, M3.2), the owner's information boundary from the contacts
//! the post office hands, and telling the post office what became of a
//! message (news.go, M3.6).

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use aide_identity::pb::Grant;
use aide_proto::aide::inbox::v1::{Address, Message};
use aide_proto::aide::machine::v1::{HeldMessage, ListHeldMessagesResponse};
use buffa::{Message as _, MessageField};
use buffa_types::google::protobuf::Timestamp;
use connectrpc::ErrorCode;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use crate::audit::AuditRecord;
use crate::sessionmeta::{GoTime, go_marshal};
use crate::{Machine, Result, cerr, plain};

/// `holdHop`: a message this far down a chain of agents is held.
const HOLD_HOP: u32 = 3;
/// `heldFor`: how long a message waits for the owner.
const HELD_FOR: Duration = Duration::from_secs(24 * 3600);
/// `heldKey`: the queue, in the store.
const HELD_KEY: &str = "held-messages";
/// `maxHeld`: messages held at most.
const MAX_HELD: usize = 500;
/// How often serveHeld expires the queue.
const EXPIRE_EVERY: Duration = Duration::from_secs(600);

/// `newAgentDays`: an agent let in fewer days ago than this is new. 7, the
/// owner's to rule; AIDE_TEST_NEW_AGENT_DAYS changes it for Aide's own
/// tests only.
pub(crate) fn new_agent_days() -> u64 {
    aide_base::brandenv::get("TEST_NEW_AGENT_DAYS").parse::<i64>().ok().filter(|v| *v >= 0).map_or(7, |v| v as u64)
}

/// `heldMessage`: a message waiting for the owner, as Go's JSON keeps it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct HeldEntry {
    /// inboxv1.Message, encoded ([]byte: base64).
    #[serde(with = "b64", default)]
    pub(crate) message: Vec<u8>,
    #[serde(default)]
    pub(crate) client_id: String,
    #[serde(default)]
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) reason: String,
    #[serde(default)]
    pub(crate) detail: String,
    #[serde(default)]
    pub(crate) held_at: GoTime,
    /// It came from the post office, which is told what became of it (one
    /// handed over the tunnel never reached it).
    #[serde(default)]
    pub(crate) post_office: bool,
}

/// Go's `[]byte` in JSON: base64 (standard, padded); null for nil.
mod b64 {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;
    use serde::{Deserialize, Deserializer, Serializer};

    pub(crate) fn serialize<S: Serializer>(v: &[u8], s: S) -> Result<S::Ok, S::Error> {
        if v.is_empty() {
            return s.serialize_none();
        }
        s.serialize_str(&STANDARD.encode(v))
    }

    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let v = Option::<String>::deserialize(d)?.unwrap_or_default();
        STANDARD.decode(v).map_err(serde::de::Error::custom)
    }
}

impl HeldEntry {
    pub(crate) fn message(&self) -> Message {
        Message::decode_from_slice(&self.message).unwrap_or_default()
    }

    fn held_at(&self) -> SystemTime {
        self.held_at.0.unwrap_or(SystemTime::UNIX_EPOCH)
    }
}

/// `inboxAddress` (letters.go): an address as people write it.
pub(crate) fn inbox_address<P: buffa::message_field::ProtoBox<Address>>(a: &MessageField<Address, P>) -> String {
    match a.as_option() {
        None => String::new(),
        Some(a) if a.session.is_empty() => a.inbox.clone(),
        Some(a) => format!("{}/{}", a.inbox, a.session),
    }
}

fn to_session(m: &Message) -> String {
    m.to.as_option().map(|a| a.session.clone()).unwrap_or_default()
}

fn ts<P: buffa::message_field::ProtoBox<Timestamp>>(t: SystemTime) -> MessageField<Timestamp, P> {
    MessageField::some(Timestamp::from(t))
}

impl Machine {
    /// `sessionKind`: the kind of recipient a session is, for the boundary:
    /// the coding agent it runs; "deepseek" for a DSH session.
    pub(crate) fn session_kind(&self, session: &str) -> String {
        if session.starts_with("dsh_") {
            return "deepseek".into();
        }
        self.st.session(session).ok().flatten().map(|r| r.agent).unwrap_or_default()
    }

    /// `holdWhy`: why to hold a message from g for its session, and in
    /// words; ("", "") to let it through.
    pub(crate) fn hold_why(&self, g: &Grant, m: &Message, now: SystemTime) -> (String, String) {
        let to = to_session(m);
        let cat = aide_cli::boundary::check(self.boundary().as_deref(), &m.text, &self.session_kind(&to));
        if !cat.is_empty() {
            return ("boundary".into(), format!("it matches the owner's information boundary: {cat}"));
        }
        // The owner's ruling is for what agents write to each other: a
        // session an agent started itself takes its words as its own work.
        if let Ok(Some(r)) = self.st.session(&to)
            && r.created_by == g.client_id
        {
            return (String::new(), String::new());
        }
        let days = new_agent_days();
        if let Some(f) = g.first_issued_at.as_option()
            && let Ok(f) = SystemTime::try_from(f.clone())
            && now.duration_since(f).unwrap_or(Duration::ZERO) < Duration::from_secs(days * 24 * 3600)
        {
            let who = if g.client_label.is_empty() { &g.client_id } else { &g.client_label };
            return ("new_agent".into(), format!("{who} was let in less than {days} days ago"));
        }
        if m.hop >= HOLD_HOP {
            return ("long_chain".into(), format!("it is hop {} of a chain of messages between agents", m.hop));
        }
        (String::new(), String::new())
    }

    /// `hold`: keeps a message for the owner; false when it is kept
    /// already.
    pub(crate) fn hold(
        &self,
        m: &Message,
        client_id: &str,
        name: &str,
        reason: &str,
        detail: &str,
        post_office: bool,
    ) -> Result<bool> {
        {
            let _g = self.m3_7.held_mu.lock().unwrap();
            let mut list = self.held_list();
            if list.iter().any(|h| h.message().message_id == m.message_id) {
                return Ok(false);
            }
            if list.len() >= MAX_HELD {
                return Err(cerr(
                    ErrorCode::ResourceExhausted,
                    format!("{MAX_HELD} messages wait for the owner already"),
                ));
            }
            list.push(HeldEntry {
                message: m.encode_to_vec(),
                client_id: client_id.into(),
                name: name.into(),
                reason: reason.into(),
                detail: detail.into(),
                held_at: GoTime::now(),
                post_office,
            });
            self.save_held(&list)?;
        }
        let to = to_session(m);
        self.audit_log(AuditRecord {
            kind: "message.held".into(),
            subject: client_id.into(),
            session: to.clone(),
            decision: "hold".into(),
            detail: format!("message={} reason={reason}", m.message_id),
            ..Default::default()
        });
        self.info(
            "a message held for the owner",
            &[("message", m.message_id.clone()), ("session", to), ("reason", reason.into())],
        );
        Ok(true)
    }

    /// `heldList`: the queue (held_mu held).
    fn held_list(&self) -> Vec<HeldEntry> {
        match self.st.get(HELD_KEY) {
            Ok(Some(b)) => serde_json::from_slice::<Option<Vec<HeldEntry>>>(&b).ok().flatten().unwrap_or_default(),
            _ => Vec::new(),
        }
    }

    fn save_held(&self, list: &[HeldEntry]) -> Result<()> {
        self.st.set(HELD_KEY, &go_marshal(&list))
    }

    /// `HeldMessages`: the messages waiting for the owner, oldest first,
    /// those a day old expired first.
    pub(crate) fn held_messages(self: &Arc<Self>) -> ListHeldMessagesResponse {
        self.expire_held(SystemTime::now());
        let _g = self.m3_7.held_mu.lock().unwrap();
        let mut res = ListHeldMessagesResponse::default();
        for h in self.held_list() {
            let m = h.message();
            res.messages.push(HeldMessage {
                message_id: m.message_id.clone(),
                from: inbox_address(&m.from),
                from_name: h.name.clone(),
                session_id: to_session(&m),
                text: m.text.clone(),
                subject: m.subject.clone(),
                reason: h.reason.clone(),
                detail: h.detail.clone(),
                held_at: ts(h.held_at()),
                expires_at: ts(h.held_at() + HELD_FOR),
                hop: m.hop,
                ..Default::default()
            });
        }
        res
    }

    /// `takeHeld`: a held message out of the queue.
    fn take_held(&self, id: &str) -> Option<HeldEntry> {
        let _g = self.m3_7.held_mu.lock().unwrap();
        let mut list = self.held_list();
        let i = list.iter().position(|h| h.message().message_id == id)?;
        let h = list.remove(i);
        let _ = self.save_held(&list);
        Some(h)
    }

    /// `ReleaseHeldMessage`: releases a held message to its session, or
    /// discards it: its sender is told, and the post office learns what
    /// became of it.
    pub(crate) async fn release_held_message(self: &Arc<Self>, id: &str, release: bool) -> Result<()> {
        let Some(h) = self.take_held(id) else {
            return Err(cerr(ErrorCode::NotFound, format!("no message {id} waits for the owner here")));
        };
        let m = h.message();
        let to = to_session(&m);
        let audit = |decision: &str, what: &str| {
            self.audit_log(AuditRecord {
                kind: "message.held".into(),
                subject: "owner".into(),
                session: to.clone(),
                decision: decision.into(),
                detail: format!("message={} {what}", m.message_id),
                ..Default::default()
            })
        };
        if !release {
            audit("deny", "discarded");
            self.ack_held(&h, "refused");
            self.bounce(&m, "the owner discarded it");
            return Ok(());
        }
        let g = self.grants().into_iter().rfind(|x| x.client_id == h.client_id);
        let Some(g) = g else {
            self.ack_held(&h, "refused");
            self.bounce(&m, "its sender's grant no longer covers this machine");
            return Err(cerr(
                ErrorCode::FailedPrecondition,
                "its sender's grant no longer covers this machine: discarded",
            ));
        };
        audit("allow", "released");
        if let Err(e) = self.deliver_held_letter(&g, &m, &h.name).await
            && e.code != ErrorCode::AlreadyExists
        {
            self.ack_held(&h, "refused");
            self.bounce(&m, &crate::go_text(&e));
            return Err(e);
        }
        self.ack_held(&h, "handed");
        // A DSH session's turn is watched for it (dshmail.go's
        // watchDSHTurn) once DSH's mail is ported.
        if h.post_office {
            self.handed_to_turn(&to, &m.message_id);
        }
        Ok(())
    }

    /// `expireHeld`: drops the messages held a day: expired, their senders
    /// told.
    pub(crate) fn expire_held(&self, now: SystemTime) {
        let gone = {
            let _g = self.m3_7.held_mu.lock().unwrap();
            let (gone, keep): (Vec<_>, Vec<_>) = self
                .held_list()
                .into_iter()
                .partition(|h| now.duration_since(h.held_at()).unwrap_or(Duration::ZERO) >= HELD_FOR);
            if !gone.is_empty() {
                let _ = self.save_held(&keep);
            }
            gone
        };
        for h in gone {
            let m = h.message();
            self.audit_log(AuditRecord {
                kind: "message.held".into(),
                subject: "owner".into(),
                session: to_session(&m),
                decision: "expire".into(),
                detail: format!("message={}", m.message_id),
                ..Default::default()
            });
            self.ack_held(&h, "expired");
            let text = format!(
                "Your message {} to {} was held for the owner and expired: not released within a day",
                m.message_id,
                inbox_address(&m.to)
            );
            self.tell(&m, "Expired", &text);
        }
    }

    /// `serveHeld`: expires held messages while the machine runs.
    pub(crate) async fn serve_held(self: Arc<Self>, ctx: CancellationToken) {
        loop {
            tokio::select! {
                _ = ctx.cancelled() => return,
                _ = tokio::time::sleep(EXPIRE_EVERY) => self.expire_held(SystemTime::now()),
            }
        }
    }

    // ---- What other batches answer (see the file's head) ----

    /// `boundary`: the owner's information boundary, as the post office
    /// last handed it with the contacts: news.go's contact book (M3.6)
    /// keeps it in the slot, fetched again when older than a minute; none
    /// before.
    fn boundary(&self) -> Option<Arc<aide_cli::boundary::Checker>> {
        self.m3_7.boundary.lock().unwrap().clone()
    }

    /// `deliverLetter` (letters.go, M3.2) of a released message, as its
    /// sender's.
    async fn deliver_held_letter(&self, _g: &Grant, _m: &Message, _name: &str) -> Result<()> {
        Err(plain("messages to sessions are not in this aided yet (工单 #320 M3.2)"))
    }

    /// `bounce` (letters.go, M3.2): the sender is told why its message did
    /// not reach the session.
    fn bounce(&self, _m: &Message, _why: &str) {}

    /// `tell` (letters.go, M3.2): a message to the sender of m.
    fn tell(&self, _m: &Message, _subject: &str, _text: &str) {}

    /// `ackHeld`: tells the post office what became of a held message from
    /// it, over the relay connection's message service (news.go, M3.6).
    fn ack_held(&self, _h: &HeldEntry, _outcome: &str) {}
}

#[cfg(test)]
#[path = "held_tests.rs"]
mod tests;
