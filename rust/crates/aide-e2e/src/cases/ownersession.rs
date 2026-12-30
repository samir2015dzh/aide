use aide_e2e::*;
use sv1::SessionStatus;

use super::repo::github_env;

/// The owner starts sessions from the app, as its New Session sheet does: on
/// another machine through the relay, in a project there or in a GitHub
/// repository that machine has never cloned, and on this Mac's own machine;
/// then follows up, interrupts, and answers the agent's question. The
/// sessions show as started by the owner, an agent can't send to them, and
/// the owner still can't send to an agent's session. What the machine refuses
/// (a repository it can't reach, a missing branch, an option the agent
/// doesn't offer) comes back to the app as it said it, and starts nothing.
pub fn TestOwnerSessions(t: &T) {
    let gh = t.temp_dir();
    let env = concat(&["AIDE_FAKE_PROVIDERS=1"], &github_env(&gh));
    let w = OwnerMac::new(t, &env);
    let app = w.app();

    // On GitHub: acme/widget, with main.
    let widget = git_repo(t, &[("README.md", "# widget\n")]);
    git(t, &widget, &["clone", "-q", "--bare", &widget, &join(&[&gh, "acme", "widget.git"])]);

    // Another machine, reached through the relay, with a project.
    let home = app.status(t);
    let (other, _) = w.other_mac("work-mac", &env);
    let far = w.log_in_machine_only(&other, &home, "work-mac").local_machine_id;
    other.new_project(&far, "billing", &git_repo(t, &[("README.md", "# billing\n")])).or_fatal(t, "add a project");

    // Waits for the session to be idle after turn n: what the agent said
    // last.
    let wait_turn = |id: &str, n: u32| {
        let mut said = String::new();
        eventually(t, MINUTE, "turn done", || {
            let idle = |s: &sv1::Session| s.status == SessionStatus::SESSION_STATUS_IDLE && s.progress.turn_count >= n;
            if !app.session(id).as_ref().is_some_and(idle) {
                return false;
            }
            let events = app.session_events(id);
            let last = events.iter().rev().find_map(|e| match &e.kind {
                Some(EventKind::AgentMessage(m)) => Some(m.text.clone()),
                _ => None,
            });
            said = last.unwrap_or_default();
            !events.is_empty()
        });
        said
    };
    let says = |id: &str, n: u32, want: &str| {
        let got = wait_turn(id, n);
        if got != want {
            fatal!(t, "turn {n} said {got:?}, not {want:?}");
        }
    };
    let send = |id: &str, text: &str| app.send(id, text).or_fatal(t, format_args!("send {text:?}"));
    let in_repo = |repo: &str, base_ref: &str, agent: &str, prompt: &str| sv1::StartSessionRequest {
        repo: repo.into(),
        base_ref: base_ref.into(),
        ..in_project("", agent, prompt)
    };

    // In a project on work-mac. Its agents may not be checked yet at first.
    let mut s = None;
    eventually(t, MINUTE, "a session on work-mac", || {
        s = app.start(&far, in_project("billing", "claude", "say from the app")).ok();
        s.is_some()
    });
    let s = s.unwrap();
    if s.created_by != "owner" || s.machine_id != far {
        fatal!(t, "started: {s:?}");
    }
    let id = s.session_id.as_str();
    says(id, 1, "from the app");
    // Followed up, then interrupted mid-turn and followed up again.
    send(id, "say more");
    says(id, 2, "more");
    send(id, "sleep 60s\nsay too late");
    eventually(t, secs(30), "running", || {
        app.session(id).is_some_and(|s| s.status == SessionStatus::SESSION_STATUS_RUNNING)
    });
    let req = lv1::InterruptSessionRequest { session_id: id.into(), ..Default::default() };
    app.interrupt_session(req).or_fatal(t, "interrupt");
    if wait_turn(id, 3) == "too late" {
        t.fatal("the interrupted turn went on");
    }
    send(id, "say after the stop");
    says(id, 4, "after the stop");

    // The agent's question, answered from the app.
    send(id, "ask Pick|Which one?|red,blue");
    let mut q = None;
    eventually(t, secs(30), "the question", || {
        q = app.session(id).and_then(|s| s.progress.pending_question.clone().into_option());
        q.is_some()
    });
    app.answer(id, &q.unwrap(), "blue").or_fatal(t, "answer");
    let got = wait_turn(id, 5);
    if !got.contains("answer: blue") {
        fatal!(t, "after the answer said {got:?}");
    }

    // In a GitHub repository work-mac never cloned.
    let r = app.start(&far, in_repo("acme/widget", "", "codex", "say in the repo")).or_fatal(t, "start in a repo");
    if r.repo != "acme/widget"
        || r.repo_branch != "main"
        || r.project_id != "github.acme.widget"
        || r.created_by != "owner"
    {
        fatal!(t, "repo session: {r:?}");
    }
    says(&r.session_id, 1, "in the repo");
    send(&r.session_id, "say again");
    says(&r.session_id, 2, "again");

    // On this Mac's own machine, in process.
    let local = app.start(&home.local_machine_id, in_project("demo", "claude", "say here"));
    let local = local.or_fatal(t, "start on this Mac");
    says(&local.session_id, 1, "here");
    if local.created_by != "owner" {
        fatal!(t, "local session: {local:?}");
    }
    send(&local.session_id, "say here again");
    says(&local.session_id, 2, "here again");

    // The agent can't send to the owner's session; the owner can't send to
    // the agent's.
    let r = w.cli(MINUTE, &["session", "send", id, "--message", "say hijack"]);
    if r.code == 0 {
        fatal!(t, "an agent sent to the owner's session: {r:?}");
    }
    let (theirs, r) = w.start_session(MINUTE, &["--wait", "--prompt", "say mine"]);
    if r.code != 0 {
        fatal!(t, "the agent's session: {r:?}");
    }
    let sent = app.send(&theirs.session_id, "say hijack");
    refused(t, "the owner sent to an agent's session", sent, ErrorCode::PermissionDenied, "started by an agent");

    // What the machine refuses, as it said it; nothing starts.
    let count = || app.list_sessions(Default::default()).or_fatal(t, "sessions").sessions.len();
    let before = count();
    let plan = sv1::StartSessionRequest { mode: "plan".into(), ..in_project("billing", "claude", "say never") };
    let cases = [
        (
            in_repo("acme/private", "", "claude", "say never"),
            ErrorCode::FailedPrecondition,
            "cannot reach GitHub repository acme/private",
        ),
        (in_repo("acme/widget", "gone", "claude", "say never"), ErrorCode::NotFound, "has no branch"),
        (plan, ErrorCode::InvalidArgument, "offers no session modes"),
        (in_project("nope", "claude", "say never"), ErrorCode::NotFound, r#"project "nope" does not exist"#),
    ];
    for (req, code, says) in cases {
        refused(t, "a start the machine refuses", app.start(&far, req), code, says);
    }
    let after = count();
    if after != before {
        fatal!(t, "a refused start made a session: {before}, then {after}");
    }
}
