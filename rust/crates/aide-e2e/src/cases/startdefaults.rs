use aide_e2e::mcp::{OauthApp, mcp_address};
use aide_e2e::*;

/// An agent dispatching through the MCP gateway starts a DeepSeek Harness
/// session naming no mode, model or effort, meaning the defaults agent_list
/// shows (工单 #280). The scripted DSH, like the one in the field, ends a new
/// session's process that was started with no permission preset named;
/// started with agent_list's default_mode named for it, the session runs a
/// turn, and session_start, session_get and session_list show what it runs
/// with, each agent_list's default_*, and that none was asked for. Named ones
/// run and show as asked. A default mode the agent no longer offers (the
/// machine's, set while it did) is refused before a session or the agent
/// starts, naming it.
pub fn TestSessionStartDefaults(t: &T) {
    let dsh = strings(&["FAKE_ACP_PRESETS=danger-full-access", "FAKE_ACP_PRESET_REQUIRED=1"]);
    let own = [format!("AIDE_DEEPSEEK_BIN={}", fake(t, "fakeacp")), format!("FAKE_ACP_STATE={}", t.temp_dir())];
    let acp = ["FAKE_ACP_CONFIG=1", "FAKE_ACP_MODELS=v4-pro,v4-flash", "FAKE_ACP_EFFORTS=v4-pro=high|max"];
    let w = OwnerMac::with_agents(t, &concat(&concat(&own, &acp), &dsh), &["deepseek"]);
    w.serve_mcp(&[]);
    w.wait_online();
    let mut app = OauthApp::new(t, &mcp_address(t, &w.app()), "Defaults test");
    let page = app.authorize();
    let page = app.connect(&page);
    let token = app.finish(&page).access;
    let client = app.session(&token);

    let agent = || {
        let mut l = client.call("agent_list", json!({"agent": "deepseek"}));
        if l["agents"].as_array().is_some_and(|a| a.len() == 1) { l["agents"][0].take() } else { Value::Null }
    };
    let modes = |a: &Value| a["modes"].as_array().map_or(0, Vec::len);
    let set_defaults = |mode: &str, effort: &str| {
        w.set_agent_defaults(iv1::AgentDefaults {
            agent: "deepseek".into(),
            mode: mode.into(),
            effort: effort.into(),
            ..Default::default()
        });
    };
    let restart = |env: &[String]| {
        w.daemon_env.lock().unwrap().retain(|e| !dsh.contains(e));
        w.daemon_env.lock().unwrap().extend_from_slice(env);
        w.restart_owner(false);
        w.wait_online();
    };
    // A session of deepseek's that says what it runs with.
    let start = |more: Value| {
        let mut args =
            json!({"project": "demo", "agent": "deepseek", "prompt": "config", "wait": true, "timeout": "30s"});
        args.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        client.call("session_start", args)
    };
    eventually(t, MINUTE, "deepseek's presets and models listed", || {
        let a = agent();
        modes(&a) == 3 && a["default_mode"] == "danger-full-access" && a["default_model"] == "v4-pro"
    });

    // The machine's default mode, set while DSH offered it; then its
    // configuration has no permission presets.
    set_defaults("read-only", "");
    restart(&[]);
    eventually(t, MINUTE, "deepseek listed without presets", || {
        let a = agent();
        a.is_object() && modes(&a) == 0 && a["default_mode"] == "read-only"
    });
    let d = start(json!({}));
    let why = r#"no mode named, and deepseek's default mode on this machine, "read-only", is not one it offers (it offers none here)"#;
    let e = &d["error"];
    if d["ok"] == true || e["kind"] != "invalid_state" || !e["message"].as_str().is_some_and(|m| m.contains(why)) {
        fatal!(t, "a default mode it does not offer: {d}");
    }
    let d = client.call("session_list", json!({}));
    if d["ok"] != true || d.to_string().contains(r#""session_id""#) {
        fatal!(t, "a session was started: {d}");
    }

    // Its presets again, the owner's default effort, no default mode set.
    restart(&dsh);
    set_defaults("", "high");
    let mut defaults = Value::Null;
    eventually(t, MINUTE, "deepseek's defaults listed", || {
        defaults = agent();
        modes(&defaults) == 3
            && defaults["default_mode"] == "danger-full-access"
            && defaults["default_model"] == "v4-pro"
            && defaults["default_effort"] == "high"
    });

    // None named: agent_list's defaults, which run and show.
    let d = start(json!({}));
    let s = &d["session"];
    if d["ok"] != true || s["status"] != "idle" || s["result"] != "config: v4-pro high danger-full-access" {
        fatal!(t, "none named: {d}");
    }
    let unnamed = |what: &str, s: &Value| {
        for (field, default) in [("mode", "default_mode"), ("model", "default_model"), ("effort", "default_effort")] {
            let asked = &s["requested"][field];
            if s[field] != defaults[default] || !asked.is_null() && asked != "" {
                fatal!(t, "{what}: {s}, agent_list's defaults {defaults}");
            }
        }
    };
    unnamed("session_start", s);
    unnamed("session_get", &client.call("session_get", json!({"session_id": s["session_id"]}))["session"]);
    let l = client.call("session_list", json!({}));
    if l["ok"] != true || l["sessions"].as_array().map(Vec::len) != Some(1) {
        fatal!(t, "session_list: {l}");
    }
    unnamed("session_list", &l["sessions"][0]);

    // Named: they run, and show as asked.
    let named = json!({"model": "v4-pro", "effort": "max", "mode": "workspace-write"});
    let d = start(named.clone());
    let s = &d["session"];
    let shows = |of: &Value| named.as_object().unwrap().iter().all(|(k, v)| of[k] == *v);
    if d["ok"] != true || s["result"] != "config: v4-pro max workspace-write" || !shows(s) || !shows(&s["requested"]) {
        fatal!(t, "named: {d}");
    }
}
