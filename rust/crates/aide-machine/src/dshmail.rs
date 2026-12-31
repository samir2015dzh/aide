//! Messages between the owner's agents and the DSH sessions
//! the owner took over (docs/agent-messages.md §15.3). An agent writes to
//! m_…/dsh_… as to any session: the message waits at the post office,
//! sealed, until this machine takes it, and goes into the session through
//! the Aide plugin in DSH Desktop; while DSH Desktop does not run it stays
//! there (taken, not lost) and goes once the plugin answers again. The
//! session answers with the aide_message_send tool the plugin registers:
//! the plugin hands the send to this machine, which sends it as the
//! machine, from m_…/dsh_…, to an agent only. Takeover stays the gate both
//! ways.

use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use aide_proto::aide::inbox::v1::{Address, Message};
use aide_proto::aide::session::v1::Attachment;
use aide_provider::acp::dshtranscript::REQUEST_PREFIX;
use connectrpc::ErrorCode;
use tokio_util::sync::CancellationToken;

use crate::audit::AuditRecord;
use crate::dshbridge::{Bridge, BridgeErr, From, Send, dial_bridge};
use crate::dshinstall::dsh_bridge_dial;
use crate::dshtakeover::{DshSent, MAX_DSH_MESSAGE, dsh_prompt_wait, dsh_sent_key};
use crate::news::{SendError, inbox_address};
use crate::sessions::{Principal, PrincipalKind};
use crate::{Error, Machine, Result, cerr};

/// `dshOutPerHour`: what one DSH session may send through Aide in an hour,
/// as an Aide session (docs/agent-messages.md §5).
pub(crate) const DSH_OUT_PER_HOUR: usize = 30;
/// `dshHandledWatch`: how long a message handed to DSH is watched for its
/// turn's end (then it is handled).
const DSH_HANDLED_WATCH: Duration = Duration::from_secs(2 * 3600);

/// `dshAddress`: the session part of the address of DSH's session dsh_id
/// on the machine machine_id (as `aide session list --native` lists it).
pub(crate) fn dsh_address(machine_id: &str, dsh_id: &str) -> String {
    let m = machine_id.strip_prefix("m_").unwrap_or(machine_id);
    format!("dsh_{}_{dsh_id}", &m[..m.len().min(8)])
}

pub(crate) fn dsh_last_key(id: &str) -> String {
    format!("dsh-last/{id}")
}

/// `later`: a message the machine keeps at the post office, to go when
/// DSH Desktop's plugin answers again.
fn later(msg: impl Into<String>) -> Error {
    cerr(ErrorCode::Unavailable, msg)
}

/// `connectMessage`: err's message without its code.
fn connect_message(err: &Error) -> String {
    crate::text(err)
}

impl Machine {
    /// `dshOf`: DSH's id of the session a message to this machine names, ""
    /// when it names no DSH session here.
    pub(crate) fn dsh_of(&self, session: &str) -> String {
        let parts: Vec<&str> = session.splitn(3, '_').collect();
        if parts.len() < 3 || parts[0] != "dsh" || dsh_address(&self.machine_id, parts[2]) != session {
            return String::new();
        }
        parts[2].to_string()
    }

