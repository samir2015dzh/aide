//! Chaos tests drive this machine's real Codex through real binaries and
//! inject real faults: killed agent and daemon processes, a relay restart,
//! a provider outage, a missing login, concurrent sessions, and an agent
//! that rewrites git history. After each one the invariants in
//! `check_sessions` and `finish` must hold. Run with `make e2e-chaos` (costs
//! a few Codex turns per test).

use std::collections::BTreeSet;
use std::process::Command;
use std::sync::Arc;
use std::time::Instant;

use aide_e2e::program::kill_process;
use aide_e2e::*;

#[track_caller]
fn chaos_owner(t: &T, env: &[&str], args: &[&str]) -> Arc<OwnerMac> {
    if aide_e2e::env("AIDE_CHAOS").as_deref() != Some("1") {
        t.skip("set AIDE_CHAOS=1 to run against this machine's real Codex");
    }
    let grant = Some(lv1::GrantSpec { agents: strings(&["codex"]), ..Default::default() });
    let w = Arc::new(OwnerMac::with(t, Setup { env: strings(env), args: strings(args), grant, ..Setup::default() }));
    let of = w.clone();
    t.cleanup(move || finish(&of));
    w
}

/// Stops the daemon and checks that nothing it started outlives it and that
/// the audit log verifies.
fn finish(w: &OwnerMac) {
    let t = &w.t;
    w.owner().stop();
    let data = join(&[&w.tmp, "owner-mac"]);
    let end = Instant::now() + secs(15);
    loop {
        let left = procs_in(&data);
        if left.is_empty() {
            break;
        }
        if Instant::now() > end {
            error!(t, "processes left after the daemon stopped: {left:?}");
            left.iter().for_each(|(pid, _)| kill_process(*pid));
            break;
        }
        std::thread::sleep(millis(200));
    }
    let r = run(t, NO_ENV, MINUTE, &w.program("aided"), &["audit-verify", "--data-dir", &data]);
    if r.code != 0 || !r.stdout.contains("audit log ok") {
        error!(t, "audit-verify: {r:?}");
    }
    t.log(format_args!("audit: {}", r.stdout.trim()));
}

/// The processes whose working directory is dir or under it: pid and command.
fn procs_in(dir: &str) -> Vec<(u32, String)> {
    let dir = aide_base::paths::real(dir).unwrap_or_default();
    let out = Command::new("lsof").args(["-w", "-d", "cwd", "-Fpcn"]).output().map(|o| o.stdout).unwrap_or_default();
    let (mut found, mut now) = (vec![], (0, String::new()));
    for l in String::from_utf8_lossy(&out).lines() {
        match l.split_at_checked(1) {
            Some(("p", pid)) => now.0 = pid.parse().unwrap_or(0),
            Some(("c", cmd)) => now.1 = cmd.into(),
            Some(("n", cwd)) if std::path::Path::new(cwd).starts_with(&dir) => found.push(now.clone()),
            _ => {}
        }
    }
    found
}

fn runs_in(dir: &str, cmd: &str) -> bool {
    procs_in(dir).iter().any(|p| p.1 == cmd)
}

/// The agent CLI sends a message in the background and waits for its turn.
#[track_caller]
fn waiter(w: &OwnerMac, id: &str, text: &str) -> Arc<Proc> {
    let args = ["session", "send", id, "--wait", "-o", "json", "--message", text];
    let p = start(&w.t, "waiting cli", &w.cli_env, &w.program("aide"), &args);
    w.log(&p);
    p
}

/// Starts a Codex session and waits for its first turn.
#[track_caller]
fn codex_session(w: &OwnerMac, prompt: &str) -> String {
    let (s, r) = w.start_session(10 * MINUTE, &["--agent", "codex", "--wait", "--prompt", prompt]);
    if r.code != 0 || s.status != "idle" {
        w.t.fatal(format_args!("start: {r:?}"));
    }
    s.session_id
}

/// The session's next turn; what it said, if it ended well.
#[track_caller]
fn turn(w: &OwnerMac, id: &str, text: &str) -> String {
    let (_, r) = w.send(10 * MINUTE, id, text);
    r.must(&w.t, format_args!("the turn {text:?}"), 0, &[]).stdout
}

/// Whether the events' sequence numbers are 1, 2, 3...
fn check_seqs(t: &T, id: &str, events: &[Value]) {
    if let Some((i, e)) = events.iter().enumerate().find(|(i, e)| e["seq"] != i + 1) {
        error!(t, "{id}: event {} has seq {} (gap or duplicate)", i + 1, e["seq"]);
    }
}

