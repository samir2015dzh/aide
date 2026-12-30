use aide_e2e::*;

/// DeepSeek Harness's permission presets (WO #5 补充), with a scripted agent
/// that, like DSH's `acp` profile, offers no modes over ACP, prints its
/// presets for --dump-config and gives a new session the defaultPreset of a
/// --patch overlay. They are the deepseek agent's modes before any session;
/// two sessions at once with different presets each run with their own (the
/// read-only one cannot write, the other can); one with none has DSH's own
/// default; a session resumed by a new process (aided restarted) keeps its
/// preset; one DSH does not have is refused before a session starts. The
/// owner's app shows them. A project's preset (工单 #89) is what its DSH
/// sessions start with when none is chosen.
pub fn TestDSHPermissionPresets(t: &T) {
    let own = [format!("AIDE_DEEPSEEK_BIN={}", fake(t, "fakeacp")), format!("FAKE_ACP_STATE={}", t.temp_dir())];
    let acp = ["FAKE_ACP_RESUME=resume", "FAKE_ACP_CONFIG=1", "FAKE_ACP_MODELS=v4-pro", "FAKE_ACP_PRESETS="];
    let w = OwnerMac::with_agents(t, &concat(&own, &acp), &["deepseek"]);
    let deepseek = ["--agent", "deepseek", "--prompt", "config"];

    // Before any session.
    let l = w.agent_list("deepseek");
    if l["modes"].as_array().map(Vec::len) != Some(3) || l["modes"][0]["id"] != "read-only" {
        fatal!(t, "agent list: {l}");
    }
    let none =
        r#"deepseek on this machine has no mode "yolo" (one of: read-only, workspace-write, danger-full-access)"#;
    w.start_refused(none, &[&deepseek[..], &["--mode", "yolo"]].concat());

    // Two sessions at once.
    let start = |mode: &str, text: &str| {
        let prompt = format!("sleep 2s\nwrite out.txt {text}\nconfig");
        let (s, r) = w.start_session(secs(30), &["--agent", "deepseek", "--mode", mode, "--prompt", &prompt]);
        if r.code != 0 {
            fatal!(t, "start {mode}: {r:?}");
        }
        s.session_id
    };
    let ro = start("read-only", "from-read-only");
    let rw = start("workspace-write", "from-workspace-write");
    for (within, status) in [(secs(30), "running"), (MINUTE, "idle")] {
        eventually(t, within, &format!("both {status}"), || [&ro, &rw].iter().all(|id| w.get(id).status == status));
    }
    let ran = |what: &str, preset: &str, s: &SessionJson| {
        if s.result != format!("config: v4-pro  {preset}") {
            fatal!(t, "{what}: want {preset}, got {:?}", s.result);
        }
    };
    ran("read-only", "read-only", &w.get(&ro));
    ran("workspace-write", "workspace-write", &w.get(&rw));
    let wrote = |id: &str, text: &str, want: bool| {
        let d = w.cli(secs(30), &["session", "diff", id]);
        if d.stdout.contains(text) != want {
            fatal!(t, "{text} written, want {want}: {d:?}");
        }
    };
    wrote(&ro, "from-read-only", false);
    wrote(&rw, "+from-workspace-write", true);

    // None chosen: DSH's own default.
    let unchosen = |what: &str| ran(what, "workspace-write", &w.run_session(MINUTE, &deepseek));
    unchosen("unchosen");

    // The project's preset (工单 #89): its DSH sessions start with it when
    // none is chosen (the read-only one cannot write), and one chosen for the
    // session still goes; set back, DSH's own default again.
    let set_preset = |preset: &str| {
        w.app().set_project_permission(lv1::SetProjectPermissionRequest {
            machine_id: w.machine_id.clone(),
            project_id: "demo".into(),
            dsh_preset: preset.into(),
            ..Default::default()
        })
    };
    if set_preset("yolo").is_ok() {
        fatal!(t, "a preset DSH does not have was set on the project");
    }
    set_preset("read-only").or_fatal(t, "the project's preset");
    eventually(t, secs(10), "the project lists its preset", || {
        let r = w.app().list_projects(Default::default()).unwrap_or_default();
        r.projects.first().is_some_and(|p| p.dsh_preset == "read-only")
    });
    let prompt = "write by-project.txt from-project\nconfig";
    let s = w.run_session(MINUTE, &["--agent", "deepseek", "--prompt", prompt]);
    ran("the project's preset", "read-only", &s);
    wrote(&s.session_id, "from-project", false);
    let s = w.run_session(MINUTE, &[&deepseek[..], &["--mode", "workspace-write"]].concat());
    ran("one chosen for the session", "workspace-write", &s);
    set_preset("").or_fatal(t, "no preset of the project's");
    unchosen("DSH's own again");

    // Resumed by a new process, the session keeps its preset.
    w.restart_owner(false);
    ran("resumed", "read-only", &w.turn(&ro, "write again.txt still-read-only\nconfig"));
    wrote(&ro, "still-read-only", false);

    // The owner's app: the agent's modes (its Mode row).
    w.wait_agent(secs(30), "deepseek's presets in the app", "deepseek", |a| {
        a.modes.len() == 3 && a.modes[2].id == "danger-full-access" && a.models.len() == 1
    });
}
