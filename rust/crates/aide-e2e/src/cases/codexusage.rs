use aide_e2e::*;

/// Codex reports its thread's running token total; each turn counts its own
/// tokens, not the total so far, also a turn of a new Codex process that
/// resumed the thread (its first total holds the earlier turns). The fake
/// Codex spends 300 input and 150 output tokens a turn.
pub fn TestCodexTurnUsage(t: &T) {
    t.unix_only("its fake codex is a shell script");
    let (codex, threads) = codex_with_threads(t, "0.167.0");
    let w = OwnerMac::with_agents(t, &[format!("AIDE_CODEX_BIN={codex}")], &["codex"]);
    let s = w.run_session(MINUTE, &["--agent", "codex", "--prompt", "one"]);
    let (id, thread) = (&s.session_id, &s.agent_session_id);
    w.turn(id, "two");
    // Archived and back: the next turn is a new Codex process's.
    for cmd in ["archive", "unarchive"] {
        w.cli_ok(secs(30), &["session", cmd, id]);
    }
    w.turn(id, "three");
    let calls = read(t, &join(&[&threads, "calls"]));
    if thread.is_empty() || !calls.contains(&format!("thread/resume {thread}\n")) {
        fatal!(t, "the third turn did not resume thread {thread:?}:\n{calls}");
    }

    let doc = w.cli_ok(MINUTE, &["session", "insights", id, "-o", "json"]).json();
    let g = &doc["insights"];
    let spent = |of: &Value| (of["usage"]["input_tokens"].as_u64(), of["usage"]["output_tokens"].as_u64());
    let turns: Vec<_> = g["turns"].as_array().into_iter().flatten().map(spent).collect();
    if turns != [(Some(300), Some(150)); 3] || spent(g) != (Some(900), Some(450)) {
        fatal!(t, "want 300/150 a turn and 900/450 in all: {g}");
    }
}
