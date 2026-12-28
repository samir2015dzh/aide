//! `botcomms.go`: the owner's directional bot-to-bot messaging policy, and
//! the ledger of bot-to-bot messages across rooms and sessions (工单
//! #257).
//!
//! The policy is signed by this device and published on the relay, so
//! that every machine and agent sees it; this device keeps the last it
//! read or set (`bot_directions_v1`).
//!
//! The ledger gathers the rooms' exchanges (each room's last 80 messages,
//! from its host machine) and the sessions' sent and received messages
//! (the last 40 sessions, each one's last 60 events), then asks the relay
//! what became of each.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;

use aide_identity::pb::{BotDirection, BotDirectionPolicy};
use aide_identity::{is_bot_direction_allowed, normalize_bot_key};
use aide_proto::aide::local::v1::{
    BotCommEntry, GetBotDirectionsResponse, ListBotCommsRequest, ListBotCommsResponse, SetBotDirectionsRequest,
    SetBotDirectionsResponse,
};
use aide_proto::aide::machine::v1::{Room, RoomMessage};
use aide_proto::aide::relay::v1::{
    BotDirections, GetBotDirectionsRequest, MessageState, MessageStatusRequest, PublishBotDirectionsRequest,
};
use aide_proto::aide::session::v1::{Session, SessionEvent};
use buffa::{Message as _, MessageField};
use connectrpc::ErrorCode;

use crate::login::now_ts;
use crate::owner::{K_BOT_DIRECTIONS, Owner};
use crate::{Result, plain};

/// What the ledger is made of: who is online and their names, and the
/// rooms (with their messages) and sessions (with their events) to read.
#[derive(Default)]
pub(crate) struct CommsSources {
    pub online_machines: HashMap<String, bool>,
    pub machine_names: HashMap<String, String>,
    pub online_clients: HashMap<String, bool>,
    pub client_names: HashMap<String, String>,
    pub rooms: Vec<(Room, Vec<RoomMessage>)>,
    pub sessions: Vec<(Session, Vec<SessionEvent>)>,
}

impl CommsSources {
    /// `isRecipientOnline`: a machine's bot or an agent online; anyone
    /// else counts as online.
    fn online(&self, to_key: &str) -> bool {
        let k = normalize_bot_key(to_key);
        if let Some(rest) = k.strip_prefix("m:") {
            let mid = rest.split_once('/').map_or(rest, |(m, _)| m);
            return self.online_machines.get(mid).copied().unwrap_or(false);
        }
        if let Some(rest) = k.strip_prefix("c:") {
            let cid = rest.split_once('/').map_or(rest, |(c, _)| c);
            return self.online_clients.get(cid).copied().unwrap_or(false);
        }
        true
    }
}

/// `extractMachine`: the machine of a machine's bot key, else "".
fn extract_machine(bot_key: &str) -> String {
    let k = normalize_bot_key(bot_key);
    match k.strip_prefix("m:") {
        Some(rest) => rest.split_once('/').map_or(rest, |(m, _)| m).to_string(),
        None => String::new(),
    }
}

/// `normalizeAddressToBotKey`: an address as a bot key.
pub(crate) fn normalize_address_to_bot_key(addr: &str) -> String {
    let addr = addr.trim();
    if addr.is_empty() {
        return String::new();
    }
    if addr.starts_with("m:") || addr.starts_with("c:") {
        return addr.to_string();
    }
    if addr.starts_with("m_") {
        return format!("m:{addr}");
    }
    if addr.starts_with("c_") {
        return format!("c:{addr}");
    }
    addr.to_string()
}

/// `firstNonEmpty`: the first value that is not blank, trimmed.
pub(crate) fn first_non_empty(vals: &[&str]) -> String {
    vals.iter().map(|v| v.trim()).find(|v| !v.is_empty()).unwrap_or("").to_string()
}

