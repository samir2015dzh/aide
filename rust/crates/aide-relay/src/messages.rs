//! The post office (docs/agent-messages.md §5). The owner's
//! agents and machines each have an inbox, and the relay keeps the messages
//! sealed to them until they are acknowledged, at most a retention. It
//! routes on the inbox and never opens a message; it keeps neither who sent
//! one (beyond its id's sender) nor which session it is for.
//!
//! The MCP gateway, when the relay runs it, hears of each message taken
//! in (the message hook, `SetMessageHook`), with the doorbell it asks to
//! ring, and the contacts list the names it wakes (`Woken`).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use aide_identity::pb::{ContactCard, Grant, InboxRegistration, MachineCert, RevocationList};
use aide_proto::aide::identity::v1::Contact;
use aide_proto::aide::relay::v1::*;
use buffa::MessageField;
use buffa_types::google::protobuf::Timestamp;
use connectrpc::{ConnectError, ErrorCode, ServiceStream};
use tokio::sync::Notify;

use crate::log;
use crate::rpc::{Call, errf, unknown};
use crate::server::{Server, Tenant, grant_expired, grant_revoked};
use crate::store_messages::{MESSAGE_RETENTION_NS, Message, StoredCard};

const MAX_SEALED_MESSAGE: usize = 256 << 10;
const MAX_INBOX_MESSAGES: usize = 1000;
pub(crate) const MAX_INBOX_BYTES: usize = 16 << 20;
const MAX_FETCH: usize = 50;
/// Per sender, and from one inbox to another: two agents that answer each
/// other's every message stop at the second.
pub const MESSAGES_PER_MINUTE: usize = 60;
pub const PAIR_PER_HOUR: usize = 30;

/// `errInboxFull`.
const ERR_INBOX_FULL: &str = "inbox_full: the recipient's inbox is full until it takes its messages";

pub(crate) fn now_ns() -> i64 {
    nanos(SystemTime::now())
}

fn nanos(t: SystemTime) -> i64 {
    match t.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_nanos() as i64,
        Err(e) => -(e.duration().as_nanos() as i64),
    }
}

/// A timestamp of Unix nanoseconds (`timestamppb.New(time.Unix(0, ns))`).
fn ts<B>(ns: i64) -> MessageField<Timestamp, B>
where
    MessageField<Timestamp, B>: From<Timestamp>,
{
    Timestamp {
        seconds: ns.div_euclid(1_000_000_000),
        nanos: ns.rem_euclid(1_000_000_000) as i32,
        ..Default::default()
    }
    .into()
}

/// A timestamp in Unix nanoseconds, 0 for none (Go's `AsTime` of nil is the
/// epoch).
pub(crate) fn ts_nanos(t: Option<&Timestamp>) -> i128 {
    t.map_or(0, |t| t.seconds as i128 * 1_000_000_000 + t.nanos as i128)
}

/// `^msg_[0-9a-z]{26}$`.
fn is_message_id(id: &str) -> bool {
    id.strip_prefix("msg_")
        .is_some_and(|r| r.len() == 26 && r.bytes().all(|b| b.is_ascii_digit() || b.is_ascii_lowercase()))
}

/// `^room_[0-9a-z]{1,40}$`.
fn is_room_id(id: &str) -> bool {
    id.strip_prefix("room_")
        .is_some_and(|r| (1..=40).contains(&r.len()) && r.bytes().all(|b| b.is_ascii_digit() || b.is_ascii_lowercase()))
}

/// `InboxWaiting`: how many messages wait in an inbox.
pub(crate) fn inbox_waiting(s: &Server, inbox: &str) -> usize {
    s.store.waiting_size(inbox).map(|(n, _)| n).unwrap_or(0)
}

