use aide_e2e::*;

/// The owner connects an ACP agent Aide has not built in, as the desktop
/// app's Connect page does: tests the command (a wrong one says why), saves
/// it with a key among its variables, finds it in the machine's agent list,
/// starts a session with it from the app and from an agent; it keeps working
/// after aided restarts, with its key, which never was in agents.json;
/// removed, it is gone. The same on a machine of the owner's that is another
/// computer, through its tunnel.
pub fn TestCustomAgent(t: &T) {
    let w = OwnerMac::new(t, NO_ENV);
    let fake = fake(t, "fakeacp");
    let here = &w.machine_id;
    let var = |name: &str, value: &str| mv1::AgentEnv { name: name.into(), value: value.into(), ..Default::default() };
    let agent = |name: &str, command: &str, args: &[&str], env: Vec<mv1::AgentEnv>| mv1::CustomAgent {
        name: name.into(),
        command: command.into(),
        args: strings(args),
        env,
        ..Default::default()
    };
    let test = |machine: &str, a: mv1::CustomAgent| {
        let req =
            lv1::TestMachineCustomAgentRequest { machine_id: machine.into(), agent: a.into(), ..Default::default() };
        w.app().test_machine_custom_agent(req).or_fatal(t, "test the agent")
    };
    let save = |machine: &str, a: mv1::CustomAgent| {
        let req =
            lv1::SaveMachineCustomAgentRequest { machine_id: machine.into(), agent: a.into(), ..Default::default() };
        w.app().save_machine_custom_agent(req).or_fatal(t, "save the agent");
    };
    let remove = |machine: &str, name: &str| {
        let req = lv1::RemoveMachineCustomAgentRequest {
            machine_id: machine.into(),
            name: name.into(),
            ..Default::default()
        };
        w.app().remove_machine_custom_agent(req).or_fatal(t, "remove the agent");
    };
    let saved = |machine: &str| {
        let req = lv1::ListMachineCustomAgentsRequest { machine_id: machine.into(), ..Default::default() };
        w.app().list_machine_custom_agents(req).or_fatal(t, "the saved agents").agents
    };

    // A command that is not there, and one that is no ACP agent.
    let res = test(here, agent("mine", "aide-no-such-agent", &[], vec![]));
    if res.ok || !res.reason.contains("aide-no-such-agent not found") {
        fatal!(t, "missing command: {res:?}");
    }
    if cfg!(unix) {
        let script = "echo 'error: unknown flag --acp' >&2; exit 3";
        let res = test(here, agent("mine", "/bin/sh", &["-c", script], vec![]));
        if res.ok
            || !res.reason.contains("initialize: it ended before answering")
            || !res.reason.contains("unknown flag --acp")
        {
            fatal!(t, "not an ACP agent: {res:?}");
        }
    }
    let vars = vec![var("FAKE_ACP_STATE", &t.temp_dir()), var("MINE_API_KEY", "k-123")];
    let mine = agent("mine", &fake, &["acp"], vars);
    let res = test(here, mine.clone());
    if !res.ok || res.agent_title != "Fake ACP" || res.agent_version != "1.2.3" {
        fatal!(t, "test: {res:?}");
    }

    save(here, mine.clone());
    w.wait_agent(secs(30), "the agent in the machine's list, checked", "mine", |a| {
        a.custom && a.available && a.version == "1.2.3"
    });
    let agents = saved(here);
    if agents.len() != 1 || !agents[0].env[1].value.is_empty() || !agents[0].env[1].secret {
        fatal!(t, "listed: {agents:?}");
    }
    let owner = join(&[&w.tmp, "owner-mac", "owner"]);
    let machine_dir = join(&[&owner, "profiles", &read(t, &join(&[&owner, "current"])), "machine"]);
    let kept = read(t, &join(&[&machine_dir, "agents.json"]));
    // The path as JSON writes it: on Windows its backslashes doubled.
    if kept.contains("k-123") || !kept.contains(&json!(fake).to_string()) {
        fatal!(t, "agents.json: {kept}");
    }

    // A session from the app, then one from an agent.
    let session = sv1::StartSessionRequest {
        project_id: "demo".into(),
        agent: "mine".into(),
        prompt: "say hello\nenv MINE_API_KEY".into(),
        ..Default::default()
    };
    let id = w.app_start(here, session);
    eventually(t, MINUTE, "the app's session answered, with its key", || {
        w.app_session(&id).is_some_and(|s| {
            s.status == sv1::SessionStatus::SESSION_STATUS_IDLE && s.result.contains("env: MINE_API_KEY=k-123")
        })
    });
    let s = w.run_session(MINUTE, &["--agent", "mine", "--prompt", "say from the agent"]);
    if !s.result.contains("from the agent") {
        fatal!(t, "an agent's session: {s:?}");
    }

    // aided restarts: the agent is there, with its key.
    w.restart_owner(false);
    w.wait_agent(secs(30), "the agent listed after the restart", "mine", |a| a.available);
    let s = w.turn(&s.session_id, "env MINE_API_KEY");
    if !s.result.contains("env: MINE_API_KEY=k-123") {
        fatal!(t, "after the restart: {s:?}");
    }

    // Removed: gone from the list, and no session starts with it.
    remove(here, "mine");
    eventually(t, secs(30), "the agent gone from the list", || {
        w.machines().is_some_and(|ms| {
            ms.iter().all(|m| m.machine_id != *here || m.status.agents.iter().all(|a| a.name != "mine"))
        })
    });
    let (_, r) = w.start_session(MINUTE, &["--agent", "mine", "--prompt", "say again"]);
    if r.code == 0 || !r.stdout.contains(r#"unknown agent \"mine\""#) {
        fatal!(t, "started with a removed agent: {r:?}");
    }
    let keys = std::fs::read_to_string(join(&[&machine_dir, "keys", "agent-secrets.json"])).unwrap_or_default();
    if keys.contains("mine") {
        fatal!(t, "its key kept: {keys}");
    }

    // Another computer of the owner's: configured through its tunnel.
    let st = w.app().get_status(Default::default()).or_fatal(t, "status");
    let (work, _) = w.other_mac("work-mac", NO_ENV);
    let there = w.log_in_machine_only(&work, &st, "work-mac").local_machine_id;
    eventually(t, secs(30), "work-mac online", || {
        w.machines().unwrap_or_default().iter().any(|m| m.machine_id == there && m.online)
    });
    let remote = mv1::CustomAgent { name: "remote".into(), ..mine };
    let res = test(&there, remote.clone());
    if !res.ok {
        fatal!(t, "test on work-mac: {res:?}");
    }
    save(&there, remote);
    let (theirs, ours) = (saved(&there), saved(here));
    if theirs.len() != 1 || theirs[0].name != "remote" || !ours.is_empty() {
        fatal!(t, "work-mac's: {theirs:?}; this Mac's: {ours:?}");
    }
    remove(&there, "remote");
}
