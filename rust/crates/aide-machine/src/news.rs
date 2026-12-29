//! `news.go`: the machine's inbox, and news for the agents that start
//! sessions on it (docs/agent-messages.md §7.3): when a turn ends, asks a
//! question or fails, the machine writes the agent that asked for it a
//! message from the session, sealed to that agent's inbox, unless the
//! agent follows the session at that moment and so has the news already.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};
use tokio_util::sync::CancellationToken;

use aide_identity::ContactInfo;
use aide_identity::pb::{BotDirectionPolicy, Contact};
use aide_peer::RelayConn;
use aide_proto::aide::inbox::v1::{Address, Message, SessionNews, SignedMessage};
use aide_proto::aide::relay::v1::{
    BotDirections, Boundary, ContactsRequest, ContactsResponse, MessageServiceClient, RegisterInboxRequest,
    SealedMessage, SendSealedRequest,
};
use aide_proto::aide::session::v1::__buffa::oneof::session_event::Kind;
use aide_proto::aide::session::v1::receipt_recipient::State;
use aide_proto::aide::session::v1::unfinished_reason::Kind as Why;
use aide_proto::aide::session::v1::{
    FailureKind, GetSessionPullRequestRequest, OutputCheck, SessionEvent, SessionPullRequest, SessionStatus,
    TurnUnfinished, UnfinishedReason, output_check,
};
use buffa::Enumeration as _;
use buffa::{EnumValue, MessageField};
use connectrpc::client::ClientConfig;

use crate::Machine;
use crate::audit::AuditRecord;
use crate::checks::timestamp;
use crate::receipts277::{news_recipients, turn_unfinished, unfinished_text};
use crate::sessionmeta::{GoTime, ReceiptMeta, ReceiptTo};
use crate::sessions::NoticeSession;
use crate::sessions::is_receipt;

/// `receiptPR`: a session's pull request, by its id.
pub(crate) type ReceiptPr =
    Arc<dyn Fn(String) -> futures_util::future::BoxFuture<'static, crate::Result<SessionPullRequest>> + Send + Sync>;

/// `newsResultChars`: how much of a turn's result its news carries.
const NEWS_RESULT_CHARS: usize = 2000;

/// `inboxKeyPath`.
fn inbox_key_path(data_dir: &Path) -> PathBuf {
    data_dir.join("keys").join("inbox.key")
}

/// The relay's MessageService, on the connection's control stream.
pub(crate) type MessageService = MessageServiceClient<aide_peer::h2::H2Client>;

/// `contactBook`: the owner's contacts, kept for a minute.
#[derive(Default)]
pub(crate) struct ContactBook {
    pub(crate) at: Option<Instant>,
    pub(crate) list: Vec<Contact>,
    /// The names with a doorbell, by inbox (docs/agent-names.md §7.1).
    pub(crate) woken: HashMap<String, Vec<String>>,
    /// The owner's information boundary as handed with them; checker,
    /// compiled from checker_of.
    pub(crate) boundary: Option<Boundary>,
    pub(crate) checker: Option<Arc<aide_cli::boundary::Checker>>,
    pub(crate) checker_of: Option<Option<Boundary>>,
    /// The owner's bot-to-bot directional permission policy (#257).
    pub(crate) bot_dirs: Option<BotDirections>,
    pub(crate) bot_dir_pol: Option<BotDirectionPolicy>,
}

impl ContactBook {
    /// `keep`: remembers the owner's contacts as the post office gave them.
    pub(crate) fn keep(&mut self, res: &ContactsResponse) {
        self.list = res.contacts.clone();
        self.at = Some(Instant::now());
        self.woken = res.woken.iter().map(|w| (w.inbox.clone(), w.names.clone())).collect();
        self.boundary = res.boundary.as_option().cloned();
        self.bot_dirs = res.bot_directions.as_option().cloned();
        self.bot_dir_pol = None;
    }

    fn stale(&self) -> bool {
        self.at.is_none_or(|t| t.elapsed() > Duration::from_secs(60))
    }
}

