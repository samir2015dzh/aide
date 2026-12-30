use aide_e2e::*;
use lv1::{WorkBucket, WorkDimension};
use sv1::SessionStatus;

/// What concerns the trusted device's own Mac goes to its machine in process,
/// never through the relay. With the relay down, the app still sees this
/// Mac's coding agents, projects and sessions, adds a project, pauses it,
/// reads a session, follows its changes and answers its agent's question,
/// each at once.
pub fn TestOwnMacWithoutRelay(t: &T) {
    let w = OwnerMac::for_agents(t, &gemini_env(t), &["gemini"]);
    let (s, r) = w.start_session(2 * MINUTE, &["--agent", "gemini", "--wait", "--prompt", "ask 选哪个颜色|红,蓝"]);
    if s.session_id.is_empty() {
        fatal!(t, "start: {r:?}");
    }
    let id = s.session_id.as_str();
    // Each call answers at once: nothing waits on the relay.
    let app = w.app().within(secs(3));
    let question = || app.session(id).and_then(|s| s.progress.pending_question.clone().into_option());
    eventually(t, MINUTE, "the question", || question().is_some());

    w.relay().stop();
    let ms = app.list_machines(Default::default()).or_fatal(t, "list machines").machines;
    if ms.len() != 1 || !ms[0].local {
        fatal!(t, "machines: {ms:?}");
    }
    let machine_id = ms[0].machine_id.clone();
    if !ms[0].status.agents.iter().any(|a| a.name == "gemini" && a.available) {
        fatal!(t, "this Mac's agents: {:?}", ms[0].status.agents);
    }
    app.check_agents(Default::default()).or_fatal(t, "check agents");
    let other = git_repo(t, &[("README.md", "# other\n")]);
    app.new_project(&machine_id, "other", &other).or_fatal(t, "add a project");
    let ps = app.list_projects(Default::default()).or_fatal(t, "list projects");
    let mut ids: Vec<&str> = ps.projects.iter().map(|p| p.project_id.as_str()).collect();
    ids.sort();
    if ids != ["demo", "other"] || !ps.unreachable.is_empty() {
        fatal!(t, "projects {ids:?}, unreachable {:?}", ps.unreachable);
    }
    for paused in [true, false] {
        let req = lv1::SetMachinePausedRequest { machine_id: machine_id.clone(), paused, ..Default::default() };
        app.set_machine_paused(req).or_fatal(t, "pause");
    }
    let work = lv1::QueryWorkRequest {
        time_zone: "UTC".into(),
        first_day: jiff::Timestamp::now().strftime("%Y-%m-%d").to_string(),
        days: 1,
        bucket: WorkBucket::WORK_BUCKET_HOUR.into(),
        group_by: vec![WorkDimension::WORK_DIMENSION_AGENT.into()],
        ..Default::default()
    };
    let work = app.query_work(work).or_fatal(t, "today's work");
    let first = work.range_sessions.first();
    if !first.is_some_and(|r| r.sessions > 0 && r.group.agent == "gemini")
        || work.sessions.is_empty()
        || work.sources.len() != 1
        || !work.sources[0].live
    {
        fatal!(t, "today's work: {work:?}");
    }
    let req = lv1::StreamSessionEventsRequest { session_id: id.into(), ..Default::default() };
    if app.stream_session_events(req).or_fatal(t, "read the session").all(t, secs(3)).is_empty() {
        t.fatal("no events");
    }

    // Its changes are followed: answering the question shows as the turn
    // goes on.
    let watch = w.app().watch_sessions(Default::default()).or_fatal(t, "watch");
    let q = question().or_fatal(t, "the question is gone");
    app.answer(id, &q, "红").or_fatal(t, "answer");
    watch.wait(t, MINUTE, "end of the answered turn", |m| {
        if let Some(u) = m.unreachable.iter().find(|u| u.machine_id == machine_id) {
            error!(t, "this Mac unreachable without the relay: {}", u.error);
        }
        m.sessions.iter().any(|x| x.session_id == id && x.status == SessionStatus::SESSION_STATUS_IDLE)
    });
}
