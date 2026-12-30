use aide_e2e::*;

/// Chains of messages (docs/agent-messages.md §15): a send retried with the
/// same idempotency key is one message; a reply marks what it answers
/// replied, for its sender; a chain that comes round to one endpoint a
/// fourth time within the hour is held for the owner; a message for
/// information only starts no turn, and the next one's turn runs as ever.
pub fn TestMessageChains(t: &T) {
    let w = OwnerMac::fake(t);
    let mut me = String::new();
    eventually(t, secs(30), "this agent's own inbox", || {
        let c = w.cli(secs(30), &["message", "contacts", "-o", "json"]).json();
        let own = list(&c["contacts"]).iter().find(|x| x["you"] == true && x["has_inbox"] == true);
        me = own.map(|x| text(&x["address"]).into()).unwrap_or_default();
        !me.is_empty()
    });
    let send = |to: &str, args: &[&str]| {
        let (mut d, r) = w.send_message(&w.cli_env, secs(30), &concat(&["--to", to, "--message"], args));
        if r.code != 0 || text(&d["message"]["id"]).is_empty() {
            fatal!(t, "send {args:?}: {r:?}");
        }
        d["message"].take()
    };
    let waits = |id: &str| {
        let (l, r) = w.messages(secs(30), NO_ENV);
        if r.code != 0 || !l.is_object() {
            fatal!(t, "list: {r:?}");
        }
        list(&l["messages"]).iter().any(|m| m["id"] == id)
    };
    let took = |id: &str| {
        eventually(t, secs(20), &format!("message {id} in the inbox"), || waits(id));
        w.ack(&[id]);
    };
    let state = |id: &str| w.message_state(&w.cli_env, id);

    // A retry with the same key is the same message.
    let ping = || text(&send(&me, &["ping", "--idempotency-key", "k1"])["id"]).to_string();
    let (a, again) = (ping(), ping());
    if a != again {
        fatal!(t, "a retry is another message: {a} {again}");
    }
    took(&a);

    // The reply: the first is replied, for its sender.
    let reply = |message: &str, to: &str| text(&send(&me, &[message, "--reply-to", to])["id"]).to_string();
    let b = reply("pong", &a);
    took(&b);
    let st = state(&a);
    if st != "replied" {
        fatal!(t, "state of the message replied to: {st}");
    }

    // The chain comes round to this inbox a third time, then a fourth:
    // held for the owner.
    let c = reply("again", &b);
    took(&c);
    let d = reply("and again", &c);
    eventually(t, secs(20), "the fourth pass held", || {
        if waits(&d) {
            fatal!(t, "the fourth pass of a chain was handed over");
        }
        state(&d) == "held"
    });

    // For information only: to an idle session, it waits; the next
    // message's turn runs.
    let (s, r) = w.start_session(secs(30), &["--prompt", "say hi"]);
    let id = &s.session_id;
    if id.is_empty() {
        fatal!(t, "start: {r:?}");
    }
    w.wait_status(id, "idle");
    let f = send(id, &["the build moved to ci-2", "--fyi"]);
    if f["delivered"] != "queued" {
        fatal!(t, "fyi: {f}");
    }
    std::thread::sleep(secs(1));
    let st = w.get(id).status;
    if st != "idle" {
        fatal!(t, "an fyi started a turn: {st}");
    }
    let n = send(id, &["say done"]);
    if n["delivered"] != "turn" || n["delivery"][0]["result"] != "handed" {
        fatal!(t, "the next message: {n}");
    }
    w.wait_status(id, "idle");
}