/// `DeliverHookEvent`: seals what a hook took to the machine's inbox and
/// puts it in the post office as message id, waking the machine. The
/// machine takes it for a hook of its own only. It fails while the machine
/// has no inbox key (it never connected since it was set up).
pub(crate) fn deliver_hook_event(
    s: &Server,
    owner_id: &str,
    machine_id: &str,
    id: &str,
    ev: aide_proto::aide::inbox::v1::HookEvent,
) -> Result<(), ConnectError> {
    let t = s.tenant_for(owner_id).map_err(unknown)?;
    if !is_message_id(id) {
        return Err(unknown("a message id is msg_ and a ULID"));
    }
    let Some(signed_reg) = s.store.registration(machine_id).map_err(unknown)? else {
        return Err(errf(
            ErrorCode::FailedPrecondition,
            "the machine has no inbox yet: it registers one when it connects",
        ));
    };
    // Verified when it was registered (Register), by the machine's key.
    let reg = match aide_identity::unverified::<InboxRegistration>(&signed_reg) {
        Ok(r) if r.inbox_public_key.len() == 32 => r,
        _ => return Err(errf(ErrorCode::FailedPrecondition, "the machine's inbox registration doesn't read")),
    };
    let sender = format!("hook:{}", ev.hook_id);
    let m = aide_proto::aide::inbox::v1::SignedMessage { hook_event: MessageField::some(ev), ..Default::default() };
    let sealed = aide_identity::seal_message(&reg.inbox_public_key, machine_id, id, &m)
        .map_err(|e| errf(ErrorCode::InvalidArgument, e.to_string()))?;
    maybe_expire(s);
    {
        let _g = s.inbox_mu.lock().unwrap();
        let (waiting, size) = s.store.waiting_size(machine_id).map_err(unknown)?;
        if waiting >= MAX_INBOX_MESSAGES || size + sealed.len() > MAX_INBOX_BYTES {
            return Err(errf(ErrorCode::ResourceExhausted, ERR_INBOX_FULL));
        }
        let now = now_ns();
        s.store
            .put_message(&Message {
                id: id.into(),
                inbox: machine_id.into(),
                sealed,
                received_at: now,
                expires_at: now + MESSAGE_RETENTION_NS,
                ring: None,
                sender,
                room: String::new(),
            })
            .map_err(unknown)?;
    }
    nudge_inbox(s, &t, machine_id, None);
    Ok(())
}

/// `IsAgent`: inbox is one of the owner's live agents.
pub(crate) fn is_agent(s: &Server, owner_id: &str, inbox: &str) -> bool {
    s.tenant_for(owner_id).is_ok_and(|t| is_live_client(s, &t, inbox))
}

/// g is neither revoked nor expired.
fn stands(rev: &RevocationList, g: &Grant) -> bool {
    let now = nanos(SystemTime::now()) as i128 - aide_identity::CLOCK_SKEW.as_nanos() as i128;
    grant_revoked(rev, g).is_ok() && g.expires_at.as_option().is_none_or(|at| now <= ts_nanos(Some(at)))
}

/// `liveClients`: the owner's agents whose grant stands.
fn live_clients(s: &Server, t: &Tenant) -> HashSet<String> {
    let grants = s.grants().unwrap_or_default();
    let live = t.live.lock().unwrap();
    grants.into_iter().filter(|(g, _)| stands(&live.revocations, g)).map(|(g, _)| g.client_id).collect()
}

/// inbox is one of live_clients, only its own grants read.
fn is_live_client(s: &Server, t: &Tenant, inbox: &str) -> bool {
    let grants = s.store.grants_for_client(inbox).unwrap_or_default();
    let live = t.live.lock().unwrap();
    grants.iter().any(|sg| aide_identity::unverified::<Grant>(sg).is_ok_and(|g| stands(&live.revocations, &g)))
}

/// `isInbox`: inbox is one of the owner's: a live agent or a machine.
fn is_inbox(s: &Server, t: &Tenant, inbox: &str) -> bool {
    is_live_client(s, t, inbox) || matches!(s.store.machine_cert(inbox), Ok(Some(_)))
}

