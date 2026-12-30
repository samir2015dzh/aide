use aide_e2e::*;

/// A session queued behind another (--max-sessions 1) when aided restarts
/// keeps its first prompt: after the restart it starts and runs it, instead
/// of ending crashed with the prompt gone (工单 #239 S-02).
pub fn TestRestartKeepsQueuedPrompt(t: &T) {
    let w = OwnerMac::with(
        t,
        Setup { env: strings(&["AIDE_FAKE_PROVIDERS=1"]), args: strings(&["--max-sessions", "1"]), ..Setup::default() },
    );
    let (busy, r) = w.start_session(MINUTE, &["--agent", "codex", "--prompt", "say busy\nsleep 60s"]);
    if r.code != 0 {
        fatal!(t, "start: {r:?}");
    }
    eventually(t, secs(30), "the first session running", || w.get(&busy.session_id).status == "running");
    let (queued, r) = w.start_session(MINUTE, &["--agent", "codex", "--prompt", "say kept"]);
    if r.code != 0 || queued.status != "queued" {
        fatal!(t, "start: {queued:?} {r:?}");
    }
    w.restart_owner(false);
    eventually(t, MINUTE, "the queued session's turn after the restart", || {
        let s = w.get(&queued.session_id);
        s.status == "idle" && s.result.contains("kept")
    });
    let s = w.get(&busy.session_id);
    if s.status != "crashed" {
        fatal!(t, "the session running at the restart is {}", s.status);
    }
}
