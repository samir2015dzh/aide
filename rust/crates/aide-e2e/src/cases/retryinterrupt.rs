use aide_e2e::*;

/// A turn that goes on by itself after a rate limit, interrupted while its
/// retry waits queued for a free slot (--max-sessions 1), ends (工单 #239
/// S-04): its turn_completed is recorded, and the session shows no turn in
/// progress.
pub fn TestInterruptedRetryEndsItsTurn(t: &T) {
    let how = Setup {
        env: strings(&["AIDE_FAKE_PROVIDERS=1"]),
        args: strings(&["--max-sessions", "1", "--retry-delay", "3s"]),
        ..Setup::default()
    };
    let w = OwnerMac::with(t, how);
    let start = |prompt: &str| {
        let (s, r) = w.start_session(MINUTE, &["--agent", "codex", "--prompt", prompt]);
        if r.code != 0 {
            fatal!(t, "start: {r:?}");
        }
        s.session_id
    };
    let status = |id: &str| w.get(id).status;
    let retrying = start("fail-times 1 Selected model is at capacity. Please try a different model.\nsay done");
    eventually(t, secs(30), "a retry note", || w.events(&retrying).iter().any(|e| e["type"] == "error"));
    // Takes the only slot while the retry waits; the retry then waits queued.
    let busy = start("say busy\nsleep 60s");
    eventually(t, secs(30), "the retry queued behind the busy session", || {
        status(&busy) == "running" && status(&retrying) == "queued"
    });
    w.cli_ok(secs(30), &["session", "interrupt", &retrying]);
    eventually(t, secs(30), "the interrupted session idle", || status(&retrying) == "idle");
    let events = w.events(&retrying);
    let completed = events.iter().filter(|e| e["type"] == "turn_completed").count();
    if completed != 1 {
        fatal!(t, "{completed} turn_completed events:\n{events:#?}");
    }
    let s = w.get(&retrying);
    if s.last_failure.as_ref().is_none_or(|f| f.kind != "interrupted") {
        fatal!(t, "last failure: {s:?}");
    }
}
