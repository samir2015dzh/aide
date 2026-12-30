use aide_e2e::*;

/// DeepSeek Harness (played by a scripted agent that speaks real ACP,
/// offering what DSH's `acp` profile does: models in a provider's group, the
/// reasoning efforts of each model, and here also modes) tells what it offers
/// only in a session. Its models and their efforts are known before its first
/// session all the same, from a probe session its check makes (工单 #166,
/// #218); its modes (when not from DSH presets), after its first session on
/// the Mac. An agent sees the choices in `agent list` and names them in
/// `session start`; the owner sees them in the app and sets the agent's
/// defaults there. The session runs with what was chosen, also once resumed
/// after a restart; nothing chosen, it runs as the agent's own configuration
/// says. A choice the agent does not offer is refused before a session starts.
pub fn TestACPSessionOptions(t: &T) {
    let env = concat(
        &[format!("AIDE_DEEPSEEK_BIN={}", fake(t, "fakeacp")), format!("FAKE_ACP_STATE={}", t.temp_dir())],
        &[
            "FAKE_ACP_RESUME=resume",
            "FAKE_ACP_CONFIG=1",
            "FAKE_ACP_MODELS=magpie/v4-pro,magpie/v4-flash",
            "FAKE_ACP_EFFORTS=magpie/v4-pro=low|high;magpie/v4-flash=max",
            "FAKE_ACP_MODES=ask,code",
        ],
    );
    let w = OwnerMac::with_agents(t, &env, &["deepseek"]);
    let list = || w.agent_list("deepseek");
    let ids = |of: &Value| of.as_array().map_or(vec![], |l| l.iter().map(|x| x["id"].clone()).collect::<Vec<_>>());
    // A session that says what it runs with, which is to be want; its id.
    let runs = |want: &str, args: &[&str]| {
        let s = w.run_session(MINUTE, &[&["--agent", "deepseek", "--prompt", "config"], args].concat());
        if w.get(&s.session_id).result != want {
            fatal!(t, "{args:?} ran with {:?}, not {want:?}", s.result);
        }
        s.session_id
    };
    let refused = |want: &str, args: &[&str]| {
        w.start_refused(want, &[&["--agent", "deepseek", "--prompt", "config"], args].concat())
    };

    // Before any session: its models and per-model efforts, from the probe
    // its check makes (工单 #166, #218); no modes yet. The probe can take a
    // moment after the machine comes up.
    let mut l = Value::Null;
    eventually(t, secs(30), "deepseek's models before a session", || {
        l = list();
        !ids(&l["models"]).is_empty()
    });
    let models = json!(["magpie/v4-pro", "magpie/v4-flash"]);
    if json!(ids(&l["models"])) != models
        || l["models"][0]["efforts"] != json!(["low", "high"])
        || l["models"][1]["efforts"] != json!(["max"])
        || l["default_model"] != "magpie/v4-pro"
        || !ids(&l["modes"]).is_empty()
    {
        fatal!(t, "before a session: {l}");
    }
    refused("deepseek on this machine offers no session modes", &["--mode", "code"]);

    // Nothing chosen: the agent's own configuration.
    runs("config: magpie/v4-pro  ask", &[]);
    let l = list();
    if ids(&l["models"]).len() != 2
        || l["models"][0]["id"] != "magpie/v4-pro"
        || l["models"][0]["name"] != "magpie · v4-pro"
        || l["models"][0]["efforts"] != json!(["low", "high"])
        || ids(&l["modes"]).len() != 2
        || l["modes"][1]["id"] != "code"
        || l["default_model"] != "magpie/v4-pro"
        || l["default_mode"] != "ask"
    {
        fatal!(t, "listed after a session: {l}");
    }

    // Chosen by the agent starting the session.
    refused(r#"deepseek on this machine has no mode "yolo" (one of: ask, code)"#, &["--mode", "yolo"]);
    refused(
        r#"deepseek's model magpie/v4-pro has no reasoning effort "max" (one of: low, high)"#,
        &["--effort", "max"],
    );
    let config = "config: magpie/v4-flash max code";
    let chosen = runs(config, &["--model", "magpie/v4-flash", "--effort", "max", "--mode", "code"]);
    // The flash model's efforts are known now that a session ran it.
    let l = list();
    if l["models"][1]["efforts"] != json!(["max"]) {
        fatal!(t, "efforts of the model run: {l}");
    }
    // What the app shows of the session: the model and effort it runs.
    let s = w.app_session(&chosen);
    if !s.as_ref().is_some_and(|s| s.model == "magpie/v4-flash" && s.effort == "max") {
        fatal!(t, "in the app: {s:?}");
    }

    // The same session resumed by a new agent process (aided restarted) runs
    // with what it began with.
    w.restart_owner(false);
    let r = w.cli(MINUTE, &["session", "send", &chosen, "--wait", "--message", "config"]);
    if r.code != 0 || !r.stdout.contains(config) {
        fatal!(t, "resumed: {r:?}");
    }

    // The owner, in the app: the agent's models and modes, and its defaults.
    let a = w.wait_agent(secs(30), "deepseek in the app", "deepseek", |a| a.modes.len() == 2);
    if a.own.model != "magpie/v4-pro" || a.own.mode != "ask" || a.models.len() != 2 || a.modes[1].name != "Mode code" {
        fatal!(t, "app status: {a:?}");
    }
    let defaults = iv1::AgentDefaults {
        agent: "deepseek".into(),
        model: "magpie/v4-flash".into(),
        mode: "code".into(),
        ..Default::default()
    };
    w.set_agent_defaults(defaults);
    runs("config: magpie/v4-flash  code", &[]);
    let l = list();
    if l["default_model"] != "magpie/v4-flash" || l["default_mode"] != "code" {
        fatal!(t, "listed defaults: {l}");
    }
    // The agent's choice wins over the default.
    runs("config: magpie/v4-flash  ask", &["--mode", "ask"]);
}
