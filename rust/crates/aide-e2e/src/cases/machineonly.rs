use std::time::{Instant, SystemTime};

use aide_e2e::*;

/// A Mac logs in as a machine only (a work Mac), with the account and
/// password, no one approving. Agents run sessions on it; its own app sees
/// only this Mac's projects and sessions, knows the agents by name, adds
/// projects, answers and stops sessions as one of the owner's devices would.
/// Removed by the owner, it says so and leaves.
pub fn TestMachineOnlyMac(t: &T) {
    let env = gemini_env(t);
    let w = OwnerMac::for_agents(t, &env, &["gemini"]); // all machines, as the app's default
    let app = w.app();
    let home = app.status(t);

    // The work Mac: the app's aided, nobody's yet. A wrong password makes it
    // nothing.
    let (work, _) = w.other_mac("work-mac", &env);
    let wrong = lv1::LogInRequest {
        relay_url: home.relay_url.clone(),
        account: ACCOUNT.into(),
        password: "not the password".into(),
        label: "Work Mac".into(),
        machine_only: true,
        ..Default::default()
    };
    refused(t, "a wrong password", work.log_in(wrong), ErrorCode::PermissionDenied, "");
    let st = w.log_in_machine_only(&work, &home, "Work Mac");
    if st.initialized || st.local_machine_name != "work-mac" || !st.device_key_id.is_empty() {
        fatal!(t, "work Mac status: {st:?}");
    }
    let here = st.local_machine_id.as_str();
    eventually(t, secs(30), "the owner lists the work Mac online", || {
        app.machine(here).is_some_and(|m| m.online && m.machine_name == "work-mac" && m.device_key_id.is_empty())
    });

    // Its own app: this Mac only, a project added here, nothing to approve.
    let repo = git_repo(t, &[("README.md", "# billing\n")]);
    work.new_project(here, "billing", &repo).or_fatal(t, "add a project on the work Mac");
    let ms = work.list_machines(Default::default()).or_fatal(t, "its machines").machines;
    if ms.len() != 1 || !ms[0].local || !ms[0].online || !ms[0].status.is_set() {
        fatal!(t, "the work Mac's machines: {ms:?}");
    }
    let ps = work.list_projects(Default::default()).or_fatal(t, "its projects").projects;
    if ps.len() != 1 || ps[0].project_id != "billing" {
        fatal!(t, "the work Mac's projects: {ps:?}");
    }
    let devices = work.list_devices(Default::default());
    refused(t, "a machine only lists the owner's devices", devices, ErrorCode::FailedPrecondition, "");
    let watch = work.watch_sessions(Default::default()).or_fatal(t, "watch sessions");
    let first = watch.next(MINUTE);
    if !first.as_ref().is_ok_and(|m| m.machines_changed) {
        fatal!(t, "watch sessions: {first:?}");
    }

    // Who may start sessions here, before any came: the owner's agent,
    // granted all machines, as its signed grant says, scoped to this Mac
    // alone.
    let only_client = || {
        let mut cs = work.list_clients(Default::default()).ok()?.clients;
        if cs.len() == 1 { cs.pop() } else { None }
    };
    let mut bot = None;
    eventually(t, secs(30), "the work Mac lists the grant that covers it", || {
        bot = only_client();
        bot.is_some()
    });
    let bot = bot.unwrap();
    if bot.label != "bot"
        || bot.revoked
        || !bot.expires_at.is_set()
        || bot.last_seen.is_set()
        || bot.spec.machine_ids != [here]
    {
        fatal!(t, "the grant the work Mac lists: {bot:?}");
    }

    // The agent, granted all machines, runs a session there.
    eventually(t, MINUTE, "the agent sees the work Mac's project", || {
        let r = w.cli(secs(30), &["project", "list"]);
        r.code == 0 && r.stdout.contains("work-mac/billing")
    });
    let start = |args: &[&str]| {
        let all = concat(&["--project", "work-mac/billing", "--agent", "gemini"], args);
        let (s, r) = w.start_session(2 * MINUTE, &all);
        if s.session_id.is_empty() {
            fatal!(t, "start on the work Mac: {r:?}");
        }
        s.session_id
    };
    let id = start(&["--wait", "--prompt", "ask 选哪个颜色|红,蓝"]);
    let mut q = None;
    eventually(t, MINUTE, "the work Mac's app sees the session and its question", || {
        q = work.session(&id).and_then(|s| s.progress.pending_question.clone().into_option());
        q.is_some()
    });
    let next = watch.next(MINUTE);
    if !next.as_ref().is_ok_and(|m| !m.sessions.is_empty()) {
        fatal!(t, "the watch did not report the session: {next:?}");
    }
    // It knows the agent by the name its grant gave it, and when it came.
    let c = only_client();
    if !c.as_ref().is_some_and(|c| c.label == "bot" && c.last_seen.is_set()) {
        fatal!(t, "the agents the work Mac knows: {c:?}");
    }
    // Its own sessions are its to settle, as on a trusted device: it answers…
    work.answer(&id, &q.unwrap(), "红").or_fatal(t, "answer on the work Mac");
    eventually(t, MINUTE, "the turn finishes with the answer", || {
        let s = w.get(&id);
        s.status == "idle" && s.result.contains("answer: v-红")
    });
    // …and stops.
    let long = start(&["--prompt", "shell sleep 1800"]);
    eventually(t, MINUTE, "the long session runs", || w.get(&long).status == "running");
    let req = lv1::InterruptSessionRequest { session_id: long.clone(), ..Default::default() };
    work.interrupt_session(req).or_fatal(t, "stop the session on the work Mac");
    eventually(t, MINUTE, "the session stopped", || w.get(&long).status == "idle");

    // The owner narrows the grant to its own Mac: the work Mac no longer
    // lists it as one that may start sessions here (only by name, for the
    // sessions it started); widened again, it is back.
    let scope = |machine: &str| {
        let clients = app.list_clients(Default::default()).or_fatal(t, "clients").clients;
        let c = clients.into_iter().find(|c| c.grant_id == bot.grant_id).or_fatal(t, "bot is not listed");
        let spec = lv1::GrantSpec { machine_ids: vec![machine.into()], ..c.spec.into_option().unwrap_or_default() };
        let req = lv1::UpdateClientRequest { grant_id: c.grant_id, spec: spec.into(), ..Default::default() };
        app.update_client(req).or_fatal(t, format_args!("change the grant's machine to {machine}"));
    };
    let covered = || only_client().map(|c| !c.revoked);
    scope(&home.local_machine_id);
    eventually(t, secs(30), "the narrowed grant no longer covers the work Mac", || covered() == Some(false));
    scope("*");
    eventually(t, secs(30), "the widened grant covers it again", || covered() == Some(true));

    // The owner removes it: the work Mac says so, and leaves.
    let req = lv1::RemoveMachineRequest { machine_id: here.into(), ..Default::default() };
    app.remove_machine(req).or_fatal(t, "remove the work Mac");
    eventually(t, MINUTE, "the work Mac learns it was removed", || {
        work.get_status(Default::default()).is_ok_and(|st| st.machine_only && st.removed)
    });
    work.leave(Default::default()).or_fatal(t, "leave");
    let left = work.status(t);
    if left.machine_only || left.initialized || left.removed {
        fatal!(t, "after leaving: {left:?}");
    }

    // It logs in to the same owner again, under a new id (a removed one
    // never comes back).
    let again = w.log_in_machine_only(&work, &home, "Work Mac").local_machine_id;
    if again == here {
        t.fatal("it joined again under the id that was removed");
    }
    eventually(t, secs(30), "it is back online", || app.machine(&again).is_some_and(|m| m.online));
    // It leaves by itself, and so leaves the owner's machines too: the
    // owner's Mac hears of it at its next poll of the relay.
    work.leave(Default::default()).or_fatal(t, "leave");
    eventually(t, secs(15), "a Mac that left gone from the owner's machines", || {
        w.machines().is_some_and(|ms| ms.iter().all(|m| m.machine_id != again))
    });

    // A Mac called like one the owner has gets the next free name.
    let (typed, _) = w.other_mac("typed-mac", &env);
    let typed_id = w.log_in_machine_only(&typed, &home, "Owner Mac").local_machine_id;
    eventually(t, secs(30), "it is named owner-mac-2", || {
        app.machine(&typed_id).is_some_and(|m| m.machine_name == "owner-mac-2")
    });
    // It becomes one of the owner's devices too, logging in as any Mac does;
    // its machine stays.
    let req = lv1::LogInRequest {
        relay_url: home.relay_url.clone(),
        account: ACCOUNT.into(),
        password: PASSWORD.into(),
        label: "typed-mac".into(),
        platform: "macos".into(),
        ..Default::default()
    };
    typed.log_in(req).or_fatal(t, "log in as a device");
    let up = typed.status(t);
    if !up.initialized || up.machine_only || !up.local_machine_enabled || up.local_machine_id != typed_id {
        fatal!(t, "after becoming one of the owner's devices: {up:?}");
    }
    let ms = typed.list_machines(Default::default()).or_fatal(t, "its machines").machines;
    if ms.len() != 2 {
        fatal!(t, "one of the owner's devices lists the owner's machines: {ms:?}");
    }
    // Its machine is now that device's own: removing the device removes it
    // too.
    eventually(t, secs(30), "its machine is the device's own", || {
        app.machine(&typed_id).is_some_and(|m| m.device_key_id == up.device_key_id && m.online)
    });
    let req = lv1::RemoveDeviceRequest { key_id: up.device_key_id.clone(), ..Default::default() };
    app.remove_device(req).or_fatal(t, "remove the device");
    let ms = app.list_machines(Default::default()).or_fatal(t, "machines").machines;
    if ms.iter().any(|m| m.machine_id == typed_id) {
        fatal!(t, "the removed device's machine is still listed: {ms:?}");
    }
}