    /// `deliverDSHLetter`: hands a checked message from an agent to the DSH
    /// session it is for, through the plugin: "handed" once DSH queued it.
    pub(crate) async fn deliver_dsh_letter(
        &self,
        p: &Principal,
        m: &Message,
        name: &str,
        atts: &[Attachment],
    ) -> Result<String> {
        let to_session = m.to.as_option().map(|a| a.session.clone()).unwrap_or_default();
        let id = self.dsh_of(&to_session);
        if id.is_empty() {
            return Err(cerr(ErrorCode::NotFound, format!("no DSH session {to_session} on this machine")));
        }
        if !atts.is_empty() {
            return Err(cerr(ErrorCode::InvalidArgument, "a DSH session takes text only, no files"));
        }
        if m.fyi {
            return Err(cerr(
                ErrorCode::InvalidArgument,
                "a DSH session takes no message for information only: every message is a turn there",
            ));
        }
        if m.text.len() > MAX_DSH_MESSAGE {
            return Err(cerr(
                ErrorCode::InvalidArgument,
                format!("the message is {} bytes; a DSH session takes at most {MAX_DSH_MESSAGE}", m.text.len()),
            ));
        }
        self.dsh_agent_may(p, &id)?;
        let home = self.dsh_home().map_err(crate::plain)?;
        let mut b = match dial_bridge(&home, dsh_bridge_dial()).await {
            Ok(b) => b,
            Err(BridgeErr::Incompatible(r)) => return Err(cerr(ErrorCode::FailedPrecondition, r)),
            Err(_) => {
                self.dsh_waiting();
                return Err(later("the Aide plugin in DSH Desktop does not answer: delivered once it does"));
            }
        };
        let req_id = format!("{REQUEST_PREFIX}{}", m.message_id.trim_start_matches("msg_").to_lowercase());
        let from_addr = inbox_address(m.from.as_option());
        let rec =
            DshSent { from: p.id(), name: name.into(), address: from_addr.clone(), message_id: m.message_id.clone() };
        self.st.set(&dsh_sent_key(&req_id), &serde_json::to_vec(&rec).unwrap_or_default())?;
        let live = match b.state(dsh_bridge_dial(), &id).await {
            Ok((live, _)) => live,
            Err(e) => {
                self.dsh_waiting();
                return Err(later(format!("DSH Desktop's Aide plugin did not answer: {e}")));
            }
        };
        if !live && matches!(aide_provider::acp::dshnative::held(&home, &id), Ok((true, _))) {
            self.dsh_waiting();
            return Err(later(
                "another DSH program (not DSH Desktop) has this session open: delivered once it is closed there",
            ));
        }
        let detail = format!(
            "request={req_id} message={} message_sha={}",
            m.message_id,
            crate::message::sha256_hex(m.text.as_bytes())
        );
        let from = From { address: from_addr, name: name.into() };
        if let Err(e) = b.prompt_from(dsh_prompt_wait(), &id, &req_id, &m.text, &from, &m.message_id).await {
            self.audit_log(AuditRecord {
                kind: "dsh.message".into(),
                subject: p.id(),
                session: id.clone(),
                decision: "error".into(),
                detail: format!("{detail} error={e}"),
                ..Default::default()
            });
            if let BridgeErr::Refused { code, message } = &e
                && matches!(code.as_str(), "timeout" | "busy" | "held" | "unavailable")
            {
                self.dsh_waiting();
                // DSH drops a second one with the same id
                return Err(later(format!("DSH did not take it now ({message}): tried again later, not twice")));
            }
            return Err(crate::dshtakeover::dsh_bridge_err(e));
        }
        self.audit_log(AuditRecord {
            kind: "dsh.message".into(),
            subject: p.id(),
            session: id.clone(),
            decision: "allow".into(),
            detail,
            ..Default::default()
        });
        let _ = self.st.set(&dsh_last_key(&id), req_id.as_bytes());
        self.took_chain(m);
        Ok("handed".into())
    }

    /// `dshWaiting`: a message waits for DSH Desktop: serve_dsh wakes the
    /// inbox once the plugin answers.
    pub(crate) fn dsh_waiting(&self) {
        self.dsh.mu.lock().unwrap().pending = true;
    }

