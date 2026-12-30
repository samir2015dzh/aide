//! The post office over the wire: an agent and a machine register their
//! inboxes, a device publishes the cards, the boundary and the bot
//! directions, and a sealed message is sent, watched for, fetched, taken and
//! acknowledged; every refusal word for word, and what is kept as Go's relay
//! kept it (golden/go-relay.db.gz: the same calls, made to Go's).

mod common;

use std::path::Path;
use std::time::{Duration, SystemTime};

use aide_identity::pb::*;
use aide_identity::{SoftwareKey, Trust, new_inbox_key, open_message, seal_message, sign, sign_registration};
use aide_proto::aide::inbox::v1::Message as Letter;
use aide_proto::aide::relay::v1::*;
use buffa::Message;
use buffa_types::google::protobuf::Timestamp;
use common::*;

fn id(n: usize) -> String {
    format!("msg_{n:026}")
}

/// What a relay kept, without times and sealed bodies.
fn kept(dir: &Path, machine: &str, agent: &str) -> Vec<String> {
    let db = rusqlite::Connection::open(dir.join("relay.db")).unwrap();
    let mut out = Vec::new();
    for q in [
        "SELECT json_array('message', id, inbox, state, ring, sender, room, sealed IS NULL, expires_at - received_at)
         FROM messages ORDER BY id",
        "SELECT 'registration ' || inbox FROM inbox_registrations ORDER BY inbox",
        "SELECT 'card ' || client_id FROM contact_cards",
        "SELECT 'boundary ' || id FROM boundary_policy",
        "SELECT 'meta ' || key FROM meta WHERE key = 'bot_directions'",
    ] {
        let mut st = db.prepare(q).unwrap();
        out.extend(st.query_map([], |r| r.get::<_, String>(0)).unwrap().map(Result::unwrap));
    }
    out.iter().map(|l| l.replace(machine, "MACHINE").replace(agent, "AGENT")).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn post_office() {
    let r = Relay::new().await;
    let (device, machine) = (r.set_up().await, r.log_in(JoinKind::JOIN_KIND_MACHINE, "box").await);
    let agent = r.log_in(JoinKind::JOIN_KIND_AGENT, "").await;
    let (owner_id, chain) = (device.answer.owner_id.clone(), device.creds.root_chain.clone());
    let (mid, cid) = (machine.id(), agent.id());
    let trust = Trust::new(owner_id.as_str());
    trust.accept_root_chain(&chain).unwrap();
    let now = SystemTime::now();
    let (minute, hour) = (Duration::from_secs(60), Duration::from_secs(3600));

    // A policy an hour ahead, kept with a device cert that no longer
    // verifies (工单 #297 条目 13): its time stands all the same.
    let directions = |at: SystemTime, disabled: &[(&str, &str)]| {
        let disabled = disabled.iter().map(|(from, to)| BotDirection {
            from_bot_key: from.to_string(),
            to_bot_key: to.to_string(),
            ..Default::default()
        });
        let p = BotDirectionPolicy {
            owner_id: owner_id.clone(),
            issued_at: Timestamp::from(at).into(),
            disabled: disabled.collect(),
            ..Default::default()
        };
        let policy = sign(&p, &device.key).unwrap().into();
        BotDirections { policy, device_cert: device.answer.credential.clone(), ..Default::default() }
    };
    let seeded = BotDirections { device_cert: Signed::default().into(), ..directions(now + hour, &[]) };
    let db = rusqlite::Connection::open(r.dir.path().join("relay.db")).unwrap();
    db.execute("INSERT INTO meta (key, value) VALUES ('bot_directions', ?)", [seeded.encode_to_vec()]).unwrap();

    let (dc, mc, cc) = (device.dial().await, machine.dial().await, agent.dial().await);
    let o = owner(&dc).await;
    let ((h, cfg), (h2, cfg2)) = (control(&mc).await, control(&cc).await);
    let (mbox, cbox) = (MessageServiceClient::new(h, cfg), MessageServiceClient::new(h2, cfg2));

    // The inboxes register themselves.
    let (mpriv, mpub) = new_inbox_key();
    let (_, cpub) = new_inbox_key();
    let reg = |k: &SoftwareKey, inbox: &str, key: &[u8], takes: &str| RegisterInboxRequest {
        registration: sign_registration(k, &owner_id, inbox, key, takes).unwrap().into(),
        ..Default::default()
    };
    mbox.register(reg(&machine.key, &mid, &mpub, "session")).await.unwrap();
    cbox.register(reg(&agent.key, &cid, &cpub, "poll")).await.unwrap();
    let itself = "invalid_argument: an inbox registers itself, with a 32-byte key";
    for (req, want) in [
        (reg(&agent.key, &mid, &cpub, "poll"), itself),
        (reg(&agent.key, &cid, &cpub, "a-takes-longer-than-16"), itself),
        (
            reg(&machine.key, &cid, &cpub, "poll"),
            "invalid_argument: inbox registration: bad signature: signer key mismatch",
        ),
    ] {
        assert_eq!(says(cbox.register(req).await), want);
    }

    // The device publishes the agent's card, the boundary and the bot
    // directions.
    let publish_card = async |name: &str, kind: &str, k: &SoftwareKey| {
        let card = ContactCard {
            owner_id: owner_id.clone(),
            client_id: cid.clone(),
            client_public_key: spki(&agent.key),
            name: name.into(),
            kind: kind.into(),
            issued_at: Timestamp::from(now).into(),
            ..Default::default()
        };
        let cards = vec![sign(&card, k).unwrap()];
        says(o.publish_cards(PublishCardsRequest { cards, ..Default::default() }).await)
    };
    assert_eq!(publish_card("bot", "x", &device.key).await, "invalid_argument: bad card");
    assert_eq!(
        publish_card("bot", "cli", &agent.key).await,
        "invalid_argument: card: bad signature: signer key mismatch"
    );
    assert_eq!(publish_card("周报 bot", "cli", &device.key).await, "ok");
    let publish_boundary = async |at: SystemTime, pattern: &str| {
        let rule = BoundaryRule { category: "secrets".into(), patterns: vec![pattern.into()], ..Default::default() };
        let p = BoundaryPolicy {
            owner_id: owner_id.clone(),
            issued_at: Timestamp::from(at).into(),
            rules: vec![rule],
            ..Default::default()
        };
        let policy = sign(&p, &device.key).unwrap().into();
        let boundary = Boundary { policy, device_cert: device.answer.credential.clone(), ..Default::default() };
        let req = PublishBoundaryPolicyRequest { boundary: boundary.into(), ..Default::default() };
        says(o.publish_boundary_policy(req).await)
    };
    assert_eq!(publish_boundary(now, r"(?i)\bpassword\b").await, "ok");
    assert_eq!(publish_boundary(now - hour, "x").await, "failed_precondition: a newer information boundary is kept");
    assert_eq!(
        publish_boundary(now + hour, "a**").await,
        "invalid_argument: information boundary: rule \"secrets\": error parsing regexp: invalid nested repetition operator: `**`"
    );
    let kept_directions = async || {
        let r = o.get_bot_directions(GetBotDirectionsRequest::default()).await.unwrap().into_owned();
        r.bot_directions.into_option().unwrap()
    };
    assert_eq!(kept_directions().await, seeded);
    let publish = async |b: BotDirections| {
        let req = PublishBotDirectionsRequest { bot_directions: b.into(), ..Default::default() };
        says(o.publish_bot_directions(req).await)
    };
    let newer = "failed_precondition: a newer bot directions policy is kept";
    assert_eq!(publish(directions(now, &[("c_a", "c_b")])).await, newer);
    let to = format!("m:{mid}/codex");
    let published = directions(now + 2 * hour, &[(cid.as_str(), to.as_str())]);
    assert_eq!(publish(published.clone()).await, "ok");
    assert_eq!(publish(directions(now + 90 * minute, &[("c_a", "c_b")])).await, newer);
    assert_eq!(publish(directions(now, &[("c_a", " ")])).await, "invalid_argument: bot directions: empty bot key");
    assert_eq!(kept_directions().await, published);

    // The agent's contacts: itself and the machine, as the owner signed
    // them, with the boundary and the bot directions.
    let cs = cbox.contacts(ContactsRequest::default()).await.unwrap().into_owned();
    assert_eq!(cs.root_chain, chain);
    assert_eq!(cs.bot_directions.into_option(), Some(published));
    trust.verify_boundary(&cs.boundary.policy, &cs.boundary.device_cert).unwrap();
    let mut seen: Vec<_> = cs.contacts.iter().map(|c| trust.verify_contact(c).unwrap()).collect();
    seen.sort_by(|a, b| a.inbox.cmp(&b.inbox)); // c_, m_
    let told: Vec<_> = seen
        .iter()
        .map(|c| [&c.inbox, &c.name, &c.kind, &c.takes_messages].map(|s| s.to_string()).join("|") + "|" + &c.tier)
        .collect();
    assert_eq!(told, [format!("{cid}|周报 bot|cli|poll|pull"), format!("{mid}||machine|session|push")]);
    let mut presence: Vec<_> = cs.presence.into_iter().map(|p| (p.inbox, p.online)).collect();
    presence.sort();
    assert_eq!(presence, [(cid.clone(), true), (mid.clone(), true)]);

    // The machine watches its inbox while the agent sends it a message
    // sealed to it.
    let mut watch = mbox.watch(WatchInboxRequest::default()).await.unwrap();
    let mut waiting = async || {
        let next = tokio::time::timeout(Duration::from_secs(10), watch.message()).await.expect("a new count");
        next.unwrap().expect("the watch ended").to_owned_message().waiting
    };
    assert_eq!(waiting().await, 0);
    let body = Letter { message_id: id(1), subject: "周报".into(), text: "hello".into(), ..Default::default() };
    let sealed = seal_message(&seen[1].inbox_key, &mid, &id(1), &body).unwrap();
    let to_machine =
        |n| SealedMessage { inbox: mid.clone(), message_id: id(n), sealed: sealed.clone(), ..Default::default() };
    let send =
        async |m: SealedMessage| says(cbox.send(SendSealedRequest { message: m.into(), ..Default::default() }).await);
    let first = SealedMessage { ring: Some("Claude Code".into()), room: "room_abc".into(), ..to_machine(1) };
    assert_eq!(send(first.clone()).await, "ok");
    assert_eq!(waiting().await, 1);
    assert_eq!(send(first).await, "ok", "again: kept once");
    let has = "invalid_argument: a message has an id (msg_ and a ULID) and a sealed body";
    for (m, want) in [
        (SealedMessage { message_id: "msg_X".into(), ..to_machine(2) }, has),
        (SealedMessage { sealed: vec![], ..to_machine(2) }, has),
        (SealedMessage { sealed: vec![0; (256 << 10) + 1], ..to_machine(2) }, "invalid_argument: message too large"),
        (
            SealedMessage { ring: Some("x".repeat(201)), ..to_machine(2) },
            "invalid_argument: a doorbell's name is short",
        ),
        (SealedMessage { inbox: "m_nobody".into(), ..to_machine(2) }, "not_found: no such inbox: m_nobody"),
        (SealedMessage { ring: Some("!!!".into()), ..to_machine(2) }, "invalid_argument: invalid doorbell name"),
    ] {
        assert_eq!(send(m).await, want);
    }
    let back = SealedMessage { inbox: cid.clone(), ..to_machine(1) };
    assert_eq!(
        says(mbox.send(SendSealedRequest { message: back.into(), ..Default::default() }).await),
        "already_exists: conflict: another sender's message has this id"
    );
    // Two more, for no room ("room-x" is no room's id).
    for (n, room) in [(2, ""), (3, "room-x")] {
        assert_eq!(send(SealedMessage { room: room.into(), ..to_machine(n) }).await, "ok");
        assert_eq!(waiting().await, n as u32);
    }
    let req = RoomWaitingRequest { inbox: mid.clone(), ..Default::default() };
    let rooms = o.room_waiting(req).await.unwrap().into_owned().rooms;
    assert_eq!((rooms.len(), rooms[0].room_id.as_str(), rooms[0].messages), (1, "room_abc", 1));
    assert!(rooms[0].since.is_set());

    // The machine fetches: a peek leaves them waiting; a page of two takes
    // them, and says there is more.
    let fetch = async |limit: u32, skip: u32, peek: bool| {
        let req = FetchMessagesRequest { limit, skip, peek, ..Default::default() };
        let f = mbox.fetch(req).await.unwrap().into_owned();
        (f.messages.iter().map(|m| m.message_id.clone()).collect::<Vec<_>>(), f.more, f.messages)
    };
    let states = async |ids: &[usize]| {
        let req = MessageStatusRequest { message_ids: ids.iter().map(|n| id(*n)).collect(), ..Default::default() };
        let states = cbox.status(req).await?.into_owned().states;
        assert!(states.iter().map(|s| &s.message_id).eq(ids.iter().map(|n| id(*n)).collect::<Vec<_>>().iter()));
        assert!(states.iter().all(|s| s.at.is_set() == (s.state != "unknown")), "{states:?}");
        Ok::<_, connectrpc::ConnectError>(states.into_iter().map(|s| s.state).collect::<Vec<_>>().join(" "))
    };
    let (ids, more, _) = fetch(0, 1, true).await;
    assert_eq!((ids, more), (vec![id(2), id(3)], false));
    assert_eq!(states(&[1, 9]).await.unwrap(), "waiting unknown");
    let (ids, more, got) = fetch(2, 0, false).await;
    assert_eq!((ids, more), (vec![id(1), id(2)], true));
    assert_eq!((&got[0].inbox, &got[0].sender, got[0].received_at.is_set()), (&mid, &cid, true));
    assert_eq!(open_message::<Letter>(&mpriv, &mid, &id(1), &got[0].sealed).unwrap(), body);
    let take = async |message_ids| says(mbox.take(TakeMessagesRequest { message_ids, ..Default::default() }).await);
    assert_eq!(take(vec![id(3)]).await, "ok");
    assert_eq!(states(&[1, 2, 3]).await.unwrap(), "taken taken taken");
    assert_eq!(fetch(0, 0, false).await.0.len(), 3, "taken ones wait still");

    // Acknowledged: gone, their states kept.
    let ack = async |acks: &[(usize, &str)]| {
        let acks = acks.iter().map(|(n, outcome)| MessageAck {
            message_id: id(*n),
            outcome: outcome.to_string(),
            ..Default::default()
        });
        says(mbox.ack(AckMessagesRequest { acks: acks.collect(), ..Default::default() }).await)
    };
    assert_eq!(ack(&[(1, "read")]).await, "invalid_argument: an outcome is handed, handled, held, refused or expired");
    assert_eq!(ack(&[(1, "handled"), (1, "held")]).await, "invalid_argument: duplicate message id in ack batch");
    assert_eq!(ack(&[(1, "handled"), (2, "held"), (3, "handed")]).await, "ok");
    assert_eq!(states(&[1, 2, 3]).await.unwrap(), "handled held handed");
    assert_eq!(ack(&[(2, "refused")]).await, "ok", "a held one's end");
    assert_eq!(fetch(0, 0, false).await.0.len(), 0);
    let many: Vec<_> = (100..201).collect();
    assert_eq!(says(states(&many).await), "invalid_argument: at most 100 ids at once");
    assert_eq!(take(vec![String::new(); 1001]).await, "invalid_argument: too many ids at once");
    // The owner's ledger.
    let req = MessageStatusRequest { message_ids: vec![id(2), id(9)], ..Default::default() };
    let ledger = o.message_status(req).await.unwrap().into_owned().states;
    let ledger: Vec<_> = ledger.iter().map(|s| (s.state.as_str(), s.at.is_set())).collect();
    assert_eq!(ledger, [("refused", true), ("unknown", false)]);

    // From one inbox to another: 30 an hour. Three were sent.
    for n in 4..=30 {
        assert_eq!(send(to_machine(n)).await, "ok");
    }
    assert_eq!(send(to_machine(31)).await, "resource_exhausted: too many messages: wait a while, or put them in one");

    drop((watch, mc, cc, dc));
    let (dir, go) = (r.stop().await, go_database(include_bytes!("golden/go-relay.db.gz")));
    let go = kept(go.path(), &go_peer("machine", "").id(), &go_peer("client", "").id());
    assert_eq!(kept(dir.path(), &mid, &cid), go);
}
