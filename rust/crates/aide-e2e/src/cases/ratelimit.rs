use std::time::Instant;

use aide_e2e::*;

const CAPACITY: &str = "Selected model is at capacity. Please try a different model.";

/// Codex stops a turn on a model at capacity and does not retry it itself.
/// The machine goes on with the turn by itself after a wait, in the same
/// Codex thread, and the agent that started it hears of the turn once, when
/// it is done; the failure appears once per retry. When the retries run out,
/// the turn fails as a rate limit.
pub fn TestRateLimitRetry(t: &T) {
    t.unix_only("its fake codex is a shell script");
    let (codex, dir) =
        codex(t, "0.164.0", |dir| format!("FAKE_CODEX_OVERLOADED={dir}/busy FAKE_CODEX_LOG={dir}/threads"));
    let how = Setup {
        env: vec![format!("AIDE_CODEX_BIN={codex}")],
        args: strings(&["--retry-delay", "300ms"]),
        grant: Some(lv1::GrantSpec { agents: strings(&["codex"]), ..Default::default() }),
        ..Setup::default()
    };
    let w = OwnerMac::with(t, how);
    // The errors shown in a turn, all rate limits, and how it completed.
    let turn_events = |id: &str, turn: u32| {
        let of = |kind: &str| {
            let events = w.events(id).into_iter();
            events.filter(|e| e["turn"] == turn && e["type"] == kind).collect::<Vec<_>>()
        };
        let errors = of("error").into_iter().map(|e| {
            if e["failure"]["kind"] != "rate_limit" {
                fatal!(t, "error event: {e}");
            }
            e["message"].as_str().unwrap_or("").to_string()
        });
        (errors.collect::<Vec<_>>(), of("turn_started"), of("turn_completed"))
    };
    let at_capacity = |times: &str| write(t, &join(&[&dir, "busy"]), times);

    // Twice at capacity, then the turn goes through: one turn, news once.
    at_capacity("2");
    let (s, r) = w.start_session(MINUTE, &["--agent", "codex", "--prompt", "fix the flaky test"]);
    let id = &s.session_id;
    if id.is_empty() {
        fatal!(t, "start: {r:?}");
    }
    let m = w.wait_message();
    let news = &m["news"];
    let retried = "done: [Aide] Your last reply was stopped by a rate limit";
    if news["kind"] != "turn_done"
        || news["session_id"] != id.as_str()
        || news["turn"] != 1
        || !news["result"].as_str().is_some_and(|x| x.starts_with(retried))
    {
        fatal!(t, "the first news is not the retried turn's: {m}");
    }
    w.ack(&[m["id"].as_str().unwrap_or("")]);
    let (errors, started, completed) = turn_events(id, 1);
    if errors != [format!("{CAPACITY} (retrying in 300ms, 1 of 3)"), format!("{CAPACITY} (retrying in 1.2s, 2 of 3)")] {
        fatal!(t, "errors shown: {errors:?}");
    }
    if started.len() != 1 || completed.len() != 1 || completed[0]["is_error"] == true {
        fatal!(t, "turn started {started:?}, completed {completed:?}");
    }
    let threads = read(t, &join(&[&dir, "threads"]));
    if threads.matches('\n').count() != 1 {
        fatal!(t, "the retries started new Codex threads, not resumed the one:\n{threads}");
    }
    let s = w.get(id);
    if s.status != "idle" || s.last_failure.is_some() {
        fatal!(t, "after the retried turn: {s:?}");
    }

    // At capacity until the retries run out: the turn fails as a rate limit.
    at_capacity("9");
    let sent = Instant::now();
    let (s, r) = w.send(MINUTE, id, "try once more");
    let limited = s.last_failure.is_some_and(|f| f.kind == "rate_limit" && f.message == CAPACITY && f.retryable);
    if r.code != 7 || !limited {
        fatal!(t, "retries run out: {r:?}");
    }
    if sent.elapsed() < millis(4500) {
        fatal!(t, "failed after {:?}, before the three waits (0.3s, 1.2s, 3s)", sent.elapsed());
    }
    let (errors, _, completed) = turn_events(id, 2);
    if errors.len() != 3
        || !errors[2].ends_with("(retrying in 3s, 3 of 3)")
        || completed.len() != 1
        || completed[0]["is_error"] != true
    {
        fatal!(t, "errors {errors:?}, completed {completed:?}");
    }
}
