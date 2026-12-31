use aide_e2e::dsh::{DshHost, repo_file};
use aide_e2e::*;

/// Aide's DSH sessions run in DSH Desktop's own Host (工单 #303): two started
/// one after the other, in two folders, are in its sidebar within seconds,
/// each in its workspace, titled, at work, with the model, effort and
/// permissions asked for; one takes a message mid-turn, the other is stopped;
/// the owner goes on with one in DSH Desktop and Aide follows. While DSH
/// Desktop is closed a DSH of Aide's own runs a session, which says so (所有者
/// 2026-12-31), and DSH Desktop takes them again once it is open.
pub fn TestDSHSessionsInDesktopHost(t: &T) {
    let model = r#"["magpie","group/deepseek-v4.1"]"#;
    let efforts = format!("FAKE_ACP_EFFORTS={model}=low|high");
    let (w, home, host) = desktop_world(t, model, "V4.1", &[&efforts]);
    let within = secs(10);
    let how = ["--agent", "deepseek", "--model", model, "--effort", "high", "--mode", "danger-full-access"];

    // A session that waits, and the DSH session it runs.
    let start = |title: &str| {
        let (s, r) = w.start_session(MINUTE, &concat(&how, &["--title", title, "--prompt", "wait"]));
        if r.code != 0 {
            fatal!(t, "start: {r:?}");
        }
        let mut dsh = String::new();
        eventually(t, within, "its DSH session", || {
            dsh = w.get(&s.session_id).agent_session_id;
            !dsh.is_empty()
        });
        (s.session_id, dsh)
    };
    let (a, a_dsh) = start("First of two");
    let (b, b_dsh) = start("Second of two");
    let two = |rows: &Value| rows.as_object().is_some_and(|r| r.len() == 2);
    host.sidebar(t, "both sessions at work", within, |rows| {
        let shows = |id: &str, title: &str| rows[id]["running"] == true && rows[id]["title"] == title;
        two(rows) && shows(&a_dsh, "First of two") && shows(&b_dsh, "Second of two")
    });
    let folders = [(&a_dsh, w.worktree(&a)), (&b_dsh, w.worktree(&b))];
    host.sidebar(t, "each in its workspace, as asked for", within, |rows| {
        folders.iter().all(|(id, folder)| {
            let r = &rows[id.as_str()];
            same(text(&r["workspace"]), folder)
                && text(&r["workspaceTitle"]).ends_with(" · Aide")
                && r["model"] == "magpie/group/deepseek-v4.1"
                && r["effort"] == "high"
                && r["permission"] == "danger-full-access"
                && r["tools"] == json!(["aide"])
        })
    });

    // Into the turn under way; the other one stopped.
    w.cli(MINUTE, &["session", "send", &a, "--message", "over here"]).must(t, "send", 0, &[]);
    let said = |what: &str, says: &str| {
        eventually(t, within, what, || {
            let s = w.get(&a);
            s.status == "idle" && s.result.contains(says)
        });
    };
    said("the steered turn done", "steered: over here");
    w.cli(MINUTE, &["session", "interrupt", &b]).must(t, "stop", 0, &[]);
    eventually(t, within, "the other one stopped", || w.get(&b).status != "running");
    host.sidebar(t, "neither at work", within, |rows| {
        two(rows) && [&a_dsh, &b_dsh].iter().all(|id| rows[id.as_str()]["running"] != true)
    });

    // The owner's own session says it takes a message mid-turn, and steers one
    // past another that waits for the next turn (工单 #302).
    let mine = sv1::StartSessionRequest {
        title: "The owner's".into(),
        model: model.into(),
        effort: "high".into(),
        mode: "danger-full-access".into(),
        ..in_project("demo", "deepseek", "wait")
    };
    let mine = w.app().start(&w.machine_id, mine).or_fatal(t, "the owner's session").session_id;
    let own = || w.app().session(&mine).or_fatal(t, "the owner's session is not listed");
    eventually(t, within, "the owner's session at work, taking messages mid-turn", || {
        own().steer == sv1::SteerSupport::STEER_SUPPORT_YES
    });
    for (text, mode) in [("afterwards", sv1::SendMode::SEND_MODE_QUEUE), ("and here", sv1::SendMode::SEND_MODE_STEER)] {
        let req = lv1::SendMessageRequest {
            session_id: mine.clone(),
            text: text.into(),
            mode: mode.into(),
            ..Default::default()
        };
        let waiting = w.app().send_message(req).or_fatal(t, text).session.queued_messages.clone();
        if waiting.len() != 1 || waiting[0].text != "afterwards" {
            fatal!(t, "sent {text:?}, waiting: {waiting:?}");
        }
    }
    eventually(t, within, "the steered turn, then the queued one, done", || {
        let s = own();
        s.status == sv1::SessionStatus::SESSION_STATUS_IDLE
            && s.progress.turn_count == 2
            && s.result.contains("you said: afterwards")
    });

    // The owner goes on with it in DSH Desktop: at work in Aide too, then done.
    let types = |text: &str| host.ask(t, json!({"type": {"sessionId": a_dsh, "text": text}}));
    types("wait");
    eventually(t, within, "Aide showing the turn begun in DSH Desktop", || w.get(&a).status == "running");
    host.ask(t, json!({"stop": a_dsh}));
    eventually(t, within, "its end in Aide", || w.get(&a).status != "running");
    types("typed in DSH");
    said("what it said there, in Aide", "you said: typed in DSH");

    // DSH Desktop closed: run by a DSH of Aide's own, and said.
    host.stop();
    let ask = ["--agent", "deepseek", "--wait", "--prompt", "say here"];
    let told = |id: &str| {
        let of = |e: &&Value| e["type"] == "status" && text(&e["reason"]).starts_with("dsh_");
        w.events(id).iter().filter(of).map(|e| text(&e["reason"]).to_string()).collect::<Vec<_>>()
    };
    let (s, r) = w.start_session(MINUTE, &ask);
    if r.code != 0 || s.agent_session_id.is_empty() || told(&s.session_id) != ["dsh_by_itself"] {
        fatal!(t, "a session with DSH Desktop closed: {r:?} {:?}", told(&s.session_id));
    }
    let host = desktop_host(t, &home);
    let (s, r) = w.start_session(MINUTE, &ask);
    if r.code != 0 || !told(&s.session_id).is_empty() {
        fatal!(t, "a session once it is open again: {r:?} {:?}", told(&s.session_id));
    }
    host.sidebar(t, "the new one", within, |rows| !rows[&s.agent_session_id].is_null());
}

