use aide_e2e::*;

/// Session references (#s_…) and work-order macros (!plan, !implement) with
/// the real CLI through the relay (borrowed item 13, docs/cli.md): the machine
/// expands them before the turn, so the fake agent runs what the referenced
/// session's result says, and the timeline's user message is the expanded
/// text. Another agent, whose grant sees only its own sessions, is refused the
/// reference; "@name" in a prompt stays text.
pub fn TestSessionRefsAndMacros(t: &T) {
    let w = OwnerMac::fake(t);
    let user_texts = |env: &[String], id: &str| -> Vec<String> {
        let r = w.cli_as(env, secs(30), &["session", "events", id, "--limit", "1000", "-o", "json"]);
        let doc = r.json();
        if !doc.is_object() {
            fatal!(t, "events: {r:?}");
        }
        let said = list(&doc["events"]).iter().filter(|e| e["type"] == "user_message");
        said.map(|e| text(&e["text"]).to_string()).collect()
    };

    // An earlier session, whose final result is itself a line the fake
    // agent runs: the new session's agent runs it only if it got it.
    let (s, r) = w.start_session(MINUTE, &["--wait", "--prompt", "say say from the old session"]);
    if r.code != 0 || s.result != "say from the old session" {
        fatal!(t, "old session: {r:?}");
    }
    let old = &s.session_id;
    let prompt = format!("carry on from #{old} and ask @bot2");
    let (s, r) = w.start_session(MINUTE, &["--wait", "--prompt", &prompt]);
    if r.code != 0 || s.result != "from the old session" {
        fatal!(t, "reference not injected: {r:?}");
    }
    let id = &s.session_id;
    let u = user_texts(&w.cli_env, id);
    if u.len() != 1
        || !u[0].starts_with(&format!("{prompt}\n\n[Aide] Referenced session #{old}"))
        || !u[0].contains("Final result:\nsay from the old session")
    {
        fatal!(t, "timeline: {u:?}");
    }

    // Into the session too, with a macro.
    let (got, r) = w.send(MINUTE, id, "!implement say implemented");
    if r.code != 0 || got.result != "implemented" {
        fatal!(t, "!implement: {r:?}");
    }
    let u = user_texts(&w.cli_env, id);
    if !u.last().is_some_and(|u| {
        u.starts_with("[Aide !implement] Implement the task below.") && u.ends_with("\n\nsay implemented")
    }) {
        fatal!(t, "!implement timeline: {u:?}");
    }
    // And as a message to the session, the way agents write to one.
    let message = format!("!plan again from #{old}");
    let (d, r) = w.send_message(&w.cli_env, MINUTE, &["--to", id, "--message", &message]);
    if d["ok"] != true {
        fatal!(t, "message send: {r:?}");
    }
    let r = w.cli(MINUTE, &["session", "wait", id, "-o", "json"]);
    if SessionJson::first(&r.stdout).result != "from the old session" {
        fatal!(t, "message send not expanded: {r:?}");
    }
    let events = w.events_text(id);
    if !events.contains("[Aide !plan] Plan only.")
        || !events.contains(&format!(r"again from #{old}\n\n[Aide] Referenced session #{old}"))
    {
        fatal!(t, "message send timeline: {events}");
    }

    let (p, r) = w.start_session(MINUTE, &["--wait", "--prompt", "!plan say planned"]);
    if r.code != 0 || p.result != "planned" || p.title != "!plan say planned" {
        fatal!(t, "!plan: {r:?}");
    }
    let u = user_texts(&w.cli_env, &p.session_id);
    if u.len() != 1 || !u[0].starts_with("[Aide !plan] Plan only. Do not create, edit or delete any file") {
        fatal!(t, "!plan timeline: {u:?}");
    }
    let (_, r) = w.start_session(MINUTE, &["--prompt", "!nope say x"]);
    if r.code == 0 || !r.stdout.contains("unknown macro !nope") {
        fatal!(t, "unknown macro: {r:?}");
    }

    // Another agent sees only its own sessions: the reference is refused,
    // as is one to no session.
    let env2 = &w.add_agent("bot2", None);
    let start =
        |args: &[&str]| w.cli_as(env2, MINUTE, &concat(&["session", "start", "--project", "demo", "-o", "json"], args));
    let refused = |id: &str| format!("referenced session #{id} not found, or not visible to you");
    for id in [old, "s_00000000_nosuch"] {
        let r = start(&["--prompt", &format!("look at #{id}")]);
        if r.code == 0 || !r.stdout.contains(&refused(id)) {
            fatal!(t, "bot2 referencing {id}: {r:?}");
        }
    }
    // So is a message to its own session that names one it may not see:
    // nothing of it reaches the session.
    let r = start(&["--wait", "--prompt", "say mine"]);
    let own = SessionJson::first(&r.stdout);
    if r.code != 0 || own.result != "mine" {
        fatal!(t, "bot2's own session: {r:?}");
    }
    let message = format!("look at #{old}");
    let (d, r) = w.send_message(env2, MINUTE, &["--to", &own.session_id, "--message", &message]);
    if d["ok"] == true || !r.both().contains(&refused(old)) {
        fatal!(t, "bot2's message naming another's session: {r:?}");
    }
    let u = user_texts(env2, &own.session_id);
    if u != ["say mine"] {
        fatal!(t, "bot2's session after the refused message: {u:?}");
    }
}
