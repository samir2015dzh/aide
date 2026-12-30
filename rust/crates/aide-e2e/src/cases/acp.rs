use aide_e2e::program::repo_root;
use aide_e2e::*;
use sha2::{Digest, Sha256};

/// ACP agents (Gemini and Cursor, played by a scripted agent that speaks real
/// ACP) through the real relay, owner daemon and agent CLI: discovery, tool
/// calls into the worktree, follow-up turns, cancel, and resume after a
/// daemon restart.
pub fn TestACPAgents(t: &T) {
    t.unix_only("its fake Cursor is a shell script");
    // Cursor needs `authenticate` and accepts one model, like the real CLI's
    // login and model checks.
    let (fake, scripts) = (fake(t, "fakeacp"), t.temp_dir());
    let cursor = join(&[&scripts, "cursor-agent"]);
    let script = format!("#!/bin/sh\nFAKE_ACP_AUTH=cursor_login FAKE_ACP_MODELS=fast-model exec {fake} \"$@\"\n");
    write_script(t, &cursor, &script);
    // The owner grants this agent Gemini and Cursor only.
    let env = [
        format!("AIDE_GEMINI_BIN={fake}"),
        format!("AIDE_CURSOR_BIN={cursor}"),
        format!("FAKE_ACP_STATE={}", join(&[&scripts, "fakeacp"])),
    ];
    let w = OwnerMac::with_agents(t, &env, &["gemini", "cursor"]);

    // Discovery: the project lists the installed ACP agents this agent may
    // use, and not the ones outside its grant.
    let r = w.cli(secs(30), &["project", "list"]);
    if ["owner-mac/demo", "gemini", "cursor"].iter().any(|x| !r.stdout.contains(x)) || r.stdout.contains("claude") {
        fatal!(t, "projects: {r:?}");
    }

    // Turn 1: a message, a file write and a shell command in the worktree.
    let prompt = "say working on it\nwrite hello.txt hello from gemini\nshell echo shell-ran > ran.txt\nsay done";
    let s = w.run_session(MINUTE, &["--agent", "gemini", "--prompt", prompt]);
    let id = &s.session_id;
    if !s.all.to_string().contains("done") {
        fatal!(t, "turn result: {s:?}");
    }
    let d = w.diff(id);
    if !d.contains("+hello from gemini") || !d.contains("+shell-ran") {
        fatal!(t, "diff: {d}");
    }
    if exists(&join(&[&w.repo, "hello.txt"])) {
        fatal!(t, "the agent wrote into the owner's working tree");
    }
    let events = || w.cli(secs(30), &["session", "events", id, "--limit", "1000"]).stdout;
    let log = events();
    for want in ["working on it", "Write hello.txt", "echo shell-ran"] {
        if !log.contains(want) {
            fatal!(t, "the events lack {want:?}:\n{log}");
        }
    }
    // Turn 2 continues the same ACP session.
    let history = |turns: u32| {
        let r = w.cli(MINUTE, &["session", "send", id, "--wait", "--message", "history"]);
        if r.code != 0 || !r.stdout.contains(&format!("history: {turns} turns")) {
            fatal!(t, "not {turns} turns: {r:?}\n{}", w.owner().output());
        }
    };
    history(2);

    // Attachments (工单 #91): a text file, a recording and an image, sent
    // with a prompt, reach the agent byte for byte: each as a link to the
    // file saved on the machine, which it reads (this Gemini takes no images
    // inline).
    let shot = repo_root().join("apps/desktop/resources/menuBarIconTemplate.png");
    let shot = std::fs::read(shot).or_fatal(t, "an image");
    let files: [(&str, &[u8]); 3] = [
        ("notes.txt", b"the secret is 4217\n"),
        ("memo.wav", b"RIFF\x24\x00\x00\x00WAVEfmt fake"),
        ("shot.png", &shot),
    ];
    let mut args = strings(&["--agent", "gemini", "--wait", "--prompt", "files"]);
    for (name, data) in files {
        let path = join(&[&scripts, name]);
        write(t, &path, data);
        args.extend(["-f".into(), path]);
    }
    let (_, r) = w.start_session(MINUTE, &args);
    for (name, data) in files {
        let sum: String = Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect();
        if !r.stdout.contains(&format!("link {name} ")) || !r.stdout.contains(&sum[..12]) {
            fatal!(t, "attachment {name} did not reach the agent: {r:?}");
        }
    }

    // Cursor: authenticate and model selection.
    w.run_session(MINUTE, &["--agent", "cursor", "--model", "fast-model", "--prompt", "say from cursor"]);
    let (s, r) =
        w.start_session(MINUTE, &["--agent", "cursor", "--model", "no-such-model", "--wait", "--prompt", "say x"]);
    if r.code != 5
        || !r.stdout.contains("no-such-model")
        || s.last_failure.is_none_or(|f| f.kind != "model_unavailable")
    {
        fatal!(t, "unknown model must fail as model_unavailable: {r:?}");
    }
    let (_, r) = w.start_session(MINUTE, &["--agent", "codex", "--prompt", "say x"]);
    if r.code != 3 {
        fatal!(t, "agent outside the grant: {r:?}");
    }

    // Interrupt a running turn: the session stays, idle.
    let (long, _) = w.start_session(secs(30), &["--agent", "gemini", "--prompt", "say starting\nsleep 60s"]);
    w.wait_status(&long.session_id, "running");
    w.cli_ok(secs(30), &["session", "interrupt", &long.session_id]);
    w.wait_status(&long.session_id, "idle");

    // The agent process dies in the middle of a turn: the turn is
    // interrupted (exit 7, retryable) and the next message resumes the same
    // ACP session (session/load) with its history.
    let (_, r) = w.send(MINUTE, id, "write partial.txt half done\ncrash");
    if r.code != 7 || !r.stdout.contains("agent_crashed") {
        fatal!(t, "crash: {r:?}");
    }
    let d = w.cli(secs(30), &["session", "diff", id, "--turn", "3"]);
    if !d.stdout.contains("+half done") {
        fatal!(t, "the interrupted turn's work: {d:?}");
    }
    history(4);

    // Restart the daemon: the idle session resumes its ACP session
    // (session/load) on the next message, with its history intact.
    w.restart_owner(false);
    history(5);
    let log = events();
    if log.contains("replayed") {
        fatal!(t, "the replayed history was logged as new events:\n{log}");
    }
}