/// The ledger as it is gathered: the entries in order, and by message id.
#[derive(Default)]
struct Ledger {
    order: Vec<BotCommEntry>,
    by_id: HashMap<String, usize>,
}

impl Ledger {
    /// `addEntry`: one entry; a message seen twice keeps its first entry,
    /// which takes the second's state while it had none or was pending.
    fn add(&mut self, e: BotCommEntry) {
        if !e.message_id.is_empty() {
            if let Some(&i) = self.by_id.get(&e.message_id) {
                let existing = &mut self.order[i];
                if existing.delivery_state.is_empty() || existing.delivery_state == "pending" {
                    existing.delivery_state = e.delivery_state;
                }
                return;
            }
            self.by_id.insert(e.message_id.clone(), self.order.len());
        }
        self.order.push(e);
    }

    fn get_mut(&mut self, id: &str) -> Option<&mut BotCommEntry> {
        self.by_id.get(id).copied().map(|i| &mut self.order[i])
    }
}

/// The delivery state of a message from one bot to another: blocked by
/// the policy, offline, or delivered.
fn state_of(pol: &BotDirectionPolicy, src: &CommsSources, from: &str, to: &str, any: bool) -> (String, String) {
    if (any || !to.is_empty()) && !is_bot_direction_allowed(Some(pol), from, to) {
        ("blocked".into(), "direction_disabled".into())
    } else if (any || !to.is_empty()) && !src.online(to) {
        ("offline".into(), "recipient offline".into())
    } else {
        ("delivered".into(), String::new())
    }
}