/// A machine offline while the relay restarts keeps its name and when it was
/// last online: the new relay hears of it only once the machine is back, and
/// until then the owner shows it as it last had them, never by its id.
pub fn TestMachineNameAfterRelayRestart(t: &T) {
    let env = gemini_env(t);
    let w = OwnerMac::for_agents(t, &env, &["gemini"]);
    let home = w.app().status(t);
    // The work Mac's aided, with a socket of its own each time it starts.
    let data = join(&[&w.tmp, "work-mac"]);
    let run_work = || {
        let sock = join(&[&program::short_temp(t), "o.sock"]);
        let args = ["run", "--owner", "--data-dir", &data, "--socket", &sock];
        let p = start(t, "owner work-mac", &env, &w.program("aided"), &args);
        w.log(&p);
        (Local::connect(t, &sock), p)
    };
    let (work, daemon) = run_work();
    let id = w.log_in_machine_only(&work, &home, "work-mac").local_machine_id;
    let listed = || w.app().machine(&id);
    let online = |within, what: &str| {
        eventually(t, within, what, || listed().is_some_and(|m| m.online && m.machine_name == "work-mac"));
    };
    let mac_back = || {
        eventually(t, secs(60), "this Mac back on the new relay", || {
            let r = w.cli(secs(30), &["project", "list"]);
            r.code == 0 && r.stdout.contains("owner-mac/demo")
        });
    };
    // It stays offline since the same time, by its name, for a while.
    let stays = |within, was: &lv1::Machine| {
        let end = Instant::now() + within;
        while Instant::now() < end {
            let m = listed();
            let same = |m: &lv1::Machine| {
                !m.online && m.machine_name == "work-mac" && m.last_seen.as_option() == was.last_seen.as_option()
            };
            if !m.as_ref().is_some_and(same) {
                fatal!(t, "work-mac after the relay restarted: {m:?} (before: {was:?})");
            }
            std::thread::sleep(millis(500));
        }
    };

    online(secs(30), "work-mac listed online by its name");
    daemon.stop();
    let mut gone = lv1::Machine::default();
    eventually(t, secs(30), "work-mac offline", || {
        gone = listed().unwrap_or_default();
        !gone.online && gone.last_seen.is_set()
    });
    w.restart_relay();
    mac_back();
    // The new relay lists work-mac without a name for as long as it is away.
    stays(secs(10), &gone);

    // Online when the relay goes, and not back after: it was online until
    // about then, and stays so as the list comes again.
    let (_, daemon) = run_work(); // the same Mac started again
    online(secs(60), "work-mac back online");
    w.relay().stop();
    let went = SystemTime::now();
    daemon.stop();
    w.start_relay();
    mac_back();
    let mut after = None;
    eventually(t, secs(30), "work-mac listed offline by the new relay", || {
        after = listed();
        after.as_ref().is_some_and(|m| !m.online)
    });
    let after = after.unwrap();
    if after.machine_name != "work-mac" || !after.last_seen.is_set() || time_of(&after.last_seen) < went - secs(1) {
        fatal!(t, "work-mac, online when the relay went: {after:?} (the relay went at {went:?})");
    }
    stays(secs(5), &after);
}

/// A device that runs a machine, refused for a wrong password, logs in with
/// the right one at once: the machine opened for the first try was let go of
/// (its data directory not left in use).
pub fn TestLogInAgainAfterAWrongPassword(t: &T) {
    let w = OwnerMac::new(t, NO_ENV);
    let relay_url = w.app().status(t).relay_url;
    let (mac2, _) = w.other_mac("mac2", NO_ENV);
    let log_in = |password: &str| {
        mac2.log_in(lv1::LogInRequest {
            relay_url: relay_url.clone(),
            account: ACCOUNT.into(),
            password: password.into(),
            label: "mac2".into(),
            platform: "macos".into(),
            local_machine_name: "mac2".into(),
            ..Default::default()
        })
    };
    refused(t, "a wrong password", log_in("not the password"), ErrorCode::PermissionDenied, "");
    log_in(PASSWORD).or_fatal(t, "the right password after a wrong one");
    eventually(t, MINUTE, "mac2's machine online", || w.app().online("mac2"));
}
