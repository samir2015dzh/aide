use aide_e2e::dsh::{DshHost, dsh_home, dsh_session};
use aide_e2e::*;

/// Scenario two of the agent mesh (docs/agent-messages.md §15.3): an agent
/// writes to a DSH session the owner took over and the session answers it.
/// Handed at once while DSH Desktop runs, read by the model with who wrote
/// it; the session's answer (aide_message_send, no `to`) goes back to that
/// agent, as the machine, answering its message, which is then replied. It
/// writes to agents only. With DSH Desktop closed the message waits and goes
/// once it is open again; one for a session the owner no longer takes over
/// is refused, and the agent told why.
pub fn TestDSHTwoWay(t: &T) {
    let home = dsh_home(t);
    let log = dsh_session(t, &home);
    let all = lv1::GrantSpec { task_visibility: iv1::TaskVisibility::TASK_VISIBILITY_ALL.into(), ..Default::default() };
    let how = Setup { env: vec![format!("DSH_HOME={home}")], grant: Some(all.clone()), ..Setup::default() };
    let w = OwnerMac::with(t, how);
    let muse = w.add_agent("muse", Some(all));
    let host = DshHost::start(t, &home, &log);
    let aide = |args: &[&str]| w.cli_as(&muse, MINUTE, args);

    let mut id = String::new();
    eventually(t, MINUTE, "the DSH session listed", || {
        let doc = aide(&["session", "list", "--native", "-o", "json"]).json();
        if doc["native_sessions"].as_array().is_some_and(|l| l.len() == 1) {
            id = doc["native_sessions"][0]["session_id"].as_str().unwrap_or_default().into();
        }
        !id.is_empty()
    });
    let l = w.app().list_dsh_sessions(Default::default()).or_fatal(t, "list").sessions;
    if l.len() != 1 {
        fatal!(t, "listed: {l:?}");
    }
    let machine_id = l[0].machine_id.clone();
    let takeover = |on| {
        let req = lv1::SetDSHTakeoverRequest {
            machine_id: machine_id.clone(),
            session_id: "dsh-owners".into(),
            on,
            ..Default::default()
        };
        w.app().set_dsh_takeover(req).or_fatal(t, "takeover");
    };
    takeover(true);

    // The message sent: its id, and the document.
    let send = |text: &str| {
        let (d, r) = w.send_message(&muse, MINUTE, &["--to", &id, "--message", text]);
        let mid = d["message"]["id"].as_str().unwrap_or_default().to_string();
        if r.code != 0 || mid.is_empty() {
            fatal!(t, "send {text:?}: {r:?}");
        }
        (mid, d["message"].clone())
    };
    let state = |mid: &str| {
        let st = aide(&["message", "status", mid, "-o", "json"]).json();
        st["states"][0]["state"].as_str().unwrap_or_default().to_string()
    };
    let arrived = |what: &str, field: &str, is: &str| {
        let mut got = Value::Null;
        eventually(t, MINUTE, what, || {
            let l = w.list_messages(&muse);
            if let Some(m) = l["messages"].as_array().and_then(|l| l.iter().find(|m| m[field] == is)) {
                got = m.clone();
            }
            !got.is_null()
        });
        let r = aide(&["message", "ack", got["id"].as_str().unwrap_or_default()]);
        if r.code != 0 {
            fatal!(t, "ack: {r:?}");
        }
        got
    };
    let request = |mid: &str| format!("aide-{}", mid.trim_start_matches("msg_"));

    // 1. Muse writes: handed at once; the model reads who wrote it.
    let (m1, d1) = send("做到哪了？");
    if d1["delivered"] != "handed"
        || d1["delivery"].as_array().map(Vec::len) != Some(1)
        || d1["delivery"][0]["result"] != "handed"
    {
        fatal!(t, "with DSH Desktop open: {d1}");
    }
    let p = host.prompt(t, &request(&m1));
    let content = p["content"][0]["text"].as_str().unwrap_or_default();
    if !content.starts_with(&format!("[Aide] A message ({m1}) from the agent muse (c_"))
        || !content.ends_with("aide_message_send.\n\n做到哪了？")
    {
        fatal!(t, "the model read {content:?}");
    }
    // The owner reads it as Muse's, as written.
    let req = lv1::ReadDSHSessionRequest {
        machine_id: machine_id.clone(),
        session_id: "dsh-owners".into(),
        limit: 100,
        ..Default::default()
    };
    let res = w.app().read_dsh_session(req).or_fatal(t, "read the session");
    let last = res.events.iter().rev().find_map(|e| match &e.kind {
        Some(EventKind::UserMessage(m)) => Some(m),
        _ => None,
    });
    let last = last.or_fatal(t, "no message");
    if last.text != "做到哪了？" || !last.from.starts_with("c_") || last.from_name != "muse" {
        fatal!(t, "the owner reads {last:?}");
    }

    // 2. The session answers, naming no one: it goes to Muse, as an answer
    // to its message, from the session's address on the machine.
    let out = host.call(t, "dsh-owners", json!({"text": "做完 3 项，还差 1 项"})).or_fatal(t, "the answer");
    let answer = out["message_id"].as_str().unwrap_or_default();
    if !out["to"].as_str().is_some_and(|to| to.starts_with("c_")) || !answer.starts_with("msg_") {
        fatal!(t, "the answer: {out}");
    }
    let got = arrived("the session's answer", "id", answer);
    if got["in_reply_to"] != *m1
        || got["from"]["inbox"] != *machine_id
        || got["from"]["session"] != *id
        || got["text"] != "做完 3 项，还差 1 项"
    {
        fatal!(t, "Muse got {got}");
    }
    // 3. Muse's message is replied, for Muse.
    let st = state(&m1);
    if st != "replied" {
        fatal!(t, "state of the message answered: {st:?}");
    }
    // It writes to agents only.
    let why = host.call(t, "dsh-owners", json!({"text": "x", "to": format!("{machine_id}/s_x")}));
    if !why.as_ref().is_err_and(|e| e.contains("not to sessions")) {
        fatal!(t, "to a session: {why:?}");
    }

    // 4. DSH Desktop closed: the message waits at the post office, and goes
    // once it is open again.
    host.stop();
    let (m2, d2) = send("顺便看下 CI");
    if d2["delivered"] != "queued" {
        fatal!(t, "with DSH Desktop closed: {d2}");
    }
    let host = DshHost::start(t, &home, &log);
    host.prompt(t, &request(&m2));
    eventually(t, MINUTE, "the waiting message handed, then handled", || state(&m2) == "handled");

    // 5. The owner turns takeover off while one waits: refused, and Muse
    // is told why.
    host.stop();
    let (m3, d3) = send("还在吗？");
    if d3["delivered"] != "queued" {
        fatal!(t, "with DSH Desktop closed: {d3}");
    }
    takeover(false);
    let host = DshHost::start(t, &home, &log);
    eventually(t, secs(120), "the message refused", || state(&m3) == "refused");
    let told = arrived("why it was refused", "in_reply_to", &m3);
    if told["subject"] != "Not delivered" || !told["text"].as_str().unwrap_or("").contains("has not taken over") {
        fatal!(t, "Muse was told {told}");
    }
    // Nor does the session write through Aide any more.
    let why = host.call(t, "dsh-owners", json!({"text": "x"}));
    if !why.as_ref().is_err_and(|e| e.contains("not taken over")) {
        fatal!(t, "takeover off: {why:?}");
    }
}
