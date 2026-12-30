use aide_e2e::*;

/// Sessions that run at the same time get port blocks of their own, for
/// their dev servers; a session keeps its block when its agent starts again
/// after aided restarts, and an archived session's block goes to the next
/// session.
pub fn TestSessionPorts(t: &T) {
    let w = OwnerMac::fake(t);
    // A variable of the agent's environment, from the turn's reply
    // "name=value".
    let value = |s: &SessionJson, name: &str| match s.result.split_once('=') {
        Some((n, v)) if n == name && s.status == "idle" => v.to_string(),
        _ => fatal!(t, "{name}: {s:?}"),
    };
    let env = |id: &str, name: &str| value(&w.turn(id, &format!("env {name}")), name);
    let start = |prompt: &str| {
        let s = w.run_session(MINUTE, &["--prompt", prompt]);
        let base = value(&s, "AIDE_PORT_BASE");
        let base: u32 = base.parse().or_fatal(t, format_args!("AIDE_PORT_BASE={base}"));
        (s.session_id, base)
    };

    // Two sessions started together, both turns running at once.
    let two = std::thread::scope(|s| {
        [(); 2].map(|_| s.spawn(|| start("sleep 1s\nenv AIDE_PORT_BASE"))).map(|h| h.join().unwrap())
    });
    for (id, base) in &two {
        if *base < 1024 || base + 10 > 32768 {
            fatal!(t, "AIDE_PORT_BASE={base}: outside 1024-32767");
        }
        for (name, want) in [("AIDE_PORT_COUNT", "10".into()), ("AIDE_WORKTREE", w.worktree(id))] {
            let got = env(id, name);
            if got != want {
                fatal!(t, "{name}={got:?}, want {want:?}");
            }
        }
    }
    let (a, b) = (two[0].1, two[1].1);
    if a.abs_diff(b) < 10 {
        fatal!(t, "overlapping blocks: {a}+10 and {b}+10");
    }

    // aided restarts: the next turn's agent starts again, with the same
    // block.
    w.restart_owner(false);
    for (id, base) in &two {
        let got = env(id, "AIDE_PORT_BASE");
        if got != base.to_string() {
            fatal!(t, "session {id} after the restart: AIDE_PORT_BASE={got}, want {base}");
        }
    }

    // Archiving frees the block: the next session gets it.
    w.cli_ok(MINUTE, &["session", "archive", &two[0].0]);
    let (_, got) = start("env AIDE_PORT_BASE");
    if got != a {
        fatal!(t, "new session's AIDE_PORT_BASE={got}, want the archived session's {a}");
    }
}
