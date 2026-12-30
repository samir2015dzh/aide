use std::time::Instant;

use aide_e2e::mcp::McpSession;
use aide_e2e::*;

/// 工单 #284, end to end with real binaries (所有者 2026-12-16): the owner
/// starts a session in the app (created_by owner) and asks Muse, their
/// personal agent connected through the MCP gateway, to stop it. Muse
/// interrupts it, then archives it, each read back; the session's record
/// says Muse did, for the app to show. A coding agent on a machine of the
/// same account is still refused, and a personal agent of another account
/// (another owner, relay and gateway) cannot touch the session.
pub fn TestAgentControl284(t: &T) {
    let w = OwnerMac::fake(t);
    w.serve_mcp(&[]);
    let muse = w.mcp_agent("Muse");
    let auth = muse.call("auth_status", Value::Null);
    if auth["auth"]["grant"]["personal_agent"] != true {
        fatal!(t, "auth_status of Muse: {auth}");
    }

    // The owner's session, started in the app, its turn running.
    let machine = w.app().status(t).local_machine_id;
    let started = w.app().start(&machine, in_project("demo", "claude", "hang")).or_fatal(t, "the owner's session");
    if started.created_by != "owner" {
        fatal!(t, "the owner's session: {started:?}");
    }
    let id = started.session_id;
    let ask = |who: &McpSession, tool: &str| who.call(tool, json!({"session_id": id}));
    let get = || ask(&muse, "session_get")["session"].take();
    slowly(t, secs(30), "the owner's session running, seen by Muse", || get()["status"] == "running");

    // A coding agent on the owner's machine, of the same account: refused.
    let codex = vec![format!("AIDE_HOME={}", join(&[&w.tmp, "codex"]))];
    let all = lv1::GrantSpec { task_visibility: iv1::TaskVisibility::TASK_VISIBILITY_ALL.into(), ..Default::default() };
    w.login_agent(&codex, "Codex on owner-mac", Some(all));
    let r = w.cli_as(&codex, secs(30), &["session", "interrupt", &id, "-o", "json"]);
    if r.code == 0 || !r.stdout.contains(r#""kind": "denied""#) {
        fatal!(t, "a coding agent on the machine interrupting the owner's session: {r:?}");
    }

    // A personal agent of another account: its gateway reaches only its own
    // owner's machines, and the session is no one it can find.
    let other = OwnerMac::fake(t);
    other.serve_mcp(&[]);
    let theirs = other.mcp_agent("Muse");
    for tool in ["session_interrupt", "session_archive"] {
        let d = ask(&theirs, tool);
        if d["ok"] == true || !["not_found", "denied"].contains(&text(&d["error"]["kind"])) {
            fatal!(t, "another account's Muse, {tool} on the owner's session: {d}");
        }
    }
    let s = get();
    if s["status"] != "running" {
        fatal!(t, "after the refused stops, the owner's session: {s}");
    }

    // Muse stops it for the owner, then archives it.
    let began = Instant::now();
    let d = ask(&muse, "session_interrupt");
    if d["ok"] != true {
        fatal!(t, "Muse interrupting the owner's session: {d}");
    }
    slowly(t, secs(20), "the owner's session idle, its turn stopped by Muse", || {
        let s = get();
        s["status"] == "idle" && s["last_failure"]["kind"] == "interrupted"
    });
    t.log(format_args!("interrupt: read back idle {:?} after the call", began.elapsed()));
    let began = Instant::now();
    let d = ask(&muse, "session_archive");
    if d["ok"] != true {
        fatal!(t, "Muse archiving the owner's session: {d}");
    }
    let s = get();
    if s["status"] != "archived" || s["created_by"] != "owner" {
        fatal!(t, "read back after the archive: {s}");
    }
    t.log(format_args!("archive: read back archived {:?} after the call", began.elapsed()));
    // No more than that: it does not bring the owner's session back.
    let d = ask(&muse, "session_unarchive");
    if d["ok"] == true || d["error"]["kind"] != "denied" {
        fatal!(t, "Muse unarchiving the owner's session: {d}");
    }

    // The session's record says Muse did it, and when: what the owner's
    // apps show (read here by the agent that sees every session).
    let r = w.cli_as(&codex, secs(20), &["session", "events", &id, "-o", "json"]);
    let doc = r.json();
    let did: Vec<&Value> = list(&doc["events"]).iter().filter(|e| e["type"] == "agent_control").collect();
    if did.iter().any(|e| text(&e["ts"]).is_empty()) {
        fatal!(t, "an agent_control event without its time: {}", r.stdout);
    }
    let did: Vec<String> = did.iter().map(|e| format!("{} {}", text(&e["by_name"]), text(&e["action"]))).collect();
    if did != ["Muse interrupt", "Muse archive"] {
        fatal!(t, "the session's record of what Muse did: {did:?}\n{}", r.stdout);
    }
}