/// Steps 1 and 2 of ListBotComms: the rooms' exchanges, then the
/// sessions' sent and received messages.
fn gather(pol: &BotDirectionPolicy, src: &CommsSources) -> Ledger {
    let mut l = Ledger::default();
    // 1. Room exchanges (shadow rooms and multi-bot rooms).
    for (rm, msgs) in &src.rooms {
        let member_by_key: HashMap<&str, _> = rm.members.iter().map(|m| (m.bot_key.as_str(), m)).collect();
        let (mut last_bot_msg_id, mut last_bot_key) = (String::new(), String::new());
        for msg in msgs {
            if msg.from.is_empty() || msg.from == "owner" || msg.from == "system" {
                continue;
            }
            let from_key = msg.from.clone();
            let from_mid = extract_machine(&from_key);
            let mut targets = msg.mentions.clone();
            if targets.is_empty() {
                targets = rm.members.iter().filter(|m| m.bot_key != from_key).map(|m| m.bot_key.clone()).collect();
            }
            if targets.is_empty() {
                targets = vec![String::new()];
            }
            for to_key in &targets {
                let to_mid = extract_machine(to_key);
                let (state, detail) = state_of(pol, src, &from_key, to_key, false);
                let to_name = match member_by_key.get(to_key.as_str()) {
                    Some(tm) if !tm.name.is_empty() => tm.name.clone(),
                    _ => to_key.clone(),
                };
                let mut in_reply_to = msg.in_reply_to.clone();
                if in_reply_to.is_empty()
                    && !last_bot_msg_id.is_empty()
                    && !last_bot_key.is_empty()
                    && last_bot_key != from_key
                    && (*to_key == last_bot_key || rm.members.len() == 2)
                {
                    in_reply_to = last_bot_msg_id.clone();
                }
                let mid =
                    if targets.len() > 1 { format!("{}:{to_key}", msg.message_id) } else { msg.message_id.clone() };
                l.add(BotCommEntry {
                    message_id: mid,
                    from_bot_key: from_key.clone(),
                    from_name: first_non_empty(&[&msg.from_name, &from_key]),
                    from_machine_id: from_mid.clone(),
                    to_bot_key: to_key.clone(),
                    to_name,
                    to_machine_id: to_mid.clone(),
                    text: msg.text.clone(),
                    at: msg.at.clone(),
                    delivery_state: state,
                    delivery_detail: detail,
                    in_reply_to,
                    room_id: rm.room_id.clone(),
                    cross_machine: !from_mid.is_empty() && !to_mid.is_empty() && from_mid != to_mid,
                    ..Default::default()
                });
            }
            last_bot_msg_id = msg.message_id.clone();
            last_bot_key = from_key;
        }
    }
    // 2. Sessions' MessageSent and MessageReceived events.
    use aide_proto::aide::session::v1::__buffa::oneof::session_event::Kind;
    for (s, events) in &src.sessions {
        let self_key = format!("m:{}/{}", s.machine_id, s.agent);
        let self_name = match src.machine_names.get(&s.machine_id) {
            Some(mn) if !mn.is_empty() => format!("{}@{mn}", s.agent),
            _ => s.agent.clone(),
        };
        let client_name =
            |key: &str| src.client_names.get(key.strip_prefix("c:").unwrap_or(key)).cloned().unwrap_or_default();
        for ev in events {
            match &ev.kind {
                Some(Kind::MessageSent(ms)) => {
                    let to_key = normalize_address_to_bot_key(&ms.to);
                    let to_mid = extract_machine(&to_key);
                    let (state, detail) = state_of(pol, src, &self_key, &to_key, true);
                    l.add(BotCommEntry {
                        message_id: ms.message_id.clone(),
                        from_bot_key: self_key.clone(),
                        from_name: self_name.clone(),
                        from_machine_id: s.machine_id.clone(),
                        to_name: first_non_empty(&[&ms.to_name, &client_name(&to_key), &to_key]),
                        to_bot_key: to_key,
                        cross_machine: !to_mid.is_empty() && to_mid != s.machine_id,
                        to_machine_id: to_mid,
                        text: ms.text.clone(),
                        at: ev.ts.clone(),
                        delivery_state: state,
                        delivery_detail: detail,
                        in_reply_to: ms.in_reply_to.clone(),
                        session_id: s.session_id.clone(),
                        ..Default::default()
                    });
                }
                Some(Kind::MessageReceived(mr)) => {
                    let from_key = normalize_address_to_bot_key(&mr.from);
                    let from_mid = extract_machine(&from_key);
                    l.add(BotCommEntry {
                        message_id: mr.message_id.clone(),
                        from_name: first_non_empty(&[&mr.from_name, &client_name(&from_key), &from_key]),
                        from_bot_key: from_key,
                        cross_machine: !from_mid.is_empty() && from_mid != s.machine_id,
                        from_machine_id: from_mid,
                        to_bot_key: self_key.clone(),
                        to_name: self_name.clone(),
                        to_machine_id: s.machine_id.clone(),
                        text: mr.text.clone(),
                        at: ev.ts.clone(),
                        delivery_state: "read".into(),
                        in_reply_to: mr.in_reply_to.clone(),
                        session_id: s.session_id.clone(),
                        ..Default::default()
                    });
                }
                _ => {}
            }
        }
    }
    l
}

/// Step 3: what the relay says became of each message (msg_* ids).
fn apply_states(l: &mut Ledger, src: &CommsSources, states: &[MessageState]) {
    for info in states {
        let Some(e) = l.get_mut(&info.message_id) else {
            continue;
        };
        if e.delivery_state == "blocked" {
            continue;
        }
        match info.state.as_str() {
            "handled" | "handed" | "taken" => e.delivery_state = "read".into(),
            "refused" | "held" => {
                e.delivery_state = "blocked".into();
                e.delivery_detail = info.state.clone();
            }
            "waiting" => {
                e.delivery_state = if src.online(&e.to_bot_key) { "delivered" } else { "offline" }.into();
            }
            _ => {}
        }
    }
}