/// Why a message could not be handed to the post office, for what the
/// owner is told (`deliveryWhy`): the error itself goes to the log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SendError {
    /// `errNotContact`.
    NotContact(String),
    /// `errNoInbox`.
    NoInbox(String),
    /// `errNotConnected`.
    NotConnected,
    /// The relay could not be reached, or did not answer in time.
    Unreached(String),
    /// `boundaryError`: the owner's information boundary keeps it out.
    Boundary(String),
    Other(String),
}

impl std::fmt::Display for SendError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SendError::NotContact(inbox) => write!(f, "{inbox} is not among the owner's contacts: not a contact"),
            SendError::NoInbox(inbox) => write!(f, "{inbox} has no inbox yet: no inbox"),
            SendError::NotConnected => f.write_str("not connected"),
            SendError::Boundary(cat) => write!(
                f,
                "refused: boundary ({cat}): the owner's information boundary keeps this out of messages to this recipient"
            ),
            SendError::Unreached(s) | SendError::Other(s) => f.write_str(s),
        }
    }
}

fn other(e: impl std::fmt::Display) -> SendError {
    SendError::Other(e.to_string())
}

/// `receiptFacts`: what a turn's receipt says the session left.
#[derive(Clone, Debug, Default)]
pub(crate) struct ReceiptFacts {
    pub(crate) branch: String,
    pub(crate) repo: String,
    pub(crate) pull_request: String,
    /// It works in its project's folder, no branch of its own.
    pub(crate) in_place: bool,
}

impl ReceiptFacts {
    /// `fill`: writes them into a receipt, with when its turn ended and
    /// the check of its outputs.
    fn fill(&self, news: &mut SessionNews, e: &SessionEvent, oc: Option<&OutputCheck>) {
        news.ended_at = if e.ts.is_set() { e.ts.clone() } else { MessageField::some(timestamp(SystemTime::now())) };
        news.branch = self.branch.clone();
        news.repo = self.repo.clone();
        news.pull_request_url = self.pull_request.clone();
        news.output_check = oc.cloned().into();
    }
}

/// `inboxAddress` (letters.go).
pub(crate) fn inbox_address(a: Option<&Address>) -> String {
    match a {
        None => String::new(),
        Some(a) if a.session.is_empty() => a.inbox.clone(),
        Some(a) => format!("{}/{}", a.inbox, a.session),
    }
}

