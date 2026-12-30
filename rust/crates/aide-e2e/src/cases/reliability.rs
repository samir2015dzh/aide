use std::collections::HashMap;

use aide_e2e::*;

/// Walks the failure paths an agent meets in practice, with real binaries and
/// a scripted coding agent (docs/reliability-plan.md): classified failures
/// and exit codes, a stalled turn, a silent long tool, and the daemon being
/// killed while a CLI waits for a turn.
pub fn TestReliability(t: &T) {
    let args = strings(&["--idle-timeout", "1500ms", "--retry-delay", "50ms"]);
    let w = OwnerMac::with(t, Setup { env: strings(&["AIDE_FAKE_PROVIDERS=1"]), args, ..Setup::default() });
    let (s, r) = w.start_session(MINUTE, &["--agent", "claude", "--wait", "--prompt", "say hello"]);
    if r.code != 0 || s.status != "idle" || s.agent_session_id.is_empty() {
        fatal!(t, "start: {r:?}");
    }
    let (id, resumed) = (s.session_id.as_str(), format!("resumed: {}", s.agent_session_id));
    let message = |text: &str| w.cli(MINUTE, &["session", "send", id, "--wait", "--message", text]);
    // Sends text and waits for its turn, on its own.
    let waiting = |text: &str| {
        let args = ["session", "send", id, "--wait", "--message", text];
        let p = start(t, "waiting cli", &w.cli_env, &w.program("aide"), &args);
        w.log(&p);
        eventually(t, secs(30), "turn running", || w.get(id).status == "running");
        p
    };

    // A provider rate limit: retryable (exit 7), classified, with advice.
    let (got, r) = w.send(MINUTE, id, r#"fail API Error: 429 {"type":"error","error":{"type":"rate_limit_error"}}"#);
    if r.code != 7 || !got.last_failure.is_some_and(|f| f.kind == "rate_limit" && f.retryable) {
        fatal!(t, "rate limit: {r:?}");
    }
    let texts = ["auth: API Error: 401", "sign it in"];
    message("fail API Error: 401 Invalid authentication credentials").must_err(t, "auth failure", 5, &texts);
    let g = w.cli(secs(30), &["session", "get", id]);
    if !g.stdout.contains("failure: auth:") {
        fatal!(t, "get: {g:?}");
    }

    // The agent goes silent: stopped after the idle window, and the next
    // message resumes the same provider session.
    let took = timed(|| {
        let (got, r) = w.send(MINUTE, id, "say thinking\nhang");
        if r.code != 7 || !got.last_failure.is_some_and(|f| f.kind == "stalled") {
            fatal!(t, "stall: {r:?}");
        }
    });
    if took > secs(30) {
        fatal!(t, "stall detected after {took:?}");
    }
    message("resumed").must(t, "after the stall", 0, &[&resumed]);

    // A tool that runs silently past the idle window is not a stall.
    message("tool-sleep 4s\nsay tool done").must(t, "long tool", 0, &["tool done"]);

    // The relay restarts while a CLI waits for a turn: it reconnects and
    // gets the result, and every event is stored once.
    let p = waiting("chatter 6s\nsay across the relay restart");
    w.restart_relay();
    let code = p.wait(t, 2 * MINUTE);
    if code != 0 || !p.output().contains("across the relay restart") {
        fatal!(t, "waiting CLI after the relay restart exited {code}:\n{}", p.output());
    }
    let mut turns: HashMap<i64, usize> = HashMap::new();
    for (i, e) in w.events(id).iter().enumerate() {
        if e["seq"] != i + 1 {
            fatal!(t, "event {} has seq {}", i + 1, e["seq"]);
        }
        if e["type"] == "turn_started" {
            *turns.entry(e["turn"].as_i64().unwrap_or(0)).or_default() += 1;
        }
    }
    if turns.get(&1) != Some(&1) || turns.get(&7) != Some(&1) {
        fatal!(t, "turns started: {turns:?}");
    }

    // kill -9 the daemon while a CLI waits for a turn: the waiting CLI ends
    // with exit 7 once the machine is back, the session is crashed with a
    // reason, and the next message resumes it.
    let p = waiting("chatter 120s");
    w.restart_owner(true);
    let code = p.wait(t, 2 * MINUTE);
    if code != 7 {
        fatal!(t, "waiting CLI exited {code}:\n{}", p.output());
    }
    let g = w.get(id);
    if g.status != "crashed" || !g.last_failure.as_ref().is_some_and(|f| f.message.contains("aided restarted")) {
        fatal!(t, "after the restart: {g:?}");
    }
    message("say back again").must(t, "resume after the restart", 0, &["back again"]);
}