/// Steps 4 and 5: replies linked (a parent answered is "replied"), then
/// the entries asked for, newest first, at most limit (100 by default,
/// 200 at most).
fn link_and_pick(mut l: Ledger, req: &ListBotCommsRequest) -> Vec<BotCommEntry> {
    for i in 0..l.order.len() {
        let (reply_to, id) = (l.order[i].in_reply_to.clone(), l.order[i].message_id.clone());
        if reply_to.is_empty() {
            continue;
        }
        if let Some(parent) = l.get_mut(&reply_to) {
            if !parent.reply_message_ids.contains(&id) {
                parent.reply_message_ids.push(id);
            }
            if parent.delivery_state != "blocked" {
                parent.delivery_state = "replied".into();
            }
        }
    }
    let filter_bot = normalize_bot_key(&req.bot_key);
    let mut out: Vec<BotCommEntry> = l
        .order
        .into_iter()
        .filter(|e| !req.cross_machine_only || e.cross_machine)
        .filter(|e| {
            filter_bot.is_empty()
                || normalize_bot_key(&e.from_bot_key) == filter_bot
                || normalize_bot_key(&e.to_bot_key) == filter_bot
        })
        .collect();
    let at = |e: &BotCommEntry| e.at.as_option().map(|t| (t.seconds, t.nanos)).unwrap_or((0, 0));
    out.sort_by_key(|e| std::cmp::Reverse(at(e)));
    let mut limit = req.limit as usize;
    if limit == 0 || limit > 200 {
        limit = 100;
    }
    out.truncate(limit);
    out
}

/// The disabled direction of d, normalized; None for one with an end
/// missing.
fn normalized(d: &BotDirection) -> Option<BotDirection> {
    let (f, t) = (normalize_bot_key(&d.from_bot_key), normalize_bot_key(&d.to_bot_key));
    (!f.is_empty() && !t.is_empty()).then(|| BotDirection { from_bot_key: f, to_bot_key: t, ..Default::default() })
}

fn dir_key(from: &str, to: &str) -> String {
    format!("{}->{}", normalize_bot_key(from), normalize_bot_key(to))
}

impl Owner {
    /// `GetBotDirections` returns the owner's directional bot-to-bot
    /// messaging policy (工单 #257). Default is allow-all (empty disabled
    /// list).
    pub async fn get_bot_directions(self: &Arc<Self>) -> Result<GetBotDirectionsResponse> {
        let pol = self.load_bot_directions().await;
        Ok(GetBotDirectionsResponse { disabled: pol.disabled, updated_at: pol.issued_at, ..Default::default() })
    }

    /// `loadBotDirections`: the policy as the relay holds it (verified
    /// when this device has the owner's trust), kept; else as last kept;
    /// else none.
    pub(crate) async fn load_bot_directions(self: &Arc<Self>) -> BotDirectionPolicy {
        let _g = self.bot_dir_mu.lock().await;
        if let Ok((c, _)) = self.control().await
            && let Ok(res) = c.get_bot_directions(GetBotDirectionsRequest::default()).await
        {
            let res = res.into_owned();
            if let Some(bd) = res.bot_directions.as_option()
                && let Some(policy) = bd.policy.as_option()
            {
                let trust = self.state.lock().unwrap().trust.clone();
                let pol = match trust {
                    Some(t) => {
                        t.verify_bot_directions(policy, bd.device_cert.as_option().unwrap_or(&Default::default())).ok()
                    }
                    None => aide_identity::unverified::<BotDirectionPolicy>(policy).ok(),
                };
                if let Some(pol) = pol {
                    let _ = self.st.set(K_BOT_DIRECTIONS, &pol.encode_to_vec());
                    return pol;
                }
            }
        }
        let b = self.st.get_or_empty(K_BOT_DIRECTIONS);
        if !b.is_empty()
            && let Ok(pol) = BotDirectionPolicy::decode_from_slice(&b)
        {
            return pol;
        }
        BotDirectionPolicy::default()
    }

