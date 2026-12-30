use aide_e2e::signins::sign_in_claude;
use aide_e2e::*;
use mv1::AgentLoginState as State;
use sv1::{FailureKind, SessionStatus};

/// 工单 #108: Claude Code's sign-in, as the apps are told it, is its command
/// line's own, the one its sessions run with: unconfirmed when the command
/// line does not say, never the Claude desktop app's (signed in here
/// throughout); signed out the moment a session fails "Not logged in",
/// without waiting for a check; signed in from Aide with `claude auth login`
/// and then running; signed out again once its sign-in is gone.
pub fn TestClaudeSignInIsWhatSessionsRun(t: &T) {
    let (dir, env) = sign_in_claude(t);
    let there = |name: &str| write(t, &join(&[&dir, name]), "");
    let gone = |name: &str| std::fs::remove_file(join(&[&dir, name])).or_fatal(t, name);
    there("vague");
    let w = OwnerMac::for_agents(t, &env, &["claude"]);
    let claude = || w.agent_status("claude");
    let check = || drop(w.app().check_agents(Default::default()).or_fatal(t, "check the agents"));
    // A session's turn as it ended: its status and its last failure.
    let session = |prompt: &str| {
        let s = w.app().start(&w.machine_id, in_project("demo", "claude", prompt)).or_fatal(t, "start a session");
        let mut ended = None;
        eventually(t, MINUTE, &format!("the session's turn ended: {prompt}"), || {
            ended = w.app().session(&s.session_id).filter(|s| {
                s.status == SessionStatus::SESSION_STATUS_IDLE || s.status == SessionStatus::SESSION_STATUS_CRASHED
            });
            ended.is_some()
        });
        ended.unwrap()
    };

    // The command line says nothing clear: unconfirmed, not signed in
    // because the app is.
    eventually(t, secs(30), "unconfirmed, the app signed in", || {
        let a = claude();
        a.available && !a.logged_in && a.login_unconfirmed && a.desktop.signed_in
    });

    // It says signed in, but its sessions are not: the first one that fails
    // "Not logged in" signs it out at once, no check run.
    gone("vague");
    there("claims-in");
    check();
    eventually(t, secs(30), "signed in, as it claims", || claude().logged_in);
    let s = session("fix the header");
    if s.progress.last_failure.kind != FailureKind::FAILURE_KIND_AUTH {
        fatal!(t, "not signed in, the session: {s:?}");
    }
    let a = claude();
    if !a.available || a.logged_in || a.login_unconfirmed || !a.desktop.signed_in {
        fatal!(t, "after the session failed not signed in: {a:?}");
    }
    gone("claims-in");

    // Signed in from Aide: `claude auth login`, nothing else; then it runs.
    w.sign_in_agent("claude", Default::default());
    eventually(t, secs(30), "signed in from Aide", || {
        let a = claude();
        a.login.state == State::AGENT_LOGIN_STATE_SUCCEEDED && a.logged_in
    });
    let args = read(t, &join(&[&dir, "login-args"]));
    if args.trim() != "auth login" {
        fatal!(t, "run with {args:?}");
    }
    let s = session("fix the footer");
    if s.status != SessionStatus::SESSION_STATUS_IDLE
        || s.progress.last_failure.is_set()
        || !s.result.contains("signed in")
    {
        fatal!(t, "signed in, the session: {s:?}");
    }

    // Its sign-in gone: signed out at the next check.
    gone("signed-in");
    check();
    eventually(t, secs(30), "signed out again", || {
        let a = claude();
        a.available && !a.logged_in && !a.login_unconfirmed
    });
}
