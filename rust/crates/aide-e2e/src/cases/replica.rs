use std::time::{Duration, Instant};

use aide_e2e::*;

/// With the relay 300 ms away (docs/state-sync.md, step 1), the owner's app
/// lists machines, agents, devices, projects and the sessions of this Mac
/// and of another machine in a few milliseconds, from aided's replica; three
/// windows polling as the app did cost the relay no call (aided follows
/// WatchOwner); and what changes shows: a session started on the other
/// machine within a moment, and the app's own changes (a project added, a
/// session archived) at once.
pub fn TestOwnerReplica(t: &T) {
    let one_way = millis(150);
    let (w, vps) = OwnerMac::far_with_vps(t, one_way);
    let app = w.app();

    // The app's own change shows in the next list, without waiting for a poll.
    w.add_project(&vps.id, "demo", &git_repo(t, &[("README.md", "# vps\n")]));
    let ps = app.list_projects(Default::default()).or_fatal(t, "list projects").projects;
    if !ps.iter().any(|p| p.machine_id == vps.id && p.project_id == "demo") {
        fatal!(t, "the project just added is not listed: {ps:?}");
    }

    // A session on each machine, started by the agent.
    let mut on_vps = String::new();
    for project in ["owner-mac/demo", "vps-1/demo"] {
        let (s, r) = w.start_session(MINUTE, &["--project", project, "--prompt", "say hi", "--wait"]);
        if s.status != "idle" {
            fatal!(t, "{project}: {r:?}");
        }
        on_vps = s.session_id;
    }
    let sessions = || {
        let view = sv1::SessionView::SESSION_VIEW_BASIC.into();
        app.list_sessions(lv1::ListSessionsRequest { limit: 50, view, ..Default::default() }).map(|r| r.sessions)
    };
    let lists = |id: &str| sessions().unwrap_or_default().into_iter().find(|s| s.session_id == id);
    eventually(t, secs(5), "both sessions listed", || {
        sessions().is_ok_and(|l| l.len() == 2 && l.iter().any(|s| s.session_id == on_vps))
    });

    // Every list, and the status, answers without the relay.
    type Call<'a> = (&'a str, &'a (dyn Fn() -> Result<(), ConnectError> + Sync));
    let calls: [Call; 6] = [
        ("ListSessions", &|| sessions().map(drop)),
        ("GetStatus", &|| app.get_status(Default::default()).map(drop)),
        ("ListMachines", &|| app.list_machines(Default::default()).map(drop)),
        ("ListClients", &|| app.list_clients(Default::default()).map(drop)),
        ("ListProjects", &|| app.list_projects(Default::default()).map(drop)),
        ("ListDevices", &|| app.list_devices(Default::default()).map(drop)),
    ];
    for (name, call) in &calls {
        let mut took: Vec<Duration> = vec![];
        for _ in 0..21 {
            let began = Instant::now();
            call().or_fatal(t, name);
            took.push(began.elapsed());
        }
        took.sort();
        t.log(format_args!("{name:<20} p50 {:?}, max {:?}", took[10], took[20]));
        // Through the relay it would take at least the 300 ms round trip;
        // 50 ms leaves room for a slow build and still tells the two apart.
        if took[10] > millis(50) {
            error!(t, "{name}: p50 {:?}, want at most 50ms with the relay {:?} away", took[10], 2 * one_way);
        }
    }

    // Three windows polling as the app's screens did (the sessions every
    // second, the rest every three) cost the relay nothing: aided follows
    // its WatchOwner. Nor vps-1: what it is asked goes through the relay.
    let span = secs(30);
    let asked = || metric(t, &w.relay_debug, "aide_relay_owner_rpcs_total");
    let answered = || metric(t, &vps.debug, "aide_machine_rpc_seconds_count{");
    let before = (asked(), answered());
    let end = Instant::now() + span;
    std::thread::scope(|s| {
        for _ in 0..3 {
            s.spawn(|| {
                for i in 0.. {
                    for (_, call) in &calls[..if i % 3 == 0 { calls.len() } else { 1 }] {
                        let _ = call();
                    }
                    let left = end.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        return;
                    }
                    std::thread::sleep(left.min(secs(1)));
                }
            });
        }
    });
    let (n, vps_calls) = (asked() - before.0, answered() - before.1);
    t.log(format_args!("with three windows in {span:?}: {n} relay control calls, vps-1 answered {vps_calls}"));
    if n > 0 {
        error!(t, "{n} relay control calls while nothing changed, want none");
    }
    if vps_calls > 0 {
        error!(t, "vps-1 answered {vps_calls} calls while nothing changed: the lists did not come from the replica");
    }

    // A session started on the other machine shows in a moment (pushed by
    // its watch); one the app archives shows archived at once.
    let (s, r) = w.start_session(MINUTE, &["--project", "vps-1/demo", "--prompt", "say again"]);
    if r.code != 0 {
        fatal!(t, "start: {r:?}");
    }
    eventually(t, secs(3), "the new session listed", || lists(&s.session_id).is_some());
    let req = lv1::ArchiveSessionRequest { session_id: on_vps.clone(), ..Default::default() };
    app.archive_session(req).or_fatal(t, "archive");
    let s = lists(&on_vps);
    if !s.as_ref().is_some_and(|s| s.status == sv1::SessionStatus::SESSION_STATUS_ARCHIVED) {
        error!(t, "the session just archived is not listed archived: {s:?}");
    }
}