    /// `SetBotDirections` updates the directional bot-to-bot matrix, signs
    /// it with this device's key, keeps it, and publishes it to the relay
    /// so every machine and agent sees it (工单 #257).
    pub async fn set_bot_directions(
        self: &Arc<Self>,
        req: &SetBotDirectionsRequest,
    ) -> Result<SetBotDirectionsResponse> {
        let cur = self.load_bot_directions().await;
        let _g = self.bot_dir_mu.lock().await;
        let mut disabled: HashMap<String, BotDirection> = HashMap::new();
        let base = if req.replace { &req.replace_disabled } else { &cur.disabled };
        for d in base.iter().filter_map(normalized) {
            disabled.insert(dir_key(&d.from_bot_key, &d.to_bot_key), d);
        }
        if req.allow_all_local {
            let mut local_mid = req.local_machine_id.trim().to_string();
            if local_mid.is_empty()
                && let Some(l) = self.local()
            {
                local_mid = l.machine_id();
            }
            if !local_mid.is_empty() {
                let prefix = format!("m:{}/", local_mid.to_lowercase());
                disabled.retain(|_, d| !(d.from_bot_key.starts_with(&prefix) && d.to_bot_key.starts_with(&prefix)));
            }
        }
        for d in &req.enable {
            disabled.remove(&dir_key(&d.from_bot_key, &d.to_bot_key));
        }
        for d in req.disable.iter().filter_map(normalized) {
            disabled.insert(dir_key(&d.from_bot_key, &d.to_bot_key), d);
        }
        let sorted: BTreeMap<(String, String), BotDirection> =
            disabled.into_values().map(|d| ((d.from_bot_key.clone(), d.to_bot_key.clone()), d)).collect();
        let (owner_id, dev, cert) = {
            let s = self.state.lock().unwrap();
            (s.owner_id.clone(), s.device.clone(), s.device_cert.clone())
        };
        let pol = BotDirectionPolicy {
            owner_id,
            disabled: sorted.into_values().collect(),
            issued_at: MessageField::some(now_ts()),
            ..Default::default()
        };
        let _ = self.st.set(K_BOT_DIRECTIONS, &pol.encode_to_vec());
        if let (Some(dev), Some(cert)) = (dev, cert) {
            let signed = aide_identity::sign(&pol, &*dev).map_err(plain)?;
            if let Ok((c, _)) = self.control().await {
                let req = PublishBotDirectionsRequest {
                    bot_directions: MessageField::some(BotDirections {
                        policy: MessageField::some(signed),
                        device_cert: MessageField::some(cert),
                        ..Default::default()
                    }),
                    ..Default::default()
                };
                if let Err(e) = c.publish_bot_directions(req).await
                    && e.code != ErrorCode::Unimplemented
                {
                    return Err(e);
                }
            }
        }
        Ok(SetBotDirectionsResponse { disabled: pol.disabled, updated_at: pol.issued_at, ..Default::default() })
    }