/// `contacts`: the owner's inboxes: agents whose grant stands and whose card
/// verifies, and machines.
fn contacts_of(s: &Server, t: &Tenant) -> Result<Vec<Contact>, String> {
    let regs = s.store.registrations().map_err(|e| e.to_string())?;
    let cards = s.store.cards().map_err(|e| e.to_string())?;
    let reg = |id: &str| regs.get(id).cloned().map(MessageField::some).unwrap_or_default();
    let mut out = Vec::new();
    for client_id in live_clients(s, t) {
        let Some(c) = cards.get(&client_id) else { continue };
        let dc = c.device_cert.clone().unwrap_or_default();
        if t.trust.verify_card(&c.card, &dc).is_err() {
            continue;
        }
        out.push(Contact {
            card: MessageField::some(c.card.clone()),
            device_cert: c.device_cert.clone().map(MessageField::some).unwrap_or_default(),
            registration: reg(&client_id),
            ..Default::default()
        });
    }
    for (id, cert) in s.store.machine_certs().map_err(|e| e.to_string())? {
        out.push(Contact { machine_cert: MessageField::some(cert), registration: reg(&id), ..Default::default() });
    }
    Ok(out)
}

/// `contactInbox`: the inbox a contact is for, from its card or machine cert
/// (contacts verified them).
fn contact_inbox(c: &Contact) -> String {
    if let Some(card) = c.card.as_option() {
        return aide_identity::unverified::<ContactCard>(card).map(|c| c.client_id).unwrap_or_default();
    }
    let mc = c.machine_cert.as_option().cloned().unwrap_or_default();
    aide_identity::unverified::<MachineCert>(&mc).map(|m| m.machine_id).unwrap_or_default()
}

/// `maybeExpire`: drops expired messages, at most once an hour: the post
/// office is swept as it is used.
fn maybe_expire(s: &Server) {
    let due = {
        let mut at = s.expired_at.lock().unwrap();
        let due = at.is_none_or(|t| t.elapsed() > Duration::from_secs(3600));
        if due {
            *at = Some(Instant::now());
        }
        due
    };
    if due && let Err(e) = s.store.expire_messages(now_ns()) {
        log::warn("expiring messages", &[("err", e.to_string())]);
    }
}

/// `dropInboxes`: forgets the inboxes of revoked agents and removed
/// machines, and the agents' doorbells and connections at the gateway.
pub(crate) fn drop_inboxes(s: &Server, t: &Tenant, clients: &[String], machines: &[String]) {
    for id in clients.iter().chain(machines) {
        if let Err(e) = s.store.drop_inbox(id, now_ns()) {
            log::warn(
                "dropping an inbox",
                &[("owner", t.owner_id.clone()), ("inbox", id.clone()), ("err", e.to_string())],
            );
        }
    }
    if let Some(g) = s.gateway() {
        for id in clients {
            g.forget(&t.owner_id, id);
        }
    }
}

/// `nudgeInbox`: wakes the inbox's watchers, and tells the gateway, if the
/// relay runs one, with the doorbell the message rings.
pub(crate) fn nudge_inbox(s: &Server, t: &Tenant, inbox: &str, ring: Option<&str>) {
    wake_inbox(t, inbox);
    if let Some(g) = s.gateway() {
        g.on_message(&t.owner_id, inbox, ring);
    }
}

/// `wakeInbox`: wakes the inbox's watchers.
fn wake_inbox(t: &Tenant, inbox: &str) {
    let live = t.live.lock().unwrap();
    for n in live.inbox_watchers.get(inbox).into_iter().flat_map(|w| w.values()) {
        n.notify_one();
    }
}

/// `roomWaiting`: waiting messages (oldest first), counted by the room each
/// is for.
pub(crate) fn room_counts(waiting: &[Message]) -> RoomWaitingResponse {
    let mut res = RoomWaitingResponse::default();
    let mut by: HashMap<&str, usize> = HashMap::new();
    for w in waiting {
        if w.room.is_empty() {
            continue;
        }
        let i = *by.entry(&w.room).or_insert_with(|| {
            res.rooms.push(RoomWaitingCount {
                room_id: w.room.clone(),
                since: ts(w.received_at),
                ..Default::default()
            });
            res.rooms.len() - 1
        });
        res.rooms[i].messages += 1;
    }
    res
}

