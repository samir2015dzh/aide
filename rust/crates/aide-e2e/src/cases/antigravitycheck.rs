use std::time::{Instant, SystemTime};

use aide_e2e::*;
use mv1::AgentProblem::{AGENT_PROBLEM_FAILED, AGENT_PROBLEM_TIMED_OUT};

/// Antigravity's ACP server answers its check late now and then (工单 #201: a
/// cold start of 15 to 20 s on a busy machine). One check with no answer does
/// not show it unavailable, nor keep work from it: it shows as before, with
/// that check's failure (why, when, how many in a row); a few in a row show
/// "no answer". Stopped (it ends before answering, saying why), it shows so
/// at once; back, at once. Each change is in the machine's log with why, so
/// what the screen said and the log agree.
pub fn TestAntigravityCheckSteady(t: &T) {
    t.unix_only("its stand-in's start is scripted with a file");
    let start = join(&[&t.temp_dir(), "start"]);
    let env = [
        format!("GEMINI_HOME={}", antigravity_home(t)),
        format!("AIDE_ANTIGRAVITY_BIN={}", fake(t, "fakeacp")),
        format!("FAKE_ACP_STATE={}", t.temp_dir()),
        "FAKE_ACP_RESUME=resume".into(),
        format!("FAKE_ACP_START={start}"),
        // The check's bound, scaled down: a start of 5 s is past it.
        "AIDE_ACP_CHECK_TIMEOUT=2s".into(),
    ];
    let w = OwnerMac::with_agents(t, &env, &["antigravity"]);
    let status = || w.agent("antigravity");
    // Asks for a check on purpose (the owner's Check Again) and waits for the
    // status it ends with. One asked while the last is still reading the
    // agent's release channel joins it: asked again, as the owner would, but
    // not while one is under way (a busy computer takes 3 s for one): it may
    // end as this is asked, and there would be two.
    let check = |what: &str, ok: &dyn Fn(&mv1::AgentStatus) -> bool| {
        let before = time_of(&status().checked_at);
        let mut asked: Option<Instant> = None;
        w.wait_agent(secs(90), what, "antigravity", |a| {
            if !a.name.is_empty() && !a.checking && time_of(&a.checked_at) > before {
                return ok(a);
            }
            if asked.is_none_or(|at| !a.checking && at.elapsed() > secs(3)) {
                asked = Some(Instant::now());
                let req = lv1::CheckAgentsRequest { on_purpose: true, ..Default::default() };
                w.app().check_agents(req).or_fatal(t, "check the agents");
            }
            false
        })
    };
    // checked_at has whole seconds: the next check's is later.
    let next_second = || std::thread::sleep(millis(1100));
    w.wait_agent(secs(30), "antigravity checked", "antigravity", |a| a.available);
    next_second();

    // Late, twice: held, with why and when, and work still goes to it.
    write(t, &start, "sleep 5s");
    for i in 1..=2 {
        let a = check("a held check", &|a| a.last_failure.in_a_row == i);
        let f = &a.last_failure;
        if !a.available || !f.held || !f.reason.contains("no answer to ACP's handshake within 2s") || !f.at.is_set() {
            fatal!(t, "one check with no answer ({i}): {a:?}");
        }
        next_second();
    }
    w.run_session(MINUTE, &["--agent", "antigravity", "--prompt", "say still-works"]);
    // The third in a row: no answer (not "can't run"), and why.
    let a = check("no answer three times", &|a| !a.available);
    if a.problem != AGENT_PROBLEM_TIMED_OUT || a.last_failure.in_a_row != 3 || a.last_failure.held {
        fatal!(t, "no answer three times in a row: {a:?}");
    }
    let out = w.owner().output();
    if !out.contains("agent check failed; still shown as it was") || !out.contains("agent status changed") {
        fatal!(t, "the log does not say what the screen did:\n{out}");
    }

    // It answers: at once.
    std::fs::remove_file(&start).or_fatal(t, &start);
    next_second();
    let a = check("answering again", &|a| a.available);
    if a.last_failure.is_set() {
        fatal!(t, "answered again: {a:?}");
    }

    // Stopped: it ends before answering, saying why: shown at once, with why
    // and when, and logged.
    write(t, &start, "fail the ACP server was stopped");
    next_second();
    let a = check("stopped", &|a| !a.available);
    let f = &a.last_failure;
    if a.problem != AGENT_PROBLEM_FAILED || f.in_a_row != 1 || !f.reason.contains("the ACP server was stopped") {
        fatal!(t, "stopped: {a:?}");
    }
    if since(SystemTime::now(), &f.at) > MINUTE {
        fatal!(t, "its failure's time: {:?}", f.at);
    }
    let logged = |what: &str, words: [&str; 3]| {
        eventually(t, secs(10), what, || w.owner().output().lines().any(|l| words.iter().all(|x| l.contains(x))));
    };
    logged("the stop in the log", ["agent status changed", "available=false", "the ACP server was stopped"]);
    // Started again: back at once, and logged.
    std::fs::remove_file(&start).or_fatal(t, &start);
    next_second();
    check("started again", &|a| a.available && !a.last_failure.is_set());
    logged("the recovery in the log", ["agent status changed", "available=true", "was=failed"]);
}