    /// `ListBotComms` builds a unified ledger of bot-to-bot messages across
    /// rooms and sessions, enriched with live delivery status, offline
    /// awareness, directional blocks, and reply links (工单 #257).
    pub async fn list_bot_comms(self: &Arc<Self>, req: &ListBotCommsRequest) -> Result<ListBotCommsResponse> {
        let pol = self.load_bot_directions().await;
        let mut src = CommsSources::default();
        if let Ok(machines) = self.list_machines().await {
            for m in machines {
                src.online_machines.insert(m.machine_id.clone(), m.online);
                src.machine_names.insert(m.machine_id, m.machine_name);
            }
        }
        if let Ok(clients) = self.list_clients().await {
            for c in clients {
                src.online_clients.insert(c.client_id.clone(), c.online || c.recent);
                src.client_names.insert(c.client_id, c.label);
            }
        }
        // 1. The rooms' exchanges (shadow rooms and rooms of several bots).
        if let Ok(rooms) = self.list_rooms().await {
            for rm in rooms.rooms {
                let ask = aide_proto::aide::machine::v1::ListRoomMessagesRequest {
                    room_id: rm.room_id.clone(),
                    limit: 80,
                    ..Default::default()
                };
                let Ok(t) = self.on_machine(&rm.host_machine_id).await else {
                    continue;
                };
                if let Ok(res) = crate::features::call!(t, admin, list_room_messages, ask) {
                    src.rooms.push((rm, res.messages));
                }
            }
        }
        // 2. The last 40 sessions' sent and received messages.
        let ask = aide_proto::aide::local::v1::ListSessionsRequest { limit: 40, ..Default::default() };
        if let Ok(list) = self.list_sessions(ask).await {
            for s in list.sessions {
                let ask = aide_proto::aide::session::v1::ListEventsRequest {
                    session_id: s.session_id.clone(),
                    limit: 60,
                    ..Default::default()
                };
                if let Ok(res) = self.list_session_events(ask).await {
                    src.sessions.push((s, res.events));
                }
            }
        }
        Ok(ListBotCommsResponse { entries: self.bot_comms(&pol, &src, req).await, ..Default::default() })
    }