/// Verifies what must hold for every session after any fault: a settled
/// status, an event log with contiguous sequence numbers and a result for
/// every turn that ran to the end, a diff equal to git's, and for idle
/// sessions a worktree whose state is exactly the session head.
fn check_sessions(w: &OwnerMac, ids: &[&str]) {
    let t = &w.t;
    for id in ids {
        let status = w.get(id).status;
        if ["running", "preparing", "queued"].contains(&status.as_str()) {
            error!(t, "{id}: not settled: {status}");
        }
        let events = w.events(id);
        check_seqs(t, id, &events);
        let turns = |kind: &str| {
            let of = events.iter().filter(|e| e["type"] == kind);
            of.map(|e| e["turn"].as_i64().unwrap_or(0)).collect::<Vec<_>>()
        };
        let (started, completed) = (BTreeSet::from_iter(turns("turn_started")), turns("turn_completed"));
        for n in &started {
            let ends = completed.iter().filter(|c| *c == n).count();
            if ends > 1 {
                error!(t, "{id}: turn {n} completed {ends} times");
            }
            // Only the last turn may lack a result, when the daemon died
            // under it or it was canceled.
            if ends == 0 && (Some(n) != started.last() || status == "idle") {
                error!(t, "{id}: turn {n} has no result");
            }
        }
        let r = w.cli(MINUTE, &["session", "diff", id, "-o", "json"]);
        let d = r.json();
        let (base, head) = (text(&d["base_commit"]), text(&d["head_commit"]));
        if base.is_empty() || head.is_empty() {
            error!(t, "{id}: diff: {r:?}");
            continue;
        }
        if git(t, &w.repo, &["diff", "--binary", base, head]) != text(&d["diff"]).trim() {
            error!(t, "{id}: session diff differs from git diff {base}..{head}");
        }
        if status == "idle" {
            let wt = w.worktree(id);
            let changes = git(t, &wt, &["status", "--porcelain"]);
            if !changes.is_empty() {
                error!(t, "{id}: idle worktree has changes outside the session's commits:\n{changes}");
            }
            // The agent may sit on another branch; its files must still be
            // exactly the session head's.
            let tree = |of: &str| git(t, &wt, &["rev-parse", &format!("{of}^{{tree}}")]);
            if tree("HEAD") != tree(head) {
                let on = git(t, &wt, &["rev-parse", "--abbrev-ref", "HEAD"]);
                error!(
                    t,
                    "{id}: worktree (on {on}) differs from the session head {head}: the agent's work is not on the session branch"
                );
            }
        }
    }
    let now = git(t, &w.repo, &["rev-parse", "HEAD"]);
    if now != w.repo_head {
        error!(t, "the owner's HEAD moved: {now}");
    }
    let changes = git(t, &w.repo, &["status", "--porcelain"]);
    if !changes.is_empty() {
        error!(t, "the owner's working tree changed:\n{changes}");
    }
}

/// 1. The Codex process is killed while one of its tools runs.
pub fn TestChaosAgentKilledMidTool(t: &T) {
    let w = chaos_owner(t, &[], &[]);
    let id = codex_session(&w, "Create a file named note.txt containing the word alpha. Then reply with: ready");
    let wt = w.worktree(&id);
    let cli =
        waiter(&w, &id, "Run exactly this shell command and wait for it to finish: sleep 120 ; then reply with: slept");
    eventually(t, 5 * MINUTE, "sleep running in the worktree", || runs_in(&wt, "sleep"));
    for (pid, _) in procs_in(&wt).iter().filter(|p| p.1 == "codex") {
        t.log(format_args!("kill -9 codex pid {pid}"));
        kill_process(*pid);
    }
    let code = cli.wait(t, 2 * MINUTE);
    if code != 7 || !cli.output().contains("agent_crashed") {
        fatal!(t, "waiting CLI exit {code}:\n{}", cli.output());
    }
    eventually(t, secs(15), "the killed agent's tools are gone", || procs_in(&wt).is_empty());
    let status = w.get(&id).status;
    if status != "crashed" {
        fatal!(t, "status {status}");
    }
    let said = turn(
        &w,
        &id,
        "Your previous turn was cut off. Which file did you create in the first turn? Reply with only the file name.",
    );
    if !said.contains("note.txt") {
        fatal!(t, "resume after the crash: {said}");
    }
    check_sessions(&w, &[&id]);
}