/// The owner's computer with DSH Desktop open, the Aide plugin in it, whose
/// Host runs sessions; its DSH home; and the Host. aided finds that DSH
/// offers one model, as it looks before a session: from `dsh --profile acp`.
/// env adds to aided's environment.
#[track_caller]
pub fn desktop_world(t: &T, model: &str, name: &str, env: &[&str]) -> (OwnerMac, String, DshHost) {
    let home = t.temp_dir();
    // DSH Desktop's profile, with the plugin in it: installed, open or not.
    let profile = json!({"dependencies": {"@aide/dsh-bridge": "0.9.0"}});
    write(t, &join(&[&home, "profiles", "desktop", "package.json"]), profile.to_string());
    let host = desktop_host(t, &home);
    let offers = json!([{"id": "model", "groups": [{"name": "Magpie", "models": [{"value": model, "name": name}]}]}]);
    let all = [
        "AIDE_DSH_DESKTOP_APP=DSH Desktop e2e none", // not the DSH Desktop this computer may have open
        "FAKE_ACP_CONFIG=1",
        "FAKE_ACP_PRESETS=",
        &format!("FAKE_ACP_PROVIDERS={offers}"),
    ];
    let env = concat(&concat(&super::dsh_bridge283::deepseek_env(t, &home), &all), env);
    (OwnerMac::with_agents(t, &env, &["deepseek"]), home, host)
}

/// DSH Desktop opened with that home.
#[track_caller]
pub fn desktop_host(t: &T, home: &str) -> DshHost {
    DshHost::with(t, "dsh-native-host.mjs", home, "", &repo_file(&["apps", "dsh-bridge", "src", "index.ts"]))
}