/// `oneLineText` (rooms.go).
fn one_line_text(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `clip` (rooms.go): at most n characters, … after a cut.
fn clip(s: &str, n: usize) -> String {
    crate::receipts277::clip_runes(s, n)
}

impl Machine {
    /// `inboxKey`: the machine's inbox private key, made on first use.
    pub(crate) fn inbox_key(&self) -> std::io::Result<Vec<u8>> {
        let path = inbox_key_path(&self.cfg.data_dir);
        match std::fs::read(&path) {
            Ok(b) if b.len() == 32 => return Ok(b),
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        let (private, _) = aide_identity::new_inbox_key();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
            }
        }
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
        std::io::Write::write_all(&mut o.open(&path)?, &private)?;
        Ok(private)
    }

    /// `messageService`: the relay's MessageService on conn.
    pub(crate) async fn message_service(conn: &RelayConn) -> std::result::Result<MessageService, SendError> {
        let h = conn.control().await.map_err(|e| SendError::Unreached(e.to_string()))?;
        Ok(MessageServiceClient::new(h, ClientConfig::new("http://relay".parse().unwrap())))
    }

    /// `registerInbox`: tells the post office the machine's inbox key, each
    /// time the machine connects.
    pub(crate) async fn register_inbox(&self, conn: &RelayConn) {
        let private = match self.inbox_key() {
            Ok(k) => k,
            Err(e) => {
                self.warn("inbox key", &[("err", e.to_string())]);
                return;
            }
        };
        let Ok(public) = aide_identity::inbox_public_key(&private) else { return };
        let Ok(reg) =
            aide_identity::sign_registration(&self.key, &self.owner_id(), &self.machine_id, &public, "session")
        else {
            return;
        };
        let r = match Self::message_service(conn).await {
            Ok(ms) => ms
                .register(RegisterInboxRequest { registration: MessageField::some(reg), ..Default::default() })
                .await
                .map(|_| ())
                .map_err(|e| e.to_string()),
            Err(e) => Err(e.to_string()),
        };
        if let Err(e) = r {
            (self.log)("DEBUG", "registering the inbox", &[("err", e)]);
        }
    }

    /// The relay connection, while there is one (Go's `n.conn`).
    pub(crate) fn relay_conn(&self) -> Option<RelayConn> {
        self.m3_6.conn.lock().unwrap().as_ref().map(|(_, c)| c.clone())
    }

    /// What `serveConn` starts for the news as the machine connects: conn
    /// is the machine's, the news that waited goes (工单 #273), and the
    /// inbox is registered, then followed (letters.rs). Returns what `news_disconnected` is given.
    pub(crate) fn news_connected(self: &Arc<Self>, conn: &RelayConn, ctx: &CancellationToken) -> u64 {
        let generation = {
            let mut c = self.m3_6.conn.lock().unwrap();
            let generation = c.as_ref().map_or(0, |(g, _)| *g) + 1;
            *c = Some((generation, conn.clone()));
            generation
        };
        let n = self.clone();
        tokio::spawn(async move { n.send_waiting_news().await });
        // Then the machine's messages from the post office (letters.rs).
        let (n, conn, ctx) = (self.clone(), conn.clone(), ctx.clone());
        tokio::spawn(async move {
            n.register_inbox(&conn).await;
            n.follow_inbox(ctx, conn).await;
        });
        generation
    }

    /// The connection generation ended: it is no longer the machine's.
    pub(crate) fn news_disconnected(&self, generation: u64) {
        let mut c = self.m3_6.conn.lock().unwrap();
        if c.as_ref().is_some_and(|(g, _)| *g == generation) {
            *c = None;
        }
    }

    /// `botDirectionAllowed`: from_bot_key -> to_bot_key is enabled under
    /// the owner's latest BotDirectionPolicy (#257). Default is allow all.
    pub(crate) fn bot_direction_allowed(&self, from_bot_key: &str, to_bot_key: &str) -> bool {
        let trust = self.mu.lock().unwrap().trust.clone();
        let mut b = self.m3_6.contacts.lock().unwrap();
        if b.bot_dir_pol.is_none()
            && let (Some(d), Some(t)) = (b.bot_dirs.as_ref(), trust.as_ref())
            && let (Some(pol), Some(dev)) = (d.policy.as_option(), d.device_cert.as_option())
            && let Ok(p) = t.verify_bot_directions(pol, dev)
        {
            b.bot_dir_pol = Some(p);
        }
        aide_identity::is_bot_direction_allowed(b.bot_dir_pol.as_ref(), from_bot_key, to_bot_key)
    }

    /// `isWoken`: a message to an address rings a doorbell: its own, or its
    /// agent's, which wakes it for every name without one.
    pub(crate) fn is_woken(&self, a: Option<&Address>) -> bool {
        let b = self.m3_6.contacts.lock().unwrap();
        let (inbox, session) = a.map_or(("", ""), |a| (a.inbox.as_str(), a.session.as_str()));
        b.woken.get(inbox).is_some_and(|w| w.iter().any(|n| n == session || n.is_empty()))
    }

    /// The contacts as the post office has them now, kept.
    async fn fetch_contacts(&self, ms: &MessageService) -> std::result::Result<(), SendError> {
        let res =
            ms.contacts(ContactsRequest::default()).await.map_err(|e| crate::rooms::send_error_of(&e))?.into_owned();
        self.m3_6.contacts.lock().unwrap().keep(&res);
        Ok(())
    }

    /// `agentContacts`: the owner's agents as the post office has them now,
    /// checked, and the names with a doorbell.
    pub(crate) async fn agent_contacts(&self) -> crate::Result<(Vec<ContactInfo>, HashMap<String, Vec<String>>)> {
        let Some(conn) = self.relay_conn() else {
            return Err(crate::plain("this machine is not connected: messages wait until it is"));
        };
        let ms = Self::message_service(&conn).await.map_err(crate::plain)?;
        self.fetch_contacts(&ms).await.map_err(crate::plain)?;
        let trust = self.mu.lock().unwrap().trust.clone();
        let b = self.m3_6.contacts.lock().unwrap();
        let list = b.list.iter().filter_map(|c| trust.as_ref()?.verify_contact(c).ok());
        Ok((list.filter(|i| i.kind != "machine").collect(), b.woken.clone()))
    }

    fn find_contact(&self, inbox: &str) -> Option<ContactInfo> {
        let trust = self.mu.lock().unwrap().trust.clone()?;
        let b = self.m3_6.contacts.lock().unwrap();
        b.list.iter().filter_map(|c| trust.verify_contact(c).ok()).find(|i| i.inbox == inbox)
    }

    /// `contact`: finds an inbox among the owner's contacts and checks it.
    async fn contact(&self, ms: &MessageService, inbox: &str) -> std::result::Result<ContactInfo, SendError> {
        let fresh = !self.m3_6.contacts.lock().unwrap().stale();
        if let Some(info) = self.find_contact(inbox)
            && !info.inbox_key.is_empty()
            && fresh
        {
            return Ok(info);
        }
        self.fetch_contacts(ms).await?;
        let Some(info) = self.find_contact(inbox) else { return Err(SendError::NotContact(inbox.into())) };
        if info.inbox_key.is_empty() {
            return Err(SendError::NoInbox(inbox.into()));
        }
        Ok(info)
    }

    /// `boundary` (held.go): the owner's information boundary, as the post
    /// office last handed it with the contacts (fetched again when older
    /// than a minute); None when there is none or it does not verify.
    pub(crate) async fn news_boundary(&self) -> Option<Arc<aide_cli::boundary::Checker>> {
        let stale = self.m3_6.contacts.lock().unwrap().stale();
        if stale
            && let Some(conn) = self.relay_conn()
            && let Ok(ms) = Self::message_service(&conn).await
        {
            let _ = tokio::time::timeout(Duration::from_secs(10), self.fetch_contacts(&ms)).await;
        }
        let trust = self.mu.lock().unwrap().trust.clone();
        let mut b = self.m3_6.contacts.lock().unwrap();
        if b.checker_of.as_ref() != Some(&b.boundary) {
            let c = match trust.as_ref() {
                Some(t) => match aide_cli::boundary::from_contacts(t, b.boundary.as_ref()) {
                    Ok(c) => c,
                    Err(e) => {
                        self.warn("the owner's information boundary does not verify", &[("err", e.to_string())]);
                        None
                    }
                },
                None => None,
            };
            b.checker = c.map(Arc::new);
            b.checker_of = Some(b.boundary.clone());
        }
        b.checker.clone()
    }

    /// `sendMessage`: signs m with the machine key, seals it to its
    /// recipient and hands it to the post office.
    pub(crate) async fn send_message(&self, m: &mut Message) -> std::result::Result<(), SendError> {
        // The owner's information boundary, for any recipient (an agent's
        // kind is not known here: its own side checks again).
        let checker = self.news_boundary().await;
        let cat = aide_cli::boundary::check(checker.as_deref(), &m.text, "");
        if !cat.is_empty() {
            self.audit_log(AuditRecord {
                kind: "message.out".into(),
                subject: inbox_address(m.from.as_option()),
                session: m.from.as_option().map(|a| a.session.clone()).unwrap_or_default(),
                decision: "deny".into(),
                detail: format!("boundary={cat}"),
                ..Default::default()
            });
            return Err(SendError::Boundary(cat));
        }
        let cert = self.mu.lock().unwrap().machine_cert.clone();
        let (Some(conn), Some(cert)) = (self.relay_conn(), cert) else { return Err(SendError::NotConnected) };
        if m.trace_id.is_empty() {
            let from = m.from.as_option().map(|a| a.session.clone()).unwrap_or_default();
            (m.trace_id, m.hop) = self.chain_from(&from);
        }
        let run = async {
            let ms = Self::message_service(&conn).await?;
            let to_inbox = m.to.as_option().map(|a| a.inbox.clone()).unwrap_or_default();
            let to = self.contact(&ms, &to_inbox).await?;
            let signed = aide_identity::sign(&*m, &self.key).map_err(other)?;
            let envelope = SignedMessage {
                message: MessageField::some(signed),
                sender: MessageField::some(Contact { machine_cert: MessageField::some(cert), ..Default::default() }),
                ..Default::default()
            };
            let sealed =
                aide_identity::seal_message(&to.inbox_key, &to.inbox, &m.message_id, &envelope).map_err(other)?;
            let mut sm = SealedMessage {
                inbox: to.inbox.clone(),
                message_id: m.message_id.clone(),
                sealed,
                ..Default::default()
            };
            let to_session = m.to.as_option().map(|a| a.session.clone()).unwrap_or_default();
            if to_session.starts_with("room_") {
                sm.room = to_session.clone(); // what waits for an away host, counted by room (工单 #74)
            }
            if self.is_woken(m.to.as_option()) {
                sm.ring = Some(to_session);
            }
            ms.send(SendSealedRequest { message: MessageField::some(sm), ..Default::default() })
                .await
                .map(|_| ())
                .map_err(|e| crate::rooms::send_error_of(&e))
        };
        match tokio::time::timeout(Duration::from_secs(20), run).await {
            Ok(r) => r,
            Err(_) => Err(SendError::Unreached("context deadline exceeded".into())),
        }
    }

    /// The rest of the notice hook (machine.go's `n.sessions.notice`): a
    /// receipt in its automation's run history (工单 #275, M3.5), the
    /// owner's notices (M3.5), the news for its agents (M3.6), and what a
    /// session that talks for a room said (M3.1). Usage notes (M4.x) join
    /// here as that batch comes.
    pub(crate) fn notice(self: &Arc<Self>, ns: &NoticeSession, e: &SessionEvent, oc: Option<OutputCheck>) {
        if is_receipt(e) {
            self.automation_run_ended(ns, e);
        }
        self.session_notice(ns, e);
        let (n, ns2, e2) = (self.clone(), ns.clone(), e.clone());
        crate::sessions::go(async move { n.session_news(&ns2, &e2, oc.as_ref()).await });
        self.room_turn(ns, e); // a session that talks for a room (rooms.rs)
        if let Some(Kind::TurnCompleted(tc)) = &e.kind {
            // M4.2, M4.1: the usage read again after it, and the window it
            // starts (工单 #222).
            let mut tot = tc.usage.as_option().map_or(0, |u| u.input_tokens + u.output_tokens);
            if let Some(l) = self.sessions.live(&ns.id) {
                let st = l.mu.lock().unwrap();
                if let Some(pu) = st.row.progress.usage.as_option() {
                    tot = tot.max(pu.input_tokens + pu.output_tokens);
                }
            }
            self.note_session_usage_activity(&ns.id, &ns.agent, tot, true);
            self.note_real_turn(&ns.agent);
        }
    }

    /// `sessionNews`: writes the agent that asked for a turn how it went,
    /// and the session's creator when that's someone else, for the events
    /// the owner's iPhone hears of too. A turn's end is its receipt (工单
    /// #273): it goes to their inboxes even while they follow the session,
    /// kept here until the post office has it (newsoutbox.rs); a question
    /// is not written to one that follows the session, which has it
    /// already. oc is the check of the session's expected outputs at that
    /// end (工单 #274).
    ///
    /// An agent that connected again since is written where it is now; a
    /// turn that ended with its work not done is a receipt of its own kind,
    /// and the session keeps why; work left in the background that stopped
    /// with its process is written too; and the session keeps where its
    /// last receipt went and what became of it (工单 #277).
    pub(crate) async fn session_news(self: &Arc<Self>, s: &NoticeSession, e: &SessionEvent, oc: Option<&OutputCheck>) {
        let receipt = is_receipt(e);
        let stopped = matches!(e.kind, Some(Kind::BackgroundStopped(_)));
        let Some(_work) = self.m3_6.news_out.begin() else {
            // The machine closes.
            if receipt || stopped {
                self.warn("session news not written: the machine is closing", &[("session", s.id.clone())]);
            }
            return;
        };
        let to = news_recipients(s, &self.successors());
        let mut rc = None;
        let mut un: Option<TurnUnfinished> = None;
        if receipt {
            let expect_pr = self.sessions.expects_pull_request(&s.id);
            let facts = self.receipt_facts(&s.id, !to.is_empty() || expect_pr).await;
            un = turn_unfinished(s, e, oc, Some(&facts), expect_pr);
            self.sessions.keep_unfinished(&s.id, un.as_ref());
            rc = Some(facts);
        } else if let Some(Kind::BackgroundStopped(bs)) = &e.kind {
            let at = if e.ts.is_set() { e.ts.clone() } else { MessageField::some(timestamp(SystemTime::now())) };
            un = Some(TurnUnfinished {
                turn: self.sessions.turn_of(&s.id),
                at,
                reasons: vec![UnfinishedReason {
                    kind: EnumValue::from(Why::KIND_BACKGROUND_STOPPED),
                    detail: bs.tasks.join("; "),
                    ..Default::default()
                }],
                ..Default::default()
            });
            self.sessions.keep_unfinished(&s.id, un.as_ref());
        }
        let mut note: Option<ReceiptMeta> = None;
        let mut out = Vec::new();
        for r in &to {
            if !receipt && !stopped && self.sessions.following(&s.id, &r.addr.inbox) {
                continue;
            }
            let Some(mut m) = self.news_message(&r.addr, s, e) else { continue };
            if receipt || stopped {
                let news = m.session_news.get_or_insert_default();
                if let Some(rc) = &rc {
                    rc.fill(news, e, oc);
                }
                if let Some(un) = &un {
                    news.unfinished = MessageField::some(un.clone());
                    if news.kind == "turn_done" {
                        news.kind = "turn_unfinished".into();
                    }
                }
                m.text = news_text(news);
            }
            if !r.redirected_from.is_empty() {
                self.info(
                    "session news goes to the agent's new connection",
                    &[("session", s.id.clone()), ("was", r.redirected_from.clone()), ("to", r.addr.inbox.clone())],
                );
            }
            if receipt {
                let news = m.session_news.as_option().cloned().unwrap_or_default();
                let n = note.get_or_insert_with(|| ReceiptMeta {
                    turn: news.turn,
                    kind: news.kind.clone(),
                    ..Default::default()
                });
                n.to.push(ReceiptTo {
                    inbox: r.addr.inbox.clone(),
                    name: r.addr.session.clone(),
                    state: State::STATE_WAITING as i32,
                    at: GoTime::now(),
                    message_id: m.message_id.clone(),
                    redirected_from: r.redirected_from.clone(),
                    asker: r.asker,
                    ..Default::default()
                });
            }
            out.push(m);
        }
        if receipt {
            self.sessions.note_receipt(&s.id, note.as_ref());
            self.await_receipt_ack(&s.id, note.as_ref());
        }
        for m in out {
            self.send_news(m, &s.id).await;
        }
    }

    /// `receiptFacts`: what session id left: its branch and repository,
    /// and, with look_pr, the pull request the machine's gh finds for its
    /// branch (at most 15 s).
    async fn receipt_facts(self: &Arc<Self>, id: &str, look_pr: bool) -> ReceiptFacts {
        let mut rc = ReceiptFacts::default();
        let Some(l) = self.sessions.live(id) else { return rc };
        {
            let st = l.mu.lock().unwrap();
            rc.branch = st.row.branch.clone();
            rc.repo = st.row.repo.clone();
            rc.in_place = st.row.workspace == aide_proto::aide::identity::v1::Workspace::WORKSPACE_IN_PLACE;
        }
        if !look_pr || rc.branch.is_empty() || rc.in_place {
            return rc;
        }
        let hook = self.m3_6.receipt_pr.lock().unwrap().clone();
        let look: futures_util::future::BoxFuture<'_, crate::Result<SessionPullRequest>> = match hook {
            Some(f) => f(id.to_string()),
            None => Box::pin(async move {
                let req = GetSessionPullRequestRequest { session_id: id.into(), ..Default::default() };
                self.sessions.pull_request(&crate::sessions::Principal::owner(), &req).await
            }),
        };
        // The machine closing stops the lookup, and its git and gh.
        let pr = tokio::select! {
            _ = self.link.stop.cancelled() => None,
            r = tokio::time::timeout(Duration::from_secs(15), look) => r.ok().and_then(|r| r.ok()),
        };
        if let Some(pr) = pr {
            if rc.repo.is_empty() {
                rc.repo = pr.repo.clone();
            }
            if !pr.none {
                rc.pull_request = pr.url.clone();
            }
        }
        rc
    }

    /// `newsMessage`: the news of event e for one agent; None when e is
    /// none.
    fn news_message(&self, to: &Address, s: &NoticeSession, e: &SessionEvent) -> Option<Message> {
        let mut news = SessionNews {
            session_id: s.id.clone(),
            title: s.title.clone(),
            project: s.project.clone(),
            agent: s.agent.clone(),
            machine: self.name(),
            ..Default::default()
        };
        match &e.kind {
            Some(Kind::QuestionAsked(qa)) => {
                news.kind = "question".into();
                news.question = qa.question.clone();
                news.turn = qa.question.as_option().map_or(0, |q| q.turn);
            }
            Some(Kind::TurnCompleted(tc)) => {
                news.turn = tc.turn;
                match tc.failure.as_option() {
                    Some(f) if f.kind == FailureKind::FAILURE_KIND_INTERRUPTED => {
                        // Stopped by someone: a receipt of its own (工单
                        // #273), with what the agent had said by then.
                        news.kind = "interrupted".into();
                        news.failure = f.kind;
                        news.diff_stat = tc.diff_stat.clone();
                        (news.result, news.result_truncated) = aide_provider::truncate(&tc.result, NEWS_RESULT_CHARS);
                    }
                    Some(f) => {
                        news.kind = "failure".into();
                        news.failure = f.kind;
                        news.failure_message = aide_provider::truncate(&f.message, 1000).0;
                    }
                    None => {
                        news.kind = "turn_done".into();
                        news.diff_stat = tc.diff_stat.clone();
                        (news.result, news.result_truncated) = aide_provider::truncate(&tc.result, NEWS_RESULT_CHARS);
                    }
                }
            }
            Some(Kind::BackgroundStopped(_)) => {
                // Its unfinished, by the caller (工单 #277).
                news.kind = "background_stopped".into();
                news.turn = self.sessions.turn_of(&s.id);
            }
            Some(Kind::Status(st)) if st.status == SessionStatus::SESSION_STATUS_CRASHED => {
                news.kind = "failure".into();
                let f = s.failure.clone().unwrap_or_default();
                news.failure = f.kind;
                news.failure_message = aide_provider::truncate(&f.message, 1000).0;
            }
            _ => return None,
        }
        Some(Message {
            message_id: format!("msg_{}", crate::sessions::new_ulid()),
            from: MessageField::some(Address {
                inbox: self.machine_id.clone(),
                session: s.id.clone(),
                ..Default::default()
            }),
            to: MessageField::some(to.clone()),
            sent_at: MessageField::some(timestamp(SystemTime::now())),
            text: news_text(&news),
            session_news: MessageField::some(news),
            ..Default::default()
        })
    }
}