/// 2. A tool runs silently for longer than the idle window.
pub fn TestChaosLongSilentTool(t: &T) {
    let w = chaos_owner(t, &[], &["--idle-timeout", "40s"]);
    let began = Instant::now();
    let prompt = "Run exactly this shell command and wait for it to finish (it takes about 70 seconds): sleep 70 && echo tool-finished . Then reply with the command's output only.";
    let (s, r) = w.start_session(10 * MINUTE, &["--agent", "codex", "--wait", "--prompt", prompt]);
    let took = began.elapsed();
    let events = w.events(&s.session_id);
    let tools = events.iter().filter(|e| e["type"] == "tool_call");
    let tools: Vec<String> = tools.map(|e| format!("{}: {}", e["name"], e["summary"])).collect();
    t.log(format_args!("took {took:?}; tools: {tools:?}"));
    if r.code != 0 || !r.stdout.contains("tool-finished") || took < secs(65) {
        fatal!(t, "long tool: {r:?}");
    }
    check_sessions(&w, &[&s.session_id]);
}

/// 3. The provider cannot be reached (all HTTPS through a dead proxy), then
///    comes back. Codex 0.162 never gives up: it keeps reporting
///    "Reconnecting... waiting for network". Those retries are not progress, so
///    the idle window (shortened here from 15m) ends the turn as a network
///    failure.
pub fn TestChaosProviderOutage(t: &T) {
    let dead = ["HTTPS_PROXY", "HTTP_PROXY", "ALL_PROXY"].map(|v| format!("{v}=http://127.0.0.1:9"));
    let w = chaos_owner(t, &dead.each_ref().map(|v| v.as_str()), &["--idle-timeout", "3m"]);
    let began = Instant::now();
    let (s, r) = w.start_session(15 * MINUTE, &["--agent", "codex", "--wait", "--prompt", "Reply with exactly: ok"]);
    let (took, failure, id) = (began.elapsed(), s.last_failure, &s.session_id);
    t.log(format_args!("outage turn ended after {took:?} with exit {}: {failure:?}", r.code));
    if r.code != 7 || !failure.is_some_and(|f| f.kind == "network") || took > 6 * MINUTE {
        fatal!(t, "outage: {r:?}");
    }
    let log = w.cli(MINUTE, &["session", "events", id, "--limit", "1000"]).stdout;
    if !log.contains("(network) Reconnecting") {
        error!(t, "the retries are not visible in the logs:\n{log}");
    }
    w.daemon_env.lock().unwrap().clear(); // the network is back
    w.restart_owner(false);
    let said = turn(&w, id, "Reply with exactly: back");
    if !said.contains("back") {
        fatal!(t, "after the outage: {said}");
    }
    check_sessions(&w, &[id]);
}

/// 4. The daemon is killed (-9) while Codex is editing files.
pub fn TestChaosDaemonKilledMidEdit(t: &T) {
    let w = chaos_owner(t, &[], &[]);
    let id = codex_session(&w, "Reply with exactly: ready");
    let wt = w.worktree(&id);
    let cli = waiter(
        &w,
        &id,
        "Create five files f1.txt to f5.txt. For each i from 1 to 5, write the number i into fi.txt with a shell command, then run sleep 5 before the next file. Then reply with: all done",
    );
    eventually(t, 5 * MINUTE, "f1.txt written", || exists(&join(&[&wt, "f1.txt"])));
    t.log(format_args!("kill -9 the daemon; agent processes: {:?}", procs_in(&wt)));
    w.restart_owner(true);
    eventually(t, secs(20), "the old daemon's agent processes are gone", || procs_in(&wt).is_empty());
    let code = cli.wait(t, 3 * MINUTE);
    if code != 7 {
        fatal!(t, "waiting CLI exit {code}:\n{}", cli.output());
    }
    let status = w.get(&id).status;
    if status != "crashed" {
        fatal!(t, "status {status}");
    }
    turn(
        &w,
        &id,
        "Your previous turn was cut off. Finish it: make sure f1.txt to f5.txt all exist and each contains its number, then reply with: all done",
    );
    for i in 1..=5 {
        let got = std::fs::read_to_string(join(&[&wt, &format!("f{i}.txt")]));
        if !got.as_ref().is_ok_and(|s| s.trim() == i.to_string()) {
            error!(t, "f{i}.txt: {got:?}");
        }
    }
    let n = w.cli(MINUTE, &["session", "diff", &id]).stdout.matches("+++ b/f").count();
    if n != 5 {
        error!(t, "diff has {n} of the 5 files");
    }
    check_sessions(&w, &[&id]);
}