// ---------------------------------------------------------------------------
// The owner's devices.

/// `RoomWaiting`: what waits for an inbox (a room's host), by the room it is
/// for (工单 #74).
pub(crate) async fn room_waiting(
    s: &Arc<Server>,
    _c: &Call,
    req: RoomWaitingRequest,
) -> Result<RoomWaitingResponse, ConnectError> {
    let waiting = s.store.waiting_messages(&req.inbox).map_err(unknown)?;
    Ok(room_counts(&waiting))
}

/// `PublishCards`: keeps the cards a trusted device signed for the owner's
/// agents.
pub(crate) async fn publish_cards(
    s: &Arc<Server>,
    c: &Call,
    req: PublishCardsRequest,
) -> Result<PublishCardsResponse, ConnectError> {
    let p = c.peer();
    let t = &p.t;
    let Some(dc) = &p.device_cert else {
        return Err(errf(ErrorCode::PermissionDenied, "only one of the owner's devices signs cards"));
    };
    let live = live_clients(s, t);
    for card in &req.cards {
        let (c, _) = t.trust.verify_card(card, dc).map_err(|e| errf(ErrorCode::InvalidArgument, e.to_string()))?;
        if !live.contains(&c.client_id) {
            continue; // revoked meanwhile
        }
        if c.name.len() > 128 || (c.kind != "mcp" && c.kind != "cli") {
            return Err(errf(ErrorCode::InvalidArgument, "bad card"));
        }
        s.store.put_card(&c.client_id, card, dc).map_err(unknown)?;
    }
    crate::fanout::wake_owner(t);
    Ok(PublishCardsResponse::default())
}

/// `PublishBoundaryPolicy`: keeps the owner's information boundary a trusted
/// device signed (docs/agent-messages.md §15.5), unless the one kept is
/// newer. The relay never reads a message, so it checks nothing against it:
/// it hands it to every inbox with its contacts.
pub(crate) async fn publish_boundary_policy(
    s: &Arc<Server>,
    c: &Call,
    req: PublishBoundaryPolicyRequest,
) -> Result<PublishBoundaryPolicyResponse, ConnectError> {
    let p = c.peer();
    let t = &p.t;
    let Some(dc) = &p.device_cert else {
        return Err(errf(
            ErrorCode::PermissionDenied,
            "only one of the owner's devices signs the information boundary",
        ));
    };
    let signed = req.boundary.as_option().and_then(|b| b.policy.as_option()).cloned().unwrap_or_default();
    let pol = t.trust.verify_boundary(&signed, dc).map_err(|e| errf(ErrorCode::InvalidArgument, e.to_string()))?;
    // From reading the one kept to keeping this one: an older one published
    // meanwhile is not kept after a newer one (工单 #239 L-L06).
    let _g = s.boundary_mu.lock().unwrap();
    if let Some(cur) = s.store.boundary().map_err(unknown)?
        && let Ok(have) = t.trust.verify_boundary(&cur.card, &cur.device_cert.unwrap_or_default())
        && ts_nanos(have.issued_at.as_option()) > ts_nanos(pol.issued_at.as_option())
    {
        return Err(errf(ErrorCode::FailedPrecondition, "a newer information boundary is kept"));
    }
    s.store.put_boundary(&StoredCard { card: signed, device_cert: Some(dc.clone()) }).map_err(unknown)?;
    Ok(PublishBoundaryPolicyResponse::default())
}

// ---------------------------------------------------------------------------
// The inboxes (agents and machines).