/// Antigravity uses Google's separate ACP server. Its registered name through
/// the relay, owner and CLI, including permission-gated edits and resume; as
/// well with the one installed here (AIDE_REAL_CLI=1).
pub fn TestAntigravityACP(t: &T) {
    let run = |t: &T, real: bool| {
        let env = if real {
            if env("AIDE_REAL_CLI").as_deref() != Some("1") {
                t.skip("set AIDE_REAL_CLI=1");
            }
            vec![]
        } else {
            vec![
                format!("GEMINI_HOME={}", antigravity_home(t)),
                format!("AIDE_ANTIGRAVITY_BIN={}", fake(t, "fakeacp")),
                format!("FAKE_ACP_STATE={}", t.temp_dir()),
                "FAKE_ACP_RESUME=resume".into(),
                "FAKE_ACP_REQUIRE_MODE=1".into(),
            ]
        };
        let w = OwnerMac::with_agents(t, &env, &["antigravity"]);
        if real {
            w.check_agents();
            let a = w.wait_agent(MINUTE, "antigravity checked", "antigravity", |a| {
                !a.name.is_empty() && !a.checking && a.checked_at.is_set()
            });
            // Unconfirmed is no sign-out (工单 #180): its session says.
            if !a.available || !a.logged_in && !a.login_unconfirmed {
                t.skip(format_args!("Antigravity ACP not ready: {a:?}"));
            }
        }
        let r = w.cli(secs(30), &["project", "list"]);
        if r.code != 0 || !r.stdout.contains("antigravity") {
            fatal!(t, "discovery: {r:?}");
        }
        let prompt = if real {
            "Create agy.txt containing exactly official-acp. Then run the shell command echo acp-shell-ok. Reply done. Do not make any other changes."
        } else {
            "write agy.txt official-acp\nshell echo acp-shell-ok\nsay done"
        };
        let id = w.run_session(secs(180), &["--agent", "antigravity", "--prompt", prompt]).session_id;
        let d = w.diff(&id);
        if !d.contains("+official-acp") {
            fatal!(t, "diff: {d}");
        }
        if exists(&join(&[&w.repo, "agy.txt"])) {
            fatal!(t, "modified the owner's checkout");
        }
        let e = w.cli(secs(30), &["session", "events", &id, "--limit", "1000"]);
        if !e.stdout.contains("acp-shell-ok") {
            fatal!(t, "tool output: {e:?}");
        }
        let turn = |want: &str| {
            let ask = "What file did you just create? Reply with only its file name, without using any tools.";
            let (ask, want) = if real { (ask, "agy.txt") } else { ("history", want) };
            let r = w.cli(secs(180), &["session", "send", &id, "--wait", "--message", ask]);
            if r.code != 0 || !r.stdout.contains(want) {
                fatal!(t, "not {want}: {r:?}");
            }
        };
        turn("history: 2 turns");
        w.restart_owner(false);
        turn("history: 3 turns");
    };
    t.run("scripted", |t| run(t, false));
    t.run("real", |t| run(t, true));
}