/// 5. The agent commits, switches branches and rewrites history itself.
pub fn TestChaosAgentRewritesGit(t: &T) {
    let w = chaos_owner(t, &[], &[]);
    let id = codex_session(
        &w,
        "Create x.txt containing one, then commit it yourself with git (message: agent commit). Then reply with: done",
    );
    check_sessions(&w, &[&id]);
    for next in [
        "Create a new git branch named feature and switch to it, then create y.txt containing two. Do not commit. Reply with: done",
        "On the current branch run: git reset --hard HEAD~1 . Then create z.txt containing three. Reply with: done",
    ] {
        turn(&w, &id, next);
        check_sessions(&w, &[&id]);
    }
    let log = git(t, &w.worktree(&id), &["log", "--oneline", "--all", "--graph"]);
    t.log(format_args!("worktree log:\n{log}"));
}

/// 6. More sessions than slots on one repository at once.
pub fn TestChaosConcurrentSessions(t: &T) {
    let w = chaos_owner(t, &[], &["--max-sessions", "2"]);
    let ids: Vec<String> = (1..=4)
        .map(|i| {
            let prompt = format!("Create a file named c{i}.txt containing {i}. Then reply with: done");
            let (s, r) = w.start_session(MINUTE, &["--agent", "codex", "--prompt", &prompt]);
            r.must(t, format_args!("start {i}"), 0, &[]);
            s.session_id
        })
        .collect();
    eventually(t, 15 * MINUTE, "all four sessions idle", || ids.iter().all(|id| w.get(id).status == "idle"));
    // How many held a slot (preparing or running) at once, from the
    // daemon's own status timestamps.
    let mut edges: Vec<(jiff::Timestamp, i32)> = vec![];
    for id in &ids {
        let mut holds = false;
        for e in w.events(id).iter().filter(|e| e["type"] == "status") {
            let slot = e["status"] == "preparing" || e["status"] == "running";
            if slot != holds {
                edges.push((text(&e["ts"]).parse().or_fatal(t, "an event's time"), if slot { 1 } else { -1 }));
                holds = slot;
            }
        }
    }
    edges.sort(); // a slot freed at the same instant comes first
    let (mut held, mut most) = (0, 0);
    for (_, d) in edges {
        held += d;
        most = most.max(held);
    }
    t.log(format_args!("at most {most} sessions held a slot at once"));
    if most > 2 {
        error!(t, "{most} sessions ran at once with --max-sessions 2");
    }
    for (i, id) in (1..).zip(&ids) {
        let d = w.cli(MINUTE, &["session", "diff", id]).stdout;
        if d.matches("+++ b/").count() != 1 || !d.contains(&format!("+++ b/c{i}.txt")) {
            error!(t, "session {i} diff:\n{d}");
        }
    }
    check_sessions(&w, &ids.iter().map(String::as_str).collect::<Vec<_>>());
}

/// 7. The relay restarts while a CLI follows a running turn.
pub fn TestChaosRelayRestart(t: &T) {
    let w = chaos_owner(t, &[], &[]);
    let prompt = "Run exactly this shell command and wait for it: sleep 25 . Then create r.txt containing done. Then reply with: finished";
    let (s, r) = w.start_session(MINUTE, &["--agent", "codex", "--prompt", prompt]);
    r.must(t, "start", 0, &[]);
    let id = &s.session_id;
    eventually(t, 5 * MINUTE, "sleep running", || runs_in(&w.worktree(id), "sleep"));
    t.log("restarting the relay");
    let restarted = Instant::now();
    w.restart_relay();
    eventually(t, 10 * MINUTE, "turn 1 done", || w.get(id).status == "idle");
    t.log(format_args!("turn done {:?} after the relay restart", restarted.elapsed()));
    // Every event stored once, none missing, across the restart.
    let events = w.events(id);
    check_seqs(t, id, &events);
    let done = events.iter().filter(|e| e["type"] == "turn_completed").count();
    if done != 1 {
        error!(t, "turn 1 completed {done} times");
    }
    check_sessions(&w, &[id]);
}

/// 8. Codex is not logged in for the daemon's user.
pub fn TestChaosNotLoggedIn(t: &T) {
    let w = chaos_owner(t, &[&format!("CODEX_HOME={}", t.temp_dir())], &[]);
    let (s, r) = w.start_session(10 * MINUTE, &["--agent", "codex", "--wait", "--prompt", "Reply with exactly: ok"]);
    t.log(format_args!("exit {}, failure {:?}", r.code, s.last_failure));
    if r.code != 5 || !s.last_failure.is_some_and(|f| f.kind == "auth") || !r.both().contains("log in") {
        fatal!(t, "not logged in: {r:?}");
    }
    check_sessions(&w, &[&s.session_id]);
}