/// A screen that follows LocalService.Watch (docs/state-sync.md, step 2)
/// gets the owner's world at once, and then each change without asking: a
/// project added, a session started on another machine and its turn ending,
/// an agent logging in, that machine going offline (its sessions stay, the
/// machine marked unreachable) and coming back. Nothing comes while nothing
/// changes.
pub fn TestOwnerWatch(t: &T) {
    let (w, vps) = OwnerMac::far_with_vps(t, millis(50));
    let scr = Screen::watch(t, &w.app());
    let mine = format!("{}/demo", w.machine_id);
    eventually(t, secs(10), "the world at once", || {
        scr.has(|s| {
            s.status.as_ref().is_some_and(|st| st.initialized)
                && (s.machines.len(), s.clients.len(), s.devices.len()) == (2, 1, 1)
                && s.projects.contains_key(&mine)
        })
    });

    w.add_project(&vps.id, "demo", &git_repo(t, &[("README.md", "# vps\n")]));
    let theirs = format!("{}/demo", vps.id);
    eventually(t, secs(2), "the project added", || scr.has(|s| s.projects.contains_key(&theirs)));

    let (sess, r) = w.start_session(MINUTE, &["--project", "vps-1/demo", "--prompt", "say hi", "--wait"]);
    if sess.status != "idle" {
        fatal!(t, "start: {r:?}");
    }
    let id = &sess.session_id;
    eventually(t, secs(3), "the session, its turn done", || {
        scr.has(|s| s.sessions.get(id).is_some_and(|x| x.status == sv1::SessionStatus::SESSION_STATUS_IDLE))
    });

    // An agent that logs in reaches the screen as the relay pushes it:
    // nobody asks the relay for the list.
    let asks = || metric(t, &w.relay_debug, r#"aide_relay_owner_rpcs_total{method="ListClients"}"#);
    let asked = asks();
    let began = Instant::now();
    w.add_agent("bot2", None);
    eventually(t, secs(5), "the new agent on the screen", || {
        scr.has(|s| s.clients.values().any(|c| c.label == "bot2"))
    });
    t.log(format_args!("the new agent on the screen {:?} after it logged in", began.elapsed()));
    let got = asks();
    if got > asked + 1 {
        error!(t, "the relay was asked for the agents {} times", got - asked);
    }

    // Idle: nothing to send.
    std::thread::sleep(secs(2)); // what settles after the turn (the machine's counts)
    let before = scr.see(|s| s.messages);
    std::thread::sleep(secs(6));
    let idle = scr.see(|s| s.messages) - before;
    if idle != 0 {
        error!(t, "{idle} messages while nothing changed");
    }

    vps.stop();
    eventually(t, secs(20), "vps-1 unreachable, its session kept", || {
        scr.has(|s| !s.machines[&vps.id].unreachable.is_empty() && s.sessions.contains_key(id))
    });
    vps.restart(&w);
    eventually(t, secs(40), "vps-1 back", || {
        scr.has(|s| {
            let m = &s.machines[&vps.id];
            m.online && m.unreachable.is_empty() && m.status.is_set() && s.sessions.contains_key(id)
        })
    });
    if let Some(e) = scr.see(|s| s.ended.take()) {
        error!(t, "watch ended: {e:?}");
    }
}

/// The owner follows another machine with MachineService.Watch
/// (docs/state-sync.md, step 5); when the connection drops (the relay
/// restarts) it resumes where it was: nothing changed, so nothing is listed
/// again or sent to the screens, and the machine is followed again.
pub fn TestMachineResume(t: &T) {
    let (w, vps) = OwnerMac::far_with_vps(t, millis(0));
    w.add_project(&vps.id, "demo", &git_repo(t, &[("README.md", "# vps\n")]));
    let (sess, r) = w.start_session(MINUTE, &["--project", "vps-1/demo", "--prompt", "say hi", "--wait"]);
    if sess.status != "idle" {
        fatal!(t, "start: {r:?}");
    }
    let scr = Screen::watch(t, &w.app());
    eventually(t, secs(5), "the session on the screen", || scr.has(|s| s.sessions.contains_key(&sess.session_id)));
    let watches =
        |how: &str| metric(t, &w.owner_debug, &format!(r#"aide_owner_machine_watches_total{{start="{how}"}}"#));
    let (fresh, resumed) = (watches("fresh"), watches("resumed"));
    if fresh < 1 {
        fatal!(t, "vps-1 is not followed by its Watch (fresh {fresh})");
    }
    std::thread::sleep(secs(2)); // what settles after the turn
    let before = scr.see(|s| s.with_sessions);

    w.restart_relay();
    eventually(t, secs(40), "vps-1 followed again, resumed", || watches("resumed") > resumed);
    eventually(t, secs(10), "vps-1 reachable on the screen", || {
        scr.has(|s| s.machines.get(&vps.id).is_none_or(|m| m.unreachable.is_empty()))
    });
    let got = watches("fresh");
    if got != fresh {
        error!(t, "vps-1 was listed again: {got} fresh starts, {fresh} before");
    }
    let more = scr.see(|s| s.with_sessions) - before;
    if more != 0 {
        error!(t, "{more} session messages to the screen after a reconnect that changed nothing");
    }
}