pub(crate) async fn register(
    s: &Arc<Server>,
    c: &Call,
    req: RegisterInboxRequest,
) -> Result<RegisterInboxResponse, ConnectError> {
    let p = c.peer();
    let signed = req.registration.as_option().cloned().unwrap_or_default();
    let reg: InboxRegistration = aide_identity::verify_with(&signed, &p.subject.public_key)
        .map_err(|e| errf(ErrorCode::InvalidArgument, format!("inbox registration: {e}")))?;
    if reg.owner_id != p.t.owner_id
        || reg.inbox != p.subject.id
        || reg.inbox_public_key.len() != 32
        || reg.takes_messages.len() > 16
    {
        return Err(errf(ErrorCode::InvalidArgument, "an inbox registers itself, with a 32-byte key"));
    }
    s.store.put_registration(&reg.inbox, &signed).map_err(unknown)?;
    crate::fanout::wake_owner(&p.t); // its row says it is mailable now (工单 #161)
    Ok(RegisterInboxResponse::default())
}

pub(crate) async fn contacts(
    s: &Arc<Server>,
    c: &Call,
    _req: ContactsRequest,
) -> Result<ContactsResponse, ConnectError> {
    let t = &c.peer().t;
    let contacts = contacts_of(s, t).map_err(unknown)?;
    let listed: HashSet<String> = contacts.iter().map(contact_inbox).collect();
    let mut res = ContactsResponse {
        root_chain: t.trust.root_chain().map(MessageField::some).unwrap_or_default(),
        ..Default::default()
    };
    let pair = |b: StoredCard| (MessageField::some(b.card), b.device_cert.map(MessageField::some).unwrap_or_default());
    if let Some(b) = s.store.boundary().map_err(unknown)? {
        let (policy, device_cert) = pair(b);
        res.boundary = MessageField::some(Boundary { policy, device_cert, ..Default::default() });
    }
    if let Some(b) = s.store.bot_directions().map_err(unknown)? {
        let (policy, device_cert) = pair(b);
        res.bot_directions = MessageField::some(BotDirections { policy, device_cert, ..Default::default() });
    }
    // The contacts' presence only.
    res.presence = s.presence(t).into_iter().filter(|p| listed.contains(&p.inbox)).collect();
    res.contacts = contacts;
    if let Some(g) = s.gateway() {
        let woken = g.woken(&t.owner_id).map_err(crate::doorbells::connect_error)?;
        res.woken = woken.into_iter().map(|(inbox, names)| Woken { inbox, names, ..Default::default() }).collect();
    }
    Ok(res)
}

pub(crate) async fn send(
    s: &Arc<Server>,
    c: &Call,
    req: SendSealedRequest,
) -> Result<SendSealedResponse, ConnectError> {
    let p = c.peer();
    let t = &p.t;
    let invalid = |m: &str| Err(errf(ErrorCode::InvalidArgument, m));
    let Some(sm) = req.message.as_option().filter(|m| is_message_id(&m.message_id) && !m.sealed.is_empty()) else {
        return invalid("a message has an id (msg_ and a ULID) and a sealed body");
    };
    if sm.sealed.len() > MAX_SEALED_MESSAGE {
        return invalid("message too large");
    }
    if sm.ring.as_ref().is_some_and(|r| r.len() > 200) {
        return invalid("a doorbell's name is short");
    }
    if !is_inbox(s, t, &sm.inbox) {
        return Err(errf(ErrorCode::NotFound, format!("no such inbox: {}", sm.inbox)));
    }
    let ring = match &sm.ring {
        None => None,
        Some(r) if r.is_empty() => Some(String::new()),
        Some(r) => match aide_identity::normalize_name(r) {
            Ok(n) => Some(n),
            Err(_) => return invalid("invalid doorbell name"),
        },
    };
    let sent_ring = ring.clone();
    maybe_expire(s);
    if let Ok(st) = s.store.message_states(std::slice::from_ref(&sm.message_id))
        && let Some(st) = st.get(&sm.message_id)
        && !st.state.is_empty()
    {
        // A message id is its sender's (docs/agent-messages.md §15): sent
        // again by it, the post office has it; another's is a conflict.
        if !st.sender.is_empty() && st.sender != p.subject.id {
            return Err(errf(ErrorCode::AlreadyExists, "conflict: another sender's message has this id"));
        }
        return Ok(SendSealedResponse::default());
    }
    let from = format!("{}/{}", t.owner_id, p.subject.id);
    if !s.message_limit.allow(&from) || !s.pair_limit.allow(&format!("{from}/{}", sm.inbox)) {
        return Err(errf(ErrorCode::ResourceExhausted, "too many messages: wait a while, or put them in one"));
    }
    {
        // From counting what waits to keeping this one: messages sent at once
        // are each counted against the others (工单 #239 L-L07); by size,
        // without reading the bodies.
        let _g = s.inbox_mu.lock().unwrap();
        let (waiting, size) = s.store.waiting_size(&sm.inbox).map_err(unknown)?;
        if waiting >= MAX_INBOX_MESSAGES || size + sm.sealed.len() > MAX_INBOX_BYTES {
            return Err(errf(ErrorCode::ResourceExhausted, ERR_INBOX_FULL));
        }
        let now = now_ns();
        let room = if is_room_id(&sm.room) { sm.room.clone() } else { String::new() }; // only a room's id on the envelope
        s.store
            .put_message(&Message {
                id: sm.message_id.clone(),
                inbox: sm.inbox.clone(),
                sealed: sm.sealed.clone(),
                received_at: now,
                expires_at: now + MESSAGE_RETENTION_NS,
                ring,
                sender: p.subject.id.clone(),
                room,
            })
            .map_err(unknown)?;
    }
    nudge_inbox(s, t, &sm.inbox, sent_ring.as_deref());
    Ok(SendSealedResponse::default())
}

