use aide_e2e::*;

/// Claude Code's own modes, auto among them, are what aide agent list offers
/// for it, beside Aide's presets (工单 #200); a session started in auto runs
/// Claude Code with --permission-mode auto, which says it runs in auto, and
/// the session reads back auto; a mode Claude Code would not start in (auto
/// where the account or model has none) reads back as the one it runs in, not
/// the one chosen; none chosen is full access, as before.
pub fn TestClaudeCodeAutoMode(t: &T) {
    let dir = claude_dir(t);
    let env = [
        format!("AIDE_CLAUDE_BIN={}", fake(t, "fakeclaude")),
        format!("FAKE_CLAUDE_DIR={dir}"),
        "FAKE_CLAUDE_NO_MODE=dontAsk".into(),
    ];
    let w = OwnerMac::with_agents(t, &env, &["claude"]);
    let a = w.agent_list("claude");
    let modes: Vec<&str> = a["modes"].as_array().into_iter().flatten().filter_map(|m| m["id"].as_str()).collect();
    let aides = ["read-only", "workspace-write", "danger-full-access"];
    if modes != [&["default", "acceptEdits", "plan", "auto", "dontAsk", "bypassPermissions"][..], &aides].concat() {
        fatal!(t, "Claude Code's modes: {modes:?}");
    }

    let mode = |id: &str| {
        let s = w.get(id);
        if s.session_id != id {
            fatal!(t, "session get {id}: {s:?}");
        }
        s.all["mode"].as_str().unwrap_or("").to_string()
    };
    // A session with args, whose agent says it runs in the mode runs.
    let start = |runs: &str, args: &[&str]| {
        let (s, r) =
            w.start_session(secs(120), &[&["--agent", "claude", "--wait", "--prompt", "hello"], args].concat());
        if r.code != 0 || s.result != format!("mode: {runs}") {
            fatal!(t, "{args:?}: {r:?}");
        }
        s
    };
    let s = start("auto", &["--mode", "auto"]);
    let args = read(t, &join(&[&dir, "args"]));
    if s.status != "idle" || !args.contains("--permission-mode auto") || args.contains("--dangerously-skip-permissions")
    {
        fatal!(t, "{s:?}, Claude Code's arguments: {args}");
    }
    let m = mode(&s.session_id);
    if m != "auto" {
        fatal!(t, "the session reads back {m:?}");
    }
    // The next turn goes on in it.
    let s = w.turn(&s.session_id, "again");
    if s.result != "mode: auto" {
        fatal!(t, "next turn: {s:?}");
    }

    // A mode Claude Code does not start in: the session says the one it runs in.
    let s = start("default", &["--mode", "dontAsk"]);
    eventually(t, secs(10), "the mode it runs in", || mode(&s.session_id) == "default");

    // None chosen: full access, Aide's gate deciding, as before ("": the
    // agent's default).
    let m = mode(&start("bypassPermissions", &[]).session_id);
    if !m.is_empty() {
        fatal!(t, "none chosen reads back {m:?}");
    }
}