    /// `watchDSHTurn`: acknowledges handled the message from the post office
    /// DSH took for session id once the turn it is in ends there: DSH
    /// Desktop's own word for the session is no longer "running" (it ran,
    /// or a few seconds passed).
    pub(crate) fn watch_dsh_turn(self: &Arc<Self>, id: &str, address: &str, message_id: &str) {
        self.handed_to_turn(address, message_id);
        let (n, id, address) = (self.clone(), id.to_string(), address.to_string());
        let stop = n.link.stop.clone();
        tokio::spawn(async move {
            let Ok(home) = n.dsh_home() else { return };
            let start = Instant::now();
            let mut ran = false;
            while start.elapsed() < DSH_HANDLED_WATCH {
                tokio::select! {
                    _ = stop.cancelled() => return,
                    _ = tokio::time::sleep(Duration::from_secs(2)) => {}
                }
                let look = async {
                    let mut b = dial_bridge(&home, dsh_bridge_dial()).await.ok()?;
                    b.state(dsh_bridge_dial(), &id).await.ok()
                };
                let got = tokio::select! {
                    _ = stop.cancelled() => return,
                    got = look => got,
                };
                let Some((live, status)) = got else { continue };
                if live && status == "running" {
                    ran = true;
                    continue;
                }
                if ran || start.elapsed() > Duration::from_secs(6) {
                    n.turn_ended(&address);
                    return;
                }
            }
        });
    }

    /// `serveDSH`: follows the Aide plugin in DSH Desktop while the machine
    /// runs: it takes what the taken-over sessions send through Aide (the
    /// plugin's outbox), and wakes the inbox for messages that wait for DSH
    /// Desktop once the plugin answers again.
    pub(crate) async fn serve_dsh(self: Arc<Self>, ctx: CancellationToken) {
        // The agents are checked again when the plugin starts answering and
        // when DSH reports an install (工单 #59).
        let mut up = false;
        let mut looked: Option<Instant> = None;
        let mut placing = crate::dshattach::DshAttacher::default();
        let mut stamp = self.dsh_home().ok().and_then(|h| crate::dshbridgeinstall::report_stamp(&h));
        while !ctx.is_cancelled() {
            // The install's project, let go once its install ended (工单 #283).
            self.release_bridge_project();
            if let Ok(home) = self.dsh_home() {
                let dialed = dial_bridge(&home, dsh_bridge_dial()).await;
                let s = crate::dshbridgeinstall::report_stamp(&home);
                if dialed.is_ok() != up || s != stamp {
                    if dialed.is_ok() || s != stamp {
                        self.check_agents(true, Duration::ZERO);
                    }
                    (up, stamp) = (dialed.is_ok(), s);
                }
                match dialed {
                    Ok(mut b) => {
                        self.flush_dsh_pending();
                        self.attach_dsh_sessions(&mut b, &mut placing).await;
                        self.archive_dsh_sessions(&mut b, &mut placing).await;
                        self.discard_dsh_shells(&mut b, &mut placing).await;
                        self.sessions.catch_up_dsh(&home, &mut placing).await;
                        if b.hello.has("native") {
                            self.sessions.release_dsh_by_itself();
                        }
                        if b.hello.has("outbox") {
                            self.follow_dsh_outbox(&ctx, &mut b, &home, &mut stamp, &mut placing).await;
                        }
                        drop(b);
                        self.dsh_answered(SystemTime::now()); // until now
                    }
                    Err(_) if looked.is_none_or(|t| t.elapsed() >= crate::dshoffline::DSH_OFFLINE_LOOK) => {
                        looked = Some(Instant::now());
                        self.look_dsh_offline(&home).await;
                    }
                    Err(_) => {}
                }
            }
            // Without DSH here no message waits for it.
            let here = self.dsh_home().is_ok_and(|h| std::path::Path::new(&h).is_dir());
            tokio::select! {
                _ = ctx.cancelled() => {}
                _ = tokio::time::sleep(Duration::from_secs(if here { 5 } else { 30 })) => {}
            }
        }
    }

    fn flush_dsh_pending(&self) {
        let wake = std::mem::take(&mut self.dsh.mu.lock().unwrap().pending);
        if wake {
            self.m3_2.inbox_wake.notify_one();
        }
    }