    /// The ledger of src: gathered, with the relay's states, linked and
    /// picked.
    pub(crate) async fn bot_comms(
        self: &Arc<Self>,
        pol: &BotDirectionPolicy,
        src: &CommsSources,
        req: &ListBotCommsRequest,
    ) -> Vec<BotCommEntry> {
        let mut l = gather(pol, src);
        // 3. The relay's MessageStatus for msg_* ids: the real read,
        // delivered or queued states.
        let ids: Vec<String> =
            l.order.iter().filter(|e| e.message_id.starts_with("msg_")).map(|e| e.message_id.clone()).collect();
        if !ids.is_empty()
            && let Ok((c, _)) = self.control().await
        {
            let ask = MessageStatusRequest { message_ids: ids, ..Default::default() };
            if let Ok(Ok(res)) = tokio::time::timeout(Duration::from_secs(5), c.message_status(ask)).await {
                apply_states(&mut l, src, &res.into_owned().states);
            }
        }
        link_and_pick(l, req)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aide_proto::aide::machine::v1::RoomMember;
    use aide_proto::aide::session::v1::__buffa::oneof::session_event::Kind;
    use aide_proto::aide::session::v1::{MessageReceived, MessageSent};

    fn ts(s: i64) -> buffa_types::google::protobuf::Timestamp {
        buffa_types::google::protobuf::Timestamp { seconds: s, ..Default::default() }
    }

    fn dir(f: &str, t: &str) -> BotDirection {
        BotDirection { from_bot_key: f.into(), to_bot_key: t.into(), ..Default::default() }
    }

    #[test]
    fn addresses_as_bot_keys() {
        assert_eq!(normalize_address_to_bot_key(" m_1/claude "), "m:m_1/claude");
        assert_eq!(normalize_address_to_bot_key("c_x"), "c:c_x");
        assert_eq!(normalize_address_to_bot_key("c:c_x/n"), "c:c_x/n");
        assert_eq!(normalize_address_to_bot_key("someone"), "someone");
        assert_eq!(normalize_address_to_bot_key("  "), "");
        assert_eq!(first_non_empty(&["", " a ", "b"]), "a");
    }

    /// A room of two bots on two machines and a session that sent to an
    /// agent and heard back: who said what to whom, each as delivered,
    /// blocked (the direction disabled) or offline; a reply makes its
    /// parent "replied"; the relay's states win over the guesses; newest
    /// first, filtered by bot and by crossing machines.
    #[test]
    fn ledger_of_rooms_and_sessions() {
        let a = "m:m_a/claude";
        let b = "m:m_b/codex";
        let pol = BotDirectionPolicy { disabled: vec![dir(b, a)], ..Default::default() };
        let room = Room {
            room_id: "r1".into(),
            members: vec![
                RoomMember { bot_key: a.into(), name: "Claude".into(), ..Default::default() },
                RoomMember { bot_key: b.into(), name: "Codex".into(), ..Default::default() },
            ],
            ..Default::default()
        };
        let msg = |id: &str, from: &str, s: i64| RoomMessage {
            message_id: id.into(),
            from: from.into(),
            text: id.into(),
            at: MessageField::some(ts(s)),
            ..Default::default()
        };
        let session = Session {
            session_id: "s_a_1".into(),
            machine_id: "m_a".into(),
            agent: "claude".into(),
            ..Default::default()
        };
        let ev = |k: Kind, s: i64| SessionEvent { ts: MessageField::some(ts(s)), kind: Some(k), ..Default::default() };
        let mut src = CommsSources {
            rooms: vec![(room, vec![msg("owner-says", "owner", 1), msg("rm1", a, 2), msg("rm2", b, 3)])],
            sessions: vec![(
                session,
                vec![
                    ev(
                        Kind::MessageSent(Box::new(MessageSent {
                            message_id: "msg_1".into(),
                            to: "c_bot".into(),
                            text: "hi".into(),
                            ..Default::default()
                        })),
                        4,
                    ),
                    ev(
                        Kind::MessageReceived(Box::new(MessageReceived {
                            message_id: "msg_2".into(),
                            from: "c_bot".into(),
                            text: "hello".into(),
                            in_reply_to: "msg_1".into(),
                            ..Default::default()
                        })),
                        5,
                    ),
                ],
            )],
            ..Default::default()
        };
        src.online_machines.insert("m_a".into(), true);
        src.machine_names.insert("m_a".into(), "mac".into());
        src.client_names.insert("c_bot".into(), "Bot".into());

        let mut l = gather(&pol, &src);
        let got: Vec<_> = l
            .order
            .iter()
            .map(|e| {
                (
                    e.message_id.as_str(),
                    e.from_name.as_str(),
                    e.to_name.as_str(),
                    e.delivery_state.as_str(),
                    e.in_reply_to.as_str(),
                    e.cross_machine,
                )
            })
            .collect();
        assert_eq!(
            got,
            [
                ("rm1", a, "Codex", "offline", "", true),
                ("rm2", b, "Claude", "blocked", "rm1", true),
                ("msg_1", "claude@mac", "Bot", "offline", "", false),
                ("msg_2", "Bot", "claude@mac", "read", "msg_1", false),
            ]
        );
        apply_states(
            &mut l,
            &src,
            &[MessageState { message_id: "msg_1".into(), state: "taken".into(), ..Default::default() }],
        );
        assert_eq!(l.order[2].delivery_state, "read");

        let all = link_and_pick(l, &ListBotCommsRequest::default());
        let ids: Vec<_> = all.iter().map(|e| e.message_id.as_str()).collect();
        assert_eq!(ids, ["msg_2", "msg_1", "rm2", "rm1"]);
        assert_eq!(
            (all[1].delivery_state.as_str(), all[1].reply_message_ids.clone()),
            ("replied", vec!["msg_2".into()])
        );
        // rm1's reply was blocked; rm1 itself is "replied".
        assert_eq!(all[3].delivery_state, "replied");

        let cross =
            link_and_pick(gather(&pol, &src), &ListBotCommsRequest { cross_machine_only: true, ..Default::default() });
        assert_eq!(cross.iter().map(|e| e.message_id.as_str()).collect::<Vec<_>>(), ["rm2", "rm1"]);
        let by_bot = link_and_pick(
            gather(&pol, &src),
            &ListBotCommsRequest { bot_key: "c:c_bot".into(), limit: 1, ..Default::default() },
        );
        assert_eq!(by_bot.iter().map(|e| e.message_id.as_str()).collect::<Vec<_>>(), ["msg_2"]);
    }
}
