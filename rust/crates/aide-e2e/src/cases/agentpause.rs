use std::time::SystemTime;

use aide_e2e::*;

/// The owner pauses Claude Code on this Mac from the app, as when its plan's
/// usage is used up. The app's list says it is paused; an agent starting a
/// session with it is refused, with why; resumed, sessions start again at
/// once. Paused until a time (a usage reset), it resumes by itself then, and
/// the app shows when it did.
pub fn TestAgentPause(t: &T) {
    let w = OwnerMac::fake(t);
    // Agents are checked when a page showing them asks, as the app's would.
    w.check_agents();
    w.wait_agent(secs(30), "claude checked", "claude", |a| !a.name.is_empty() && !a.checking);
    let pause = |paused: bool, until: Option<SystemTime>| {
        let resume_at = until.map(buffa_types::google::protobuf::Timestamp::from);
        let req = lv1::SetAgentPausedRequest {
            machine_id: w.machine_id.clone(),
            agent: "claude".into(),
            paused,
            resume_at: resume_at.into(),
            ..Default::default()
        };
        w.app().set_agent_paused(req).or_fatal(t, "pause or resume claude");
    };
    let refused = |want: &str| {
        let (s, r) = w.start_session(secs(30), &["--prompt", "say hi"]);
        if r.code == 0 || !s.session_id.is_empty() || !r.both().contains(want) {
            fatal!(t, "start while paused, wanted {want:?}: {r:?}");
        }
    };
    let starts = || {
        let (s, r) = w.start_session(secs(30), &["--prompt", "say hi"]);
        if s.session_id.is_empty() {
            fatal!(t, "start once resumed: {r:?}");
        }
    };

    pause(true, None);
    w.wait_agent(secs(10), "the app lists claude paused", "claude", |a| {
        a.pause.as_option().is_some_and(|p| !p.resume_at.is_set())
    });
    refused("claude is paused on this machine by its owner");
    pause(false, None);
    w.wait_agent(secs(10), "the app lists claude resumed", "claude", |a| !a.name.is_empty() && !a.pause.is_set());
    starts();

    let until = SystemTime::now() + millis(1500);
    pause(true, Some(until));
    refused("paused on this machine by its owner until");
    w.wait_agent(secs(20), "claude resumed by itself, and the app says when", "claude", |a| {
        !a.pause.is_set() && a.auto_resumed_at.as_option().is_some_and(|at| time_of(at) >= until - secs(1))
    });
    starts();
}
