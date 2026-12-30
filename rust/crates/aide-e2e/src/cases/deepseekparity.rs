use aide_e2e::*;
use sv1::SessionStatus::{SESSION_STATUS_ARCHIVED, SESSION_STATUS_IDLE};

/// What an agent does with DeepSeek Harness through Aide (what Agents
/// Anywhere did, WO #9), the deepseek ACP agent played by a scripted agent
/// that speaks real ACP and, like DSH's `acp` profile, resumes and closes
/// sessions: the machine is online for the agent and the owner's app; a
/// session starts on machine/project with a prompt; the owner's app lists it,
/// live, with who started it; a message sent while a turn runs is taken after
/// it; a question is answered; a running turn is interrupted, the agent's
/// session closed first (so DSH keeps it), and the next message goes on in
/// the same agent session; an idle session is archived and brought back.
pub fn TestDeepSeekParity(t: &T) {
    let state = t.temp_dir();
    let env = [
        format!("AIDE_DEEPSEEK_BIN={}", fake(t, "fakeacp")),
        format!("FAKE_ACP_STATE={state}"),
        "FAKE_ACP_RESUME=resume".into(),
        "FAKE_ACP_CLOSE=1".into(),
    ];
    let w = OwnerMac::with_agents(t, &env, &["deepseek"]);

    // 8: the machine is online, to the agent and in the owner's app.
    let r = w.cli_ok(secs(30), &["project", "list"]);
    if !r.stdout.contains("owner-mac/demo") || !r.stdout.contains("deepseek") || r.stdout.contains("offline") {
        fatal!(t, "projects: {r:?}");
    }
    let ms = w.machines().or_fatal(t, "the app's machines");
    if ms.len() != 1 || !ms[0].online {
        fatal!(t, "machines in the app: {ms:?}");
    }

    // 1: a session on machine/project, with its first prompt.
    let args = ["--project", "owner-mac/demo", "--agent", "deepseek", "--prompt", "say hello from deepseek"];
    let s = w.run_session(MINUTE, &args);
    if s.result != "hello from deepseek" {
        fatal!(t, "start: {s:?}");
    }
    let (id, theirs) = (&s.session_id, &s.agent_session_id);

    // 5: the owner's app lists it with who started it, and its conversation.
    let a = w.app_session(id);
    if !a.as_ref().is_some_and(|a| a.agent == "deepseek" && !a.created_by.is_empty() && a.status == SESSION_STATUS_IDLE)
    {
        fatal!(t, "in the app: {a:?}");
    }
    let says = |limit: &str, want: &str| {
        let r = w.cli(secs(30), &["session", "events", id, "--limit", limit]);
        if !r.stdout.contains(want) {
            fatal!(t, "the events lack {want:?}: {r:?}");
        }
    };
    says("100", "hello from deepseek");

    // 4: a message while a turn runs: ACP takes one prompt at a time, so it
    // is the next turn, in the same agent session.
    let message = |text: &str| w.cli_ok(secs(30), &["message", "send", "--to", id, "--message", text]);
    message("say working\nsleep 2s\nsay first done");
    w.wait_status(id, "running");
    message("say second");
    eventually(t, MINUTE, "the message's turn", || {
        let g = w.get(id);
        g.status == "idle" && g.result == "second"
    });
    says("200", "first done");

    // 4: the agent asks; the answer reaches it.
    let (_, r) = w.send(MINUTE, id, "ask Deploy now?|Yes,No");
    if r.code != 8 {
        fatal!(t, "question: {r:?}");
    }
    let answer = ["session", "answer", id, "--item", "choice=Yes", "--item", "note=now", "--wait", "-o", "json"];
    let s = SessionJson::first(&w.cli_ok(MINUTE, &answer).stdout);
    if s.result != "answer: v-yes now" {
        fatal!(t, "answer: {s:?}");
    }

    // 6: interrupt a running turn: the agent session is closed, not cut off,
    // and the next message resumes it.
    message("say starting\nsleep 60s");
    w.wait_status(id, "running");
    w.cli_ok(secs(30), &["session", "interrupt", id]);
    eventually(t, secs(15), "idle after the interrupt", || w.get(id).status == "idle");
    let closed = std::fs::read_to_string(join(&[&state, "closed.log"])).unwrap_or_default();
    if !closed.contains(theirs) {
        fatal!(t, "the agent session was not closed: {closed:?}");
    }
    let s = w.turn(id, "history");
    if s.agent_session_id != *theirs || !s.result.contains("history: ") {
        fatal!(t, "after the interrupt: {s:?}");
    }

    // 7: archive the idle session; it can be brought back.
    w.cli_ok(secs(30), &["session", "archive", id]);
    let (s, a) = (w.get(id), w.app_session(id));
    if s.status != "archived" || a.as_ref().is_none_or(|a| a.status != SESSION_STATUS_ARCHIVED) {
        fatal!(t, "archived: {s:?}; in the app: {a:?}");
    }
    w.cli_ok(secs(30), &["session", "unarchive", id]);
    let s = w.turn(id, "say back");
    if s.result != "back" || s.agent_session_id != *theirs {
        fatal!(t, "after unarchiving: {s:?}");
    }
}