    /// `followDSHOutbox`: takes the sessions' sends from the plugin until it
    /// stops answering, and between two waits puts the sessions Aide
    /// started since in DSH Desktop's sidebar.
    async fn follow_dsh_outbox(
        self: &Arc<Self>,
        ctx: &CancellationToken,
        b: &mut Bridge,
        home: &str,
        stamp: &mut Option<SystemTime>,
        placing: &mut crate::dshattach::DshAttacher,
    ) {
        let mut first = true;
        while !ctx.is_cancelled() {
            self.flush_dsh_pending();
            if !first {
                self.attach_dsh_sessions(b, placing).await;
                self.archive_dsh_sessions(b, placing).await;
                self.discard_dsh_shells(b, placing).await;
                self.sessions.catch_up_dsh(home, placing).await;
                if b.hello.has("native") {
                    self.sessions.release_dsh_by_itself();
                }
                self.release_bridge_project();
            }
            first = false;
            let s = crate::dshbridgeinstall::report_stamp(home);
            if s != *stamp {
                *stamp = s;
                self.check_agents(true, Duration::ZERO);
            }
            let sends = tokio::select! {
                _ = ctx.cancelled() => return,
                r = b.outbox(Duration::from_secs(30), Duration::from_secs(20)) => r,
            };
            let Ok(sends) = sends else { return };
            for s in sends {
                let (id, to, refused) = self.dsh_send(&s).await;
                if b.outbox_done(Duration::from_secs(10), &s.id, &id, &to, refused.as_ref()).await.is_err() {
                    return;
                }
            }
        }
    }

    /// `dshSend`: sends what a taken-over DSH session asked to, as the
    /// machine: to an agent of the owner's only, by default the one that
    /// last wrote to the session through Aide, answering its last message.
    /// The message's id and address, or why not.
    pub(crate) async fn dsh_send(&self, s: &Send) -> (String, String, Option<BridgeErr>) {
        let refuse = |why: String| {
            self.audit_log(AuditRecord {
                kind: "dsh.message.out".into(),
                subject: format!("dsh:{}", s.session_id),
                session: s.session_id.clone(),
                decision: "deny".into(),
                detail: why.clone(),
                ..Default::default()
            });
            (String::new(), String::new(), Some(BridgeErr::refused("refused", why)))
        };
        let home = match self.dsh_home() {
            Ok(h) => h,
            Err(e) => return refuse(e.to_string()),
        };
        let sess = match self.dsh_own_session(&home, &s.session_id) {
            Ok(sess) => sess,
            Err(e) => return refuse(connect_message(&e)),
        };
        if !self.dsh_taken_over(&s.session_id) {
            return refuse(
                "the owner has not taken over this session in the Aide app: it can't write through Aide".into(),
            );
        }
        if s.text.trim().is_empty() || s.text.len() > MAX_DSH_MESSAGE {
            return refuse(format!("the message is empty or longer than {MAX_DSH_MESSAGE} bytes"));
        }
        if self.dsh_sent_last_hour(&s.session_id, SystemTime::now()) >= DSH_OUT_PER_HOUR {
            self.warn(
                "a DSH session sent too much through Aide: held for the owner",
                &[("session", s.session_id.clone())],
            );
            return refuse(format!(
                "held for the owner: this session sent {DSH_OUT_PER_HOUR} messages through Aide in the last hour"
            ));
        }
        let mut last = DshSent::default();
        if let Ok(Some(b)) = self.st.get(&dsh_last_key(&s.session_id))
            && let Ok(Some(r)) = self.st.get(&dsh_sent_key(&String::from_utf8_lossy(&b)))
        {
            last = serde_json::from_slice(&r).unwrap_or_default();
        }
        let mut dest = s.to.clone();
        if dest.is_empty() {
            if last.address.is_empty() {
                return refuse("no agent has written to this session through Aide yet: name one with `to`".into());
            }
            dest = last.address.clone();
        }
        let addr = match self.dsh_recipient(&dest, &sess.cwd) {
            Ok(a) => a,
            Err(why) => return refuse(why),
        };
        // Unless it says which, it answers the last message from the agent it writes to.
        let mut reply_to = s.reply_to.clone();
        let last_inbox = last.address.split('/').next().unwrap_or_default();
        if reply_to.is_empty() && last_inbox == addr.inbox {
            reply_to = last.message_id.clone();
        }
        let from = dsh_address(&self.machine_id, &s.session_id);
        let mut m = Message {
            message_id: format!("msg_{}", crate::sessions::new_ulid().to_lowercase()),
            from: buffa::MessageField::some(Address {
                inbox: self.machine_id.clone(),
                session: from,
                ..Default::default()
            }),
            to: buffa::MessageField::some(addr.clone()),
            sent_at: crate::rooms::ts_now(),
            in_reply_to: reply_to.clone(),
            text: s.text.clone(),
            ..Default::default()
        };
        match self.send_message(&mut m).await {
            Ok(()) => {}
            Err(SendError::Boundary(cat)) => {
                return refuse(SendError::Boundary(cat).to_string());
            }
            Err(e) => {
                return (
                    String::new(),
                    String::new(),
                    Some(BridgeErr::refused(
                        "unavailable",
                        format!("Aide could not reach the post office now; try again: {e}"),
                    )),
                );
            }
        }
        self.dsh.mu.lock().unwrap().out.entry(s.session_id.clone()).or_default().push(SystemTime::now());
        let to = inbox_address(Some(&addr));
        self.audit_log(AuditRecord {
            kind: "dsh.message.out".into(),
            subject: format!("dsh:{}", s.session_id),
            session: s.session_id.clone(),
            decision: "allow".into(),
            detail: format!(
                "message={} to={to} reply_to={reply_to} message_sha={}",
                m.message_id,
                crate::message::sha256_hex(s.text.as_bytes())
            ),
            ..Default::default()
        });
        (m.message_id, to, None)
    }

