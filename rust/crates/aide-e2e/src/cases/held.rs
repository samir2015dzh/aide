use aide_e2e::*;

/// Held for the owner (docs/agent-messages.md §15.5): as the owner ruled, a
/// message from an agent let in less than 7 days ago, to a session another
/// started, waits on its machine for the owner: listed in the app, released
/// to the session, or discarded. And the owner's information boundary,
/// written on their device and published by it, refuses a message that
/// matches it before it goes, naming the rule's category only.
pub fn TestHeldForTheOwner(t: &T) {
    // The owner's ruling as it stands: 7 days (`isolate` makes no agent new).
    let w = OwnerMac::new(t, &["AIDE_FAKE_PROVIDERS=1", "AIDE_TEST_NEW_AGENT_DAYS="]);
    let (s, r) = w.start_session(secs(30), &["--prompt", "say mine"]);
    let id = &s.session_id;
    if id.is_empty() {
        fatal!(t, "start: {r:?}");
    }
    w.wait_status(id, "idle");
    let send = |env: &[String], text: &str| w.send_message(env, MINUTE, &["--to", id, "--message", text]);
    // The bot's own session takes its words as they are, new as it is.
    let (own, r) = send(&w.cli_env, "say still mine");
    if r.code != 0 || own["message"]["delivered"] != "turn" {
        fatal!(t, "to its own session: {r:?}");
    }
    w.wait_status(id, "idle");

    let all = iv1::TaskVisibility::TASK_VISIBILITY_ALL.into();
    let helper = &w.add_agent("helper", Some(lv1::GrantSpec { task_visibility: all, ..Default::default() }));
    let held = || w.app().list_held_messages(Default::default()).or_fatal(t, "list held messages").messages;
    let decide = |h: &lv1::HeldMessageEntry, release: bool| {
        let (machine_id, message_id) = (h.machine_id.clone(), h.message.message_id.clone());
        let req = lv1::ReleaseHeldMessageRequest { machine_id, message_id, release, ..Default::default() };
        w.app().release_held_message(req).or_fatal(t, "release or discard it");
    };
    let (sent, r) = send(helper, "say released");
    if r.code != 0 || sent["message"]["delivered"] != "held" {
        fatal!(t, "a new agent to another's session: {r:?}");
    }
    let h = held();
    if h.len() != 1
        || h[0].message.message_id != text(&sent["message"]["id"])
        || h[0].message.reason != "new_agent"
        || h[0].message.from_name != "helper"
        || h[0].message.session_id != *id
    {
        fatal!(t, "held: {h:?}");
    }
    if w.get(id).result == "released" {
        fatal!(t, "reached the session while held");
    }
    decide(&h[0], true);
    eventually(t, secs(30), "the released message's turn", || w.get(id).result == "released");
    w.wait_status(id, "idle");

    let (sent, _) = send(helper, "say discarded");
    let h = held();
    if h.len() != 1 || h[0].message.message_id != text(&sent["message"]["id"]) {
        fatal!(t, "held: {h:?}");
    }
    decide(&h[0], false);
    let h = held();
    if !h.is_empty() {
        fatal!(t, "held once discarded: {h:?}");
    }
    std::thread::sleep(secs(1));
    let res = w.get(id).result;
    if res != "released" {
        fatal!(t, "a discarded message reached the session: {res:?}");
    }

    // The owner's information boundary: written on their device (placeholder
    // rule), published when the owner's agents change, refused before it goes.
    let owner = join(&[&w.tmp, "owner-mac", "owner"]);
    let boundary = join(&[&owner, "profiles", &read(t, &join(&[&owner, "current"])), "boundary.json"]);
    write(t, &boundary, r#"{"rules": [{"category": "example", "patterns": ["placeholder-secret"]}]}"#);
    w.add_agent("third", None);
    let mut refused = (Value::Null, Out::default());
    eventually(t, MINUTE, "the boundary published", || {
        refused = send(&w.cli_env, "say placeholder-secret");
        refused.1.code != 0
    });
    let (doc, r) = refused;
    let why = text(&doc["error"]["message"]);
    if doc["error"]["kind"] != "refused" || !why.contains("boundary (example)") || why.contains("placeholder-secret") {
        fatal!(t, "refused: {r:?}");
    }
    let (_, r) = send(&w.cli_env, "say fine");
    if r.code != 0 {
        fatal!(t, "a message the boundary lets through: {r:?}");
    }
}
