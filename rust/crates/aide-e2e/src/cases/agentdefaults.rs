use aide_e2e::*;
use iv1::AgentSpeed::{AGENT_SPEED_FAST, AGENT_SPEED_STANDARD};

/// The owner sets, from the app, the model, reasoning effort and speed
/// Codex's sessions on this Mac run with. An agent starting a session without
/// a model gets them, passed to Codex for that session alone; one naming a
/// model gets that model. The app shows the models Codex offers and Codex's
/// own configuration (what following it means), which Aide never changes;
/// cleared, sessions follow it again. Each session shows the app the model
/// and effort it runs with, as Codex answered.
pub fn TestAgentDefaults(t: &T) {
    t.unix_only("its fake codex is a shell script");
    let config = r#"{"model":"gpt-fake-big","model_reasoning_effort":"high","service_tier":"priority"}"#;
    let (codex, dir) = codex(t, "0.164.0", |dir| format!("FAKE_CODEX_LOG={dir}/threads FAKE_CODEX_CONFIG='{config}'"));
    let log = join(&[&dir, "threads"]);
    let w = OwnerMac::with_agents(t, &[format!("AIDE_CODEX_BIN={codex}")], &["codex"]);
    let a = w.wait_agent(secs(30), "codex checked", "codex", |a| a.logged_in);
    if a.models.len() != 2 || a.models[1].id != "gpt-fake-small" || a.models[1].efforts != ["low", "high"] {
        fatal!(t, "models: {:?}", a.models);
    }
    let (own, d) = (&a.own, &a.defaults);
    if (own.model.as_str(), own.effort.as_str()) != ("gpt-fake-big", "high")
        || own.speed != AGENT_SPEED_FAST
        || !d.model.is_empty()
        || !d.effort.is_empty()
        || d.project != "demo"
    {
        // Its first workspace is its default (工单 #230).
        fatal!(t, "own {own:?}, defaults {d:?}");
    }

    // An agent picking a model and reasoning effort sees the ones Codex
    // offers, and what a session runs with by default, in the agent list; a
    // model it does not offer, or an effort the model does not take, is
    // refused before a session starts, with the ones there are.
    let l = w.agent_list("codex");
    let models = &l["models"];
    if l["agent"] != "codex"
        || l["machine"] != "owner-mac"
        || l["default_model"] != "gpt-fake-big"
        || l["default_effort"] != "high"
        || models.as_array().map(Vec::len) != Some(2)
        || models[0]["efforts"] != json!(["low", "high", "xhigh"])
        || models[1]["id"] != "gpt-fake-small"
        || models[1]["efforts"] != json!(["low", "high"])
    {
        fatal!(t, "listed: {l}");
    }
    let codex = ["--agent", "codex", "--prompt", "hi"];
    for (want, args) in [
        (
            r#"codex on this machine has no model "aurora" (one of: gpt-fake-big, gpt-fake-small)"#,
            &["--model", "aurora"][..],
        ),
        (
            r#"codex's model gpt-fake-small has no reasoning effort "xhigh" (one of: low, high)"#,
            &["--model", "gpt-fake-small", "--effort", "xhigh"],
        ),
    ] {
        w.start_refused(want, &[&codex, args].concat());
    }
    let started = std::fs::read_to_string(&log).unwrap_or_default();
    if !started.is_empty() {
        fatal!(t, "codex started a thread for a refused model or effort: {started}");
    }

    // A session with args: what Codex was told in thread/start, and what the
    // app is to show of its model and reasoning effort.
    let start = |args: &[&str], shown: &str| {
        let id = w.run_session(MINUTE, &[&codex, args].concat()).session_id;
        let s = w.app_session(&id).or_fatal(t, format_args!("session {id} not listed"));
        if format!("{} {}", s.model, s.effort) != shown {
            fatal!(t, "{args:?} shown as {} {}, not {shown}", s.model, s.effort);
        }
        let told = read(t, &log);
        serde_json::from_str::<Value>(told.trim().lines().last().unwrap_or("")).unwrap_or_default()
    };
    let defaults = |model: &str, effort: &str, speed: iv1::AgentSpeed| {
        w.set_agent_defaults(iv1::AgentDefaults {
            agent: "codex".into(),
            model: model.into(),
            effort: effort.into(),
            speed: speed.into(),
            ..Default::default()
        });
    };
    let effort = |p: &Value| p["config"]["model_reasoning_effort"].clone();

    defaults("gpt-fake-small", "low", AGENT_SPEED_STANDARD);
    let a = w.agent("codex");
    if a.defaults.model != "gpt-fake-small" || a.own.model != "gpt-fake-big" {
        fatal!(t, "after setting: defaults {:?}, own {:?}", a.defaults, a.own);
    }
    let p = start(&[], "gpt-fake-small low");
    if p["model"] != "gpt-fake-small" || p.get("serviceTier") != Some(&Value::Null) || effort(&p) != "low" {
        fatal!(t, "defaults not passed: {p}");
    }
    let p = start(&["--model", "gpt-fake-big"], "gpt-fake-big low");
    if p["model"] != "gpt-fake-big" || effort(&p) != "low" {
        fatal!(t, "the agent's model: {p}");
    }
    // The agent's effort, for the model it names, wins over the default.
    let p = start(&["--model", "gpt-fake-big", "--effort", "xhigh"], "gpt-fake-big xhigh");
    if p["model"] != "gpt-fake-big" || effort(&p) != "xhigh" {
        fatal!(t, "the agent's effort: {p}");
    }

    // Following Codex's own configuration, the session shows what that is.
    // Only the session's own tools remain in its config
    // (docs/agent-messages.md §7.4).
    defaults("", "", iv1::AgentSpeed::default());
    let p = start(&[], "gpt-fake-big high");
    if !p.is_object() || p.get("model").is_some() || p.get("serviceTier").is_some() {
        fatal!(t, "cleared, but the model or the speed is still set: {p}");
    }
    if !effort(&p).is_null() || p["config"]["mcp_servers"].is_null() {
        fatal!(t, "cleared, but the effort is still set, or the tools are missing: {p}");
    }
}
