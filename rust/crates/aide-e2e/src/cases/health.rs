use std::sync::Arc;

use aide_e2e::*;
use mv1::{AgentProblem, AgentStatus, MachineProblem, MachineProblemKind, MachineStatus};

/// How many processes this user runs, as the system limits them.
#[track_caller]
pub fn user_processes(t: &T) -> u32 {
    let uid = run(t, NO_ENV, secs(10), "id", &["-u"]).stdout;
    let r = run(t, NO_ENV, secs(30), "ps", &["-U", uid.trim(), "-o", "pid="]);
    if r.code != 0 {
        fatal!(t, "ps: {r:?}");
    }
    r.stdout.split_whitespace().count() as u32
}

/// Starts an app ("Zombie Maker", "僵尸制造机" in Chinese) that forks n
/// children and never reaps them, as the app that once filled a user's Mac
/// with 2232 of them did; it holds them until the test kills it.
#[track_caller]
fn zombies(t: &T, n: u32) -> Arc<Proc> {
    let contents = join(&[&t.temp_dir(), "ZombieMaker.app", "Contents"]);
    let info = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict><key>CFBundleName</key><string>Zombie Maker</string></dict></plist>"#;
    write(t, &join(&[&contents, "Info.plist"]), info);
    let named = r#""CFBundleDisplayName" = "僵尸制造机";"#;
    write(t, &join(&[&contents, "Resources", "zh-Hans.lproj", "InfoPlist.strings"]), named);
    // Its program is a copy of sleep (signed again, or it won't run). The
    // shell forks the children, then becomes it; they end once it has.
    let bin = join(&[&contents, "MacOS", "zombies"]);
    write(t, &bin, "");
    std::fs::copy("/bin/sleep", &bin).or_fatal(t, "copy sleep");
    let r = run(t, NO_ENV, MINUTE, "codesign", &["-f", "-s", "-", &bin]);
    if r.code != 0 {
        fatal!(t, "codesign: {r:?}");
    }
    let script = format!(r#"i=0; while [ $i -lt {n} ]; do /bin/sleep 2 & i=$((i+1)); done; echo ready; exec "$0" 600"#);
    start(t, "zombies", NO_ENV, "/bin/sh", &["-c", &script, &bin])
}

/// The owner's computer, whose agent may use Codex alone.
#[track_caller]
fn with_codex(t: &T, env: &[&str]) -> OwnerMac {
    let grant = Some(lv1::GrantSpec { agents: vec!["codex".into()], ..Default::default() });
    OwnerMac::with(t, Setup { env: strings(env), grant, ..Setup::default() })
}

/// The machine's status, as the app lists it.
fn status(w: &OwnerMac) -> Option<MachineStatus> {
    w.machines()?.into_iter().next()?.status.into_option()
}

/// Waits until Codex on the machine is as ok says.
#[track_caller]
fn codex(w: &OwnerMac, within: std::time::Duration, what: &str, ok: impl Fn(&AgentStatus) -> bool) {
    eventually(&w.t, within, what, || status(w).is_some_and(|s| s.agents.iter().any(|a| a.name == "codex" && ok(a))));
}

/// The owner's Mac runs out of processes. Its machine says so (and names what
/// holds them) to every screen, says why each coding agent can't run instead
/// of calling it not installed, tells an agent starting a session there why it
/// can't, and recovers by itself once the culprit quits.
pub fn TestOutOfProcesses(t: &T) {
    if !cfg!(target_os = "macos") {
        t.skip("e2e on macOS");
    }
    let bin = join(&[&t.temp_dir(), "codex"]);
    write_script(
        t,
        &bin,
        "#!/bin/sh\ncase \"$1\" in --version) echo 'codex-cli 0.48.0';; login) echo 'Logged in';; esac\n",
    );
    let w = with_codex(t, &[&format!("AIDE_CODEX_BIN={bin}")]);
    let _ = w.app().check_agents(Default::default());
    codex(&w, secs(30), "codex available", |a| a.available);

    // Its aided may start 80 more processes than this user runs now (only
    // it: the user's other programs keep the system's limit, far above)…
    *w.nproc.lock().unwrap() = user_processes(t) + 80;
    w.restart_owner(false);
    let full = |p: &&MachineProblem| p.kind == MachineProblemKind::MACHINE_PROBLEM_KIND_PROCESSES && p.used >= p.limit;

    // …until a program that never reaps its children holds them all.
    let culprit = zombies(t, 200);
    eventually(t, secs(20), "the zombies are there", || culprit.output().contains("ready"));
    let mut p = MachineProblem::default();
    eventually(t, secs(40), "the machine says it can't start programs", || {
        let found = status(&w).and_then(|s| s.problems.iter().rfind(full).cloned());
        p = found.clone().unwrap_or_default();
        found.is_some()
    });
    // It names the app holding the most as the owner sees it (this one,
    // unless one on this computer holds even more).
    if p.culprit.is_empty()
        || p.culprit_count < 150
        || p.culprit_count == 200 && !["僵尸制造机", "Zombie Maker"].contains(&p.culprit.as_str())
    {
        fatal!(t, "the problem: {p:?}");
    }
    let _ = w.app().check_agents(Default::default());
    codex(&w, secs(40), "codex can't run for want of processes", |a| {
        !a.available && !a.checking && a.problem == AgentProblem::AGENT_PROBLEM_NO_PROCESSES && a.binary == bin
    });
    // An agent sending it a session is told why it can't start, and what to do.
    let (_, r) = w.start_session(MINUTE, &["--agent", "codex", "--prompt", "hi"]);
    if r.code == 0
        || !r.stdout.contains("this machine can't start programs now: the user's processes are at their limit")
        || !r.stdout.contains("start the session on another machine")
    {
        fatal!(t, "start while out of processes: {r:?}");
    }
    let diag = w.app().get_diagnostics(Default::default()).or_fatal(t, "diagnostics").text;
    if !diag.contains(&format!("not reaped, under {}", p.culprit)) || !diag.contains("cannot run (out of processes)") {
        fatal!(t, "diagnostics:\n{diag}");
    }

    // The culprit quits: the problem goes, and codex is checked again by itself.
    culprit.kill();
    eventually(t, MINUTE, "the machine recovers", || {
        status(&w).is_some_and(|s| s.problems.iter().find(full).is_none())
    });
    codex(&w, secs(40), "codex is available again", |a| a.available);
}

/// aided runs with launchd's bare PATH, so it reads the login shell's. A
/// coding agent installed where only that PATH reaches (a Node CLI and its
/// node, from nvm) is found and runs; with a login shell that hangs, the
/// machine says it can't read the PATH, and the agent says what is missing
/// instead of being not installed.
pub fn TestAgentsOnTheLoginShellsPath(t: &T) {
    let dir = t.temp_dir();
    let nvm = join(&[&dir, "nvm", "bin"]);
    std::fs::create_dir_all(&nvm).or_fatal(t, &nvm);
    let (bin, shell, slow) = (join(&[&nvm, "codex"]), join(&[&dir, "zsh"]), join(&[&dir, "slowsh"]));
    write_script(t, &join(&[&nvm, "aide-test-node"]), "#!/bin/sh\necho 'codex-cli 0.48.0'\n");
    write_script(t, &bin, "#!/usr/bin/env aide-test-node\n");
    write_script(t, &shell, &format!("#!/bin/sh\nprintf '__AIDE_PATH__%s' '{nvm}:/usr/bin:/bin'\n"));
    write_script(t, &slow, "#!/bin/sh\nexec sleep 60\n");

    let w = with_codex(
        t,
        &[&format!("AIDE_CODEX_BIN={bin}"), "PATH=/usr/bin:/bin:/usr/sbin:/sbin", &format!("SHELL={shell}")],
    );
    let _ = w.app().check_agents(Default::default());
    codex(&w, secs(30), "codex runs with node from the login shell's PATH", |a| a.available);

    // The login shell hangs: the PATH can't be read, and codex says node is
    // missing.
    w.daemon_env.lock().unwrap().push(format!("SHELL={slow}"));
    w.restart_owner(false);
    let _ = w.app().check_agents(Default::default());
    codex(&w, MINUTE, "codex says what it misses", |a| {
        !a.available
            && !a.checking
            && a.problem == AgentProblem::AGENT_PROBLEM_MISSING_RUNTIME
            && a.detail == "aide-test-node"
    });
    eventually(t, secs(30), "the machine says it can't read the PATH", || {
        let of = |p: &&MachineProblem| p.kind == MachineProblemKind::MACHINE_PROBLEM_KIND_SHELL_PATH;
        status(&w).is_some_and(|s| {
            s.problems.iter().find(of).is_some_and(|p| p.detail == "slowsh -lic did not finish within 10 s")
        })
    });
}