    /// `dshSentLastHour`: how many messages DSH session id sent through
    /// Aide in the hour before now (the older are forgotten).
    pub(crate) fn dsh_sent_last_hour(&self, id: &str, now: SystemTime) -> usize {
        let mut d = self.dsh.mu.lock().unwrap();
        let recent: Vec<SystemTime> = d
            .out
            .get(id)
            .map(|v| {
                v.iter()
                    .copied()
                    .filter(|at| now.duration_since(*at).unwrap_or_default() < Duration::from_secs(3600))
                    .collect()
            })
            .unwrap_or_default();
        let n = recent.len();
        if recent.is_empty() {
            d.out.remove(id);
        } else {
            d.out.insert(id.to_string(), recent);
        }
        n
    }

    /// `dshRecipient`: the agent a DSH session may write to under to: its
    /// address (c_…, c_…/<conversation>) or its name, an agent this
    /// machine's grants name that is also authorized to see this DSH
    /// session. Not a session, nor anyone else.
    fn dsh_recipient(&self, to: &str, session_cwd: &str) -> std::result::Result<Address, String> {
        let t = to.strip_prefix('@').unwrap_or(to);
        let (inbox, conv) = t.split_once('/').unwrap_or((t, ""));
        if inbox.starts_with("m_") || inbox.starts_with("s_") || inbox.starts_with("dsh_") {
            return Err("a DSH session writes to the owner's agents through Aide, not to sessions".into());
        }
        for g in self.grants() {
            if g.client_id == inbox
                || !inbox.starts_with("c_") && conv.is_empty() && g.client_label.eq_ignore_ascii_case(inbox)
            {
                let mut p = Principal::owner();
                p.kind = PrincipalKind::Client;
                p.client_id = g.client_id.clone();
                p.grant = Some(g.clone());
                return match self.dsh_visible(&p) {
                    Ok(Some(vis)) if vis(session_cwd) => {
                        Ok(Address { inbox: g.client_id.clone(), session: conv.into(), ..Default::default() })
                    }
                    _ => Err(format!("{to} is not authorized to see this DSH session")),
                };
            }
        }
        Err(format!("{to} is not an agent of the owner's this machine knows"))
    }
}