pub(crate) async fn fetch(
    s: &Arc<Server>,
    c: &Call,
    req: FetchMessagesRequest,
) -> Result<FetchMessagesResponse, ConnectError> {
    let p = c.peer();
    maybe_expire(s);
    let waiting = s.store.waiting_messages(&p.subject.id).map_err(unknown)?;
    let limit = if req.limit == 0 || req.limit as usize > MAX_FETCH { MAX_FETCH } else { req.limit as usize };
    let waiting = &waiting[(req.skip as usize).min(waiting.len())..];
    let mut res = FetchMessagesResponse { more: waiting.len() > limit, ..Default::default() };
    let mut ids = Vec::new();
    for w in &waiting[..limit.min(waiting.len())] {
        res.messages.push(SealedMessage {
            inbox: w.inbox.clone(),
            message_id: w.id.clone(),
            sealed: w.sealed.clone(),
            received_at: ts(w.received_at),
            sender: w.sender.clone(),
            ..Default::default()
        });
        ids.push(w.id.clone());
    }
    if !ids.is_empty() && !req.peek {
        s.store.set_message_states(&p.subject.id, &ids, "taken", now_ns()).map_err(unknown)?;
    }
    Ok(res)
}

pub(crate) async fn take(
    s: &Arc<Server>,
    c: &Call,
    req: TakeMessagesRequest,
) -> Result<TakeMessagesResponse, ConnectError> {
    let p = c.peer();
    if req.message_ids.len() > MAX_INBOX_MESSAGES {
        return Err(errf(ErrorCode::InvalidArgument, "too many ids at once"));
    }
    s.store.set_message_states(&p.subject.id, &req.message_ids, "taken", now_ns()).map_err(unknown)?;
    Ok(TakeMessagesResponse::default())
}

pub(crate) async fn ack(
    s: &Arc<Server>,
    c: &Call,
    req: AckMessagesRequest,
) -> Result<AckMessagesResponse, ConnectError> {
    let p = c.peer();
    if req.acks.len() > MAX_INBOX_MESSAGES {
        return Err(errf(ErrorCode::InvalidArgument, "too many acks at once"));
    }
    let mut by_outcome: HashMap<&str, Vec<String>> = HashMap::new();
    let mut seen = HashSet::new();
    let mut order = Vec::new();
    for a in &req.acks {
        match a.outcome.as_str() {
            "handed" | "handled" | "held" | "refused" | "expired" => {
                if !seen.insert(a.message_id.as_str()) {
                    return Err(errf(ErrorCode::InvalidArgument, "duplicate message id in ack batch"));
                }
                if !by_outcome.contains_key(a.outcome.as_str()) {
                    order.push(a.outcome.as_str());
                }
                by_outcome.entry(a.outcome.as_str()).or_default().push(a.message_id.clone());
            }
            _ => {
                return Err(errf(
                    ErrorCode::InvalidArgument,
                    "an outcome is handed, handled, held, refused or expired",
                ));
            }
        }
    }
    let now = now_ns();
    for outcome in order {
        s.store.set_message_states(&p.subject.id, &by_outcome[outcome], outcome, now).map_err(unknown)?;
    }
    Ok(AckMessagesResponse::default())
}