/// Someone with only the DSH Desktop app (no `dsh` on PATH) can use DeepSeek
/// Harness: aided runs the dsh the app keeps, as the app does (its executable
/// as Node on its CLI script).
pub fn TestDeepSeekFromDesktopApp(t: &T) {
    t.unix_only("it reads a macOS app bundle");
    for p in ["/opt/homebrew/bin/dsh", "/usr/local/bin/dsh"] {
        if exists(p) {
            t.skip(format_args!("{p} is installed, and is found first"));
        }
    }
    let home = t.temp_dir();
    let app = join(&[&home, "Applications/DSH Desktop.app/Contents"]);
    let cli = join(&[&app, "Resources/app.asar.unpacked/lib/desktop-cli.js"]);
    write(t, &cli, "");
    let exe = join(&[&app, "MacOS/DSH Desktop"]);
    let script = format!(
        r#"#!/bin/sh
[ "$ELECTRON_RUN_AS_NODE" = 1 ] && [ "$1" = "{cli}" ] || {{ echo 'not run as Node on its CLI' >&2; exit 3; }}
shift
[ "$1 $2" = '--profile acp' ] && shift 2
exec "{}" "$@"
"#,
        fake(t, "fakeacp")
    );
    std::fs::create_dir_all(join(&[&app, "MacOS"])).or_fatal(t, &app);
    write_script(t, &exe, &script);
    let home = format!("HOME={home}");
    says_hello(t, "deepseek", &[&home, "PATH=/usr/bin:/bin"]);
}

/// CodeBuddy Code installed as its npm package puts `codebuddy` on PATH;
/// aided finds it there and starts it as an ACP agent.
pub fn TestCodeBuddy(t: &T) {
    t.unix_only("its fake CodeBuddy is a shell script");
    let bin = t.temp_dir();
    let script = format!("#!/bin/sh\n[ \"$1\" = --acp ] && shift\nexec \"{}\" \"$@\"\n", fake(t, "fakeacp"));
    write_script(t, &join(&[&bin, "codebuddy"]), &script);
    says_hello(t, "codebuddy", &[&format!("PATH={bin}:/usr/bin:/bin")]);
}

/// An agent that a machine with env finds by itself is listed, and runs a
/// session.
fn says_hello(t: &T, agent: &str, env: &[&str]) {
    // Claude Code is not here, whatever this computer has: the login
    // shell's PATH would find it, and its checks would still be writing
    // into home when the test removes it.
    let claude = format!("AIDE_CLAUDE_BIN={}", join(&[&t.temp_dir(), "claude"]));
    let state = format!("FAKE_ACP_STATE={}", t.temp_dir());
    let w = OwnerMac::with_agents(t, &concat(env, &["SHELL=/bin/sh", &state, &claude]), &[agent]);
    let r = w.cli(secs(30), &["project", "list"]);
    if !r.stdout.contains(agent) {
        fatal!(t, "projects: {r:?}");
    }
    let hello = format!("hello from {agent}");
    let s = w.run_session(MINUTE, &["--agent", agent, "--prompt", &format!("say {hello}")]);
    if !s.all.to_string().contains(&hello) {
        fatal!(t, "{agent} session: {s:?}");
    }
}
