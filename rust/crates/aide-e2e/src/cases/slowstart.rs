use std::process::Command;

use aide_e2e::*;

use super::push::Spool;

/// On a machine too busy to start sessions at their usual pace, a start is
/// slow, not failed; one that fails or is stopped leaves nothing in the way,
/// and keeps a task the agent never got for the next message. The agent that
/// asked and the owner's iPhone hear of a start that failed, and why, each
/// time it fails.
pub fn TestSlowStart(t: &T) {
    t.unix_only("its fake codex and git filter are shell scripts");
    let dir = t.temp_dir();
    let codex = join(&[&dir, "codex"]);
    let script = format!(
        r#"#!/bin/sh
case "$1" in
--version) echo "codex-cli 0.164.0";;
login) echo "Logged in using ChatGPT";;
*) [ -f {dir}/slow ] && export FAKE_CODEX_START_MS=35000
   FAKE_CODEX_FAIL_START={dir}/fail exec {} "$@";;
esac
"#,
        program(&bin_dir(t), "fakecodex")
    );
    write_script(t, &codex, &script);
    let w = OwnerMac::for_agents(t, &[format!("AIDE_CODEX_BIN={codex}")], &["codex"]);
    eventually(t, secs(30), "codex checked", || w.agent_status("codex").logged_in);
    let mark = |name: &str| write(t, &join(&[&dir, name]), "");
    let unmark = |name: &str| drop(std::fs::remove_file(join(&[&dir, name])));
    let start = |within, args: &[&str]| w.start_session(within, &concat(&["--agent", "codex"], args));
    // The session goes on with text, which has the agent say said.
    let goes_on = |t: &T, id: &str, text: &str, said: &str| {
        let (got, r) = w.send(MINUTE, id, text);
        if got.status != "idle" || got.result != said {
            fatal!(t, "after the next message: {r:?}");
        }
    };

    t.run("slow agent", |t| {
        // Codex answers thread/start after 35 s, past the 30 s it once had.
        mark("slow");
        let (s, r) = start(3 * MINUTE, &["--wait", "--prompt", "slow hello"]);
        unmark("slow");
        if s.status != "idle" || s.result != "done: slow hello" {
            fatal!(t, "start: {r:?}");
        }
    });
    t.run("failed start keeps the task", |t| {
        mark("fail");
        let id = start(MINUTE, &["--wait", "--prompt", "first task"]).0.session_id;
        eventually(t, secs(30), "start failed", || w.get(&id).status == "crashed");
        goes_on(t, &id, "go on", "done: first task\n\ngo on");
    });
    t.run("checkout stopped halfway", |t| {
        // A repository whose worktrees git adds itself (per-worktree config),
        // with a checkout that stalls while dir/stall exists.
        let smudge = format!("sh -c 'touch {dir}/smudging; while [ -f {dir}/stall ]; do sleep 0.1; done; cat'");
        for (key, value) in [
            ("extensions.worktreeConfig", "true"),
            ("filter.slow.smudge", &smudge),
            ("filter.slow.clean", "cat"),
            ("filter.slow.required", "true"),
        ] {
            git(t, &w.repo, &["config", key, value]);
        }
        write(t, &join(&[&w.repo, ".git", "info", "attributes"]), "README.md filter=slow\n");
        mark("stall");
        let (s, r) = start(MINUTE, &["--prompt", "never runs"]);
        if r.code != 0 {
            fatal!(t, "start: {r:?}");
        }
        let id = s.session_id.as_str();
        eventually(t, MINUTE, "checkout under way", || exists(&join(&[&dir, "smudging"])));
        w.cli(secs(30), &["session", "interrupt", id]).must(t, "interrupt", 0, &[]);
        eventually(t, secs(30), "start stopped", || w.get(id).status == "idle");
        let wt = w.worktree(id);
        if exists(&wt) {
            fatal!(t, "half checkout left at {wt}");
        }
        let branch = format!("aide/{id}");
        let found = Command::new("git").args(["-C", &w.repo, "rev-parse", "--verify", "-q", &branch]).output();
        if found.or_fatal(t, "git rev-parse").status.success() {
            t.fatal("its branch was left behind");
        }
        unmark("stall");
        goes_on(t, id, "now run", "done: now run");
        let st = git(t, &wt, &["status", "--porcelain"]);
        if st.contains("README.md") {
            fatal!(t, "the worktree is not a clean checkout: {st:?}");
        }
    });
    t.run("failed start is told, and why", |t| {
        let spool = Spool::new(t, &w);
        spool.register(t, &w, secs(30), &["failure"]);
        // Waits for the session's next news and notice: both say the start
        // failed, with what Codex did.
        let told = |id: &str| {
            loop {
                let m = w.wait_message();
                w.ack(&[m["id"].as_str().unwrap_or_default()]);
                if m["news"]["session_id"] != id {
                    continue; // of the sessions before
                }
                if m["news"]["kind"] != "failure"
                    || m["news"]["failure"] != "start_failed"
                    || !m["text"].as_str().is_some_and(|x| x.contains("codex exited"))
                {
                    fatal!(t, "news of the failed start: {m}");
                }
                break;
            }
            eventually(t, secs(30), "a notice of the failed start", || {
                let Some(n) = spool.read(t).into_iter().find(|n| n.session_id == id) else { return false };
                if n.kind != "failure"
                    || n.failure != sv1::FailureKind::FAILURE_KIND_START_FAILED
                    || !n.failure_message.contains("codex exited")
                {
                    fatal!(t, "notice of the failed start: {n:?}");
                }
                true
            });
        };
        mark("fail");
        let (s, r) = start(MINUTE, &["--prompt", "third task"]);
        if s.session_id.is_empty() {
            fatal!(t, "start: {r:?}");
        }
        told(&s.session_id);
        mark("fail");
        w.cli(MINUTE, &["session", "send", &s.session_id, "--message", "again"]).must(t, "send", 0, &[]);
        told(&s.session_id);
    });
}