/// Takes an inbox's watcher out of its tenant when the stream ends.
struct Unwatch {
    t: Arc<Tenant>,
    inbox: String,
    id: u64,
}

impl Drop for Unwatch {
    fn drop(&mut self) {
        let mut live = self.t.live.lock().unwrap();
        if let Some(set) = live.inbox_watchers.get_mut(&self.inbox) {
            set.remove(&self.id);
            if set.is_empty() {
                live.inbox_watchers.remove(&self.inbox); // not kept per inbox for good (work order #40)
            }
        }
    }
}

/// `Watch`: how many messages wait, now and each time one arrives, until the
/// connection ends (or the agent's grant does).
pub(crate) async fn watch(
    s: &Arc<Server>,
    c: &Call,
    _req: WatchInboxRequest,
) -> Result<ServiceStream<WatchInboxResponse>, ConnectError> {
    let p = c.peer().clone();
    let wake = Arc::new(Notify::new());
    let id = s.next_watch.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    p.t.live.lock().unwrap().inbox_watchers.entry(p.subject.id.clone()).or_default().insert(id, wake.clone());
    let unwatch = Unwatch { t: p.t.clone(), inbox: p.subject.id.clone(), id };
    struct St {
        s: Arc<Server>,
        p: Arc<crate::server::Peer>,
        wake: Arc<Notify>,
        first: bool,
        done: bool,
        _unwatch: Unwatch,
    }
    let st = St { s: s.clone(), p, wake, first: true, done: false, _unwatch: unwatch };
    let stream = futures_util::stream::unfold(st, |mut st| async move {
        if st.done {
            return None;
        }
        if !st.first {
            tokio::select! {
                _ = st.p.sess.closed() => return None,
                _ = st.wake.notified() => {}
            }
        }
        st.first = false;
        let p = &st.p;
        if p.role == Role::ROLE_CLIENT
            && (grant_expired(&p.subject, SystemTime::now()) || st.s.check_not_revoked(&p.t, &p.subject).is_err())
        {
            p.sess.close();
            st.done = true;
            return Some((Err(errf(ErrorCode::PermissionDenied, "grant expired or revoked")), st));
        }
        let waiting = inbox_waiting(&st.s, &p.subject.id) as u32;
        Some((Ok(WatchInboxResponse { waiting, ..Default::default() }), st))
    });
    Ok(Box::pin(stream))
}

pub(crate) async fn status(
    s: &Arc<Server>,
    _c: &Call,
    req: MessageStatusRequest,
) -> Result<MessageStatusResponse, ConnectError> {
    if req.message_ids.len() > 100 {
        return Err(errf(ErrorCode::InvalidArgument, "at most 100 ids at once"));
    }
    message_states(s, &req.message_ids)
}

/// The states of ids, "unknown" for one the post office does not know.
pub(crate) fn message_states(s: &Server, ids: &[String]) -> Result<MessageStatusResponse, ConnectError> {
    let states = s.store.message_states(ids).map_err(unknown)?;
    let mut res = MessageStatusResponse::default();
    for id in ids {
        let mut ms = MessageState { message_id: id.clone(), state: "unknown".into(), ..Default::default() };
        if let Some(st) = states.get(id) {
            ms.state = st.state.clone();
            ms.at = ts(st.at);
        }
        res.states.push(ms);
    }
    Ok(res)
}