/// `newsText`: what a news message says, for a model to read: which
/// session (its title too, 工单 #281), what happened, and where the whole
/// result is.
pub(crate) fn news_text(n: &SessionNews) -> String {
    let mut s = news_body(n);
    let t = one_line_text(&n.title);
    if !t.is_empty() && !s.is_empty() {
        s += &format!("\nSession title: {}", clip(&t, 80));
    }
    s
}

fn failure_word(k: EnumValue<FailureKind>) -> String {
    match k.as_known() {
        Some(k) => k.proto_name().trim_start_matches("FAILURE_KIND_").to_lowercase(),
        None => k.to_i32().to_string(),
    }
}

fn news_body(n: &SessionNews) -> String {
    let mut b = String::new();
    let id = &n.session_id;
    let diff = n.diff_stat.as_option().filter(|d| d.files_changed > 0);
    let result = |b: &mut String, head: &str| {
        if !n.result.is_empty() {
            b.push_str(head);
            b.push_str(&n.result);
            if n.result_truncated {
                b.push('…');
            }
        }
    };
    match n.kind.as_str() {
        "turn_done" => {
            b += &format!("Turn {} of session {id} finished", n.turn);
            if let Some(d) = diff {
                b += &format!(" ({} files changed, +{} −{})", d.files_changed, d.insertions, d.deletions);
            }
            b.push('.');
            result(&mut b, "\n\n");
            receipt_text(&mut b, n);
            b += &format!("\n\nThe whole result: `aide session get {id}`.");
        }
        "turn_unfinished" => {
            // Not to be taken for work done (工单 #277): why first.
            b += &format!("Turn {} of session {id} ended, but its work is NOT finished:", n.turn);
            unfinished_text(&mut b, n.unfinished.as_option());
            if let Some(d) = diff {
                b += &format!("\n\nSo far: {} files changed, +{} −{}.", d.files_changed, d.insertions, d.deletions);
            }
            result(&mut b, "\n\nIts reply:\n\n");
            receipt_text(&mut b, n);
            b += &format!(
                "\n\nSee `aide session get {id}`; to have it go on, write to it (`aide message send --to {id}`)."
            );
        }
        "background_stopped" => {
            b += &format!("Session {id} will not go on by itself: its work is NOT finished.");
            unfinished_text(&mut b, n.unfinished.as_option());
            b += &format!(
                "\n\nTo have it go on, write to it (`aide message send --to {id}`); see `aide session get {id}`."
            );
        }
        "question" => {
            b += &format!("Session {id} asks:");
            for it in n.question.as_option().map(|q| q.items.as_slice()).unwrap_or_default() {
                b += &format!("\n\n{}", it.text);
                for (i, o) in it.options.iter().enumerate() {
                    b += &format!("\n{}. {}", i + 1, o.label);
                }
            }
            b += &format!("\n\nAnswer with `aide session answer {id}` (--choose, --text or --decline).");
        }
        "failure" => {
            b += &format!("Turn {} of session {id} failed: {}", n.turn, failure_word(n.failure));
            if !n.failure_message.is_empty() {
                b += &format!(": {}", n.failure_message);
            }
            receipt_text(&mut b, n);
            b += &format!("\n\nSee `aide session get {id}`.");
        }
        "interrupted" => {
            b += &format!("Turn {} of session {id} was interrupted before it finished.", n.turn);
            result(&mut b, "\n\nWhat it had said by then:\n\n");
            receipt_text(&mut b, n);
            b += &format!("\n\nSee `aide session get {id}`.");
        }
        _ => {}
    }
    b
}

/// `receiptText`: what a receipt says the session left: its branch, pull
/// request and expected outputs.
fn receipt_text(b: &mut String, n: &SessionNews) {
    if !n.branch.is_empty() {
        *b += &format!("\n\nBranch: {}", n.branch);
        if !n.repo.is_empty() {
            *b += &format!(" ({})", n.repo);
        }
    }
    if !n.pull_request_url.is_empty() {
        *b += &format!("\nPull request: {}", n.pull_request_url);
    }
    if let Some(oc) = n.output_check.as_option() {
        if oc.state == output_check::State::STATE_MISSING {
            *b += &format!(
                "\nExpected outputs: {} of {} missing: {}",
                oc.missing.len(),
                oc.expected.len(),
                oc.missing.join(", ")
            );
        } else {
            *b += &format!("\nExpected outputs: all {} there.", oc.expected.len());
        }
    }
}
