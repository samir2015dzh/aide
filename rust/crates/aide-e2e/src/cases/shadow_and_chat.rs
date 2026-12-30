use aide_e2e::*;

/// 工单 #124 E2E: two real personal agents (Muse and Hermes) exchange 1:1
/// mailbox messages and acknowledge them; the owner reads the complete
/// chronological read-only shadow conversation through the owner daemon while
/// the relay SQLite database holds ZERO plaintext.
pub fn TestShadowConversationAndZeroPlaintextRelay(t: &T) {
    let w = OwnerMac::fake(t);
    let (muse, hermes) = (&w.add_agent("Muse", None), &w.add_agent("Hermes", None));
    eventually(t, secs(30), "Muse sees Hermes in contacts", || {
        let r = w.cli_as(muse, secs(15), &["message", "contacts", "-o", "json"]);
        r.code == 0 && r.stdout.contains("Hermes")
    });
    let (asked, answered) = ("SHADOW_REQ_PLAINTEXT_CHECK_124", "SHADOW_REP_PLAINTEXT_CHECK_124");
    // Sent by one, read and acknowledged by the other; its id.
    let passed = |from: &[String], to: &[String], args: &[&str]| {
        let (d, r) = w.send_message(from, secs(30), args);
        let id = text(&d["message"]["id"]).to_string();
        if r.code != 0 || id.is_empty() {
            fatal!(t, "send {args:?}: {r:?}");
        }
        let message = args[args.len() - 1];
        eventually(t, secs(30), &format!("{message} received"), || {
            let r = w.cli_as(to, secs(15), &["message", "list", "-o", "json"]);
            r.code == 0 && r.stdout.contains(message)
        });
        let r = w.cli_as(to, secs(15), &["message", "ack", &id]);
        if r.code != 0 {
            fatal!(t, "ack of {message}: {r:?}");
        }
        id
    };
    // Muse writes to Hermes, which answers.
    let ask = passed(muse, hermes, &["--to", "Hermes", "--subject", "两件套同步", "--message", asked]);
    let reply = ["--to", "Muse", "--reply-to", &ask, "--subject", "Re: 两件套同步", "--message", answered];
    passed(hermes, muse, &reply);

    // The owner reads the shadow conversation, even AFTER both agents
    // acknowledged.
    let app = w.app();
    let (mut shadow, mut msgs) = (mv1::Room::default(), vec![]);
    eventually(t, secs(30), "the owner sees both acked messages in the shadow room", || {
        let rooms = app.list_rooms(Default::default()).unwrap_or_default().rooms;
        rooms.into_iter().filter(|r| r.shadow && r.name.contains("Muse") && r.name.contains("Hermes")).any(|r| {
            msgs = app.room_messages(&r.host_machine_id, &r.room_id).unwrap_or_default();
            shadow = r;
            msgs.len() == 2
        })
    });
    let (a, b) = (&msgs[0], &msgs[1]);
    if (a.from_name.as_str(), a.to_name.as_str(), a.subject.as_str(), a.text.as_str())
        != ("Muse", "Hermes", "两件套同步", asked)
    {
        fatal!(t, "unexpected shadow message 0: {a:?}");
    }
    if (b.from_name.as_str(), b.to_name.as_str(), b.in_reply_to.as_str(), b.text.as_str())
        != ("Hermes", "Muse", &ask, answered)
    {
        fatal!(t, "unexpected shadow message 1: {b:?}");
    }

    // It is strictly read-only for the owner.
    let req = lv1::PostRoomMessageRequest {
        machine_id: shadow.host_machine_id.clone(),
        room_id: shadow.room_id.clone(),
        text: "cannot post".into(),
        idempotency_key: "ro-1".into(),
        ..Default::default()
    };
    if app.post_room_message(req).is_ok() {
        fatal!(t, "PostRoomMessage on a shadow conversation must fail");
    }

    // Sealed: the relay's storage has ZERO plaintext of either message.
    let mut dirs = vec![std::path::PathBuf::from(join(&[&w.tmp, "relay"]))];
    let mut inspected = 0;
    while let Some(dir) = dirs.pop() {
        for path in std::fs::read_dir(dir).into_iter().flatten().flatten().map(|f| f.path()) {
            if path.is_dir() {
                dirs.push(path);
            } else if let Ok(b) = std::fs::read(&path) {
                inspected += 1;
                if [asked, answered].iter().any(|m| b.windows(m.len()).any(|w| w == m.as_bytes())) {
                    fatal!(t, "SECURITY VIOLATION: relay file {path:?} contains plaintext agent message");
                }
            }
        }
    }
    if inspected == 0 {
        fatal!(t, "no relay storage files to inspect");
    }
}
