use aide_e2e::*;

/// The machine's environment with Antigravity, played by fakeacp, signed in.
fn antigravity(t: &T, more: &[&str]) -> Vec<String> {
    let own = [
        format!("GEMINI_HOME={}", antigravity_home(t)),
        format!("FAKE_ACP_STATE={}", t.temp_dir()),
        format!("AIDE_ANTIGRAVITY_BIN={}", fake(t, "fakeacp")),
        "FAKE_ACP_CONFIG=1".into(),
    ];
    concat(&own, more)
}

/// Exactly the agent-list and session commands coding_agent_list uses, through
/// the real relay and daemon. Only fakeacp runs: no Google requests or quota.
pub fn TestAntigravityModelCatalogs(t: &T) {
    for (name, options, models, failure, state) in [
        ("unsupported", "", "small,large", "", "session_required"),
        ("supported", "1", "small,large", "", "known"),
        ("empty", "1", "", "", "known"),
        ("auth", "1", "small", "-32000", "auth_required"),
        ("error", "1", "small", "-32603", "error"),
    ] {
        t.run(name, |t| catalogs(t, name, options, models, failure, state));
    }
}

fn catalogs(t: &T, name: &str, options: &str, models: &str, failure: &str, state: &str) {
    let log = join(&[&t.temp_dir(), "methods"]);
    let env = antigravity(
        t,
        &[
            &format!("FAKE_ACP_LOG={log}"),
            &format!("FAKE_ACP_OPTIONS={options}"),
            &format!("FAKE_ACP_MODELS={models}"),
            &format!("FAKE_ACP_OPTIONS_ERROR={failure}"),
        ],
    );
    let sessions = env.iter().find_map(|e| e.strip_prefix("FAKE_ACP_STATE=")).unwrap();
    let w = OwnerMac::with_agents(t, &env, &["antigravity"]);
    let list = || {
        let mut a = w.agent_list("antigravity");
        if len(&a["models"]) != 0 || !matches!(&a["default_model"], Value::Null) && a["default_model"] != "" {
            fatal!(t, "scoped data became machine-wide: {a}");
        }
        a["model_catalogs"].take()
    };
    let cs = list();
    let (c, at) = (&cs[0], |field: &str| cs[0][field].as_i64().unwrap_or(0));
    if len(&cs) != 1
        || c["state"] != state
        || c["scope"] != "isolated"
        || c["stale"] == true
        || at("observed_at_unix_ms") == 0
        || at("expires_at_unix_ms") <= at("observed_at_unix_ms")
    {
        fatal!(t, "discovery: {cs}");
    }
    if name == "supported" && (len(&c["models"]) != 2 || c["default_model"] != "small") {
        fatal!(t, "options: {cs}");
    }
    if name == "empty" && len(&c["models"]) != 0 {
        fatal!(t, "empty: {cs}");
    }
    // Its check's handshake (工单 #176), then its models' own; listed again,
    // neither again.
    list();
    let methods = read(t, &log);
    let want = if options == "1" { "initialize\ninitialize\nsession/options\n" } else { "initialize\ninitialize\n" };
    if methods != want {
        fatal!(t, "listing created a session or re-probed: {methods:?}");
    }
    if std::fs::read_dir(sessions).or_fatal(t, sessions).count() != 0 {
        fatal!(t, "discovery left session history");
    }
    let r = w.cli(secs(30), &["agent", "list", "--agent", "antigravity"]);
    if r.code != 0 || !r.stdout.contains(state) {
        fatal!(t, "human-readable state: {r:?}");
    }
    if name != "unsupported" {
        return;
    }

    // The user now requests a normal session. Its model data is harvested
    // before the prompt, without an extra discovery session.
    let id =
        w.run_session(MINUTE, &["--agent", "antigravity", "--model", "large", "--prompt", "say observed"]).session_id;
    let session_catalog =
        |cs: &Value| of_session(cs, &id).or_fatal(t, format_args!("missing session observation: {cs}"));
    let cs = list();
    let c = session_catalog(&cs);
    if len(&cs) != 2 || c["default_model"] != "small" || c["current_model"] != "large" {
        fatal!(t, "normal session catalog: {cs}");
    }
    let options = json!([{"id": "model", "category": "model", "type": "select", "currentValue": "next",
        "options": [{"value": "next", "name": "Next"}]}]);
    w.turn(&id, &format!("model-options {options}\nsay updated"));
    let c = session_catalog(&list());
    if c["source"] != "acp_update"
        || c["default_model"] != "small"
        || c["current_model"] != "next"
        || len(&c["models"]) != 1
        || c["models"][0]["id"] != "next"
    {
        fatal!(t, "updated catalog: {c}");
    }
    let methods = read(t, &log);
    if methods.matches("session/new\n").count() != 1
        || methods.matches("session/prompt\n").count() != 2
        || methods.contains("session/options")
    {
        fatal!(t, "extra inference/session: {methods}");
    }
}

fn len(list: &Value) -> usize {
    list.as_array().map_or(0, Vec::len)
}

/// The catalog a session left, among an agent's.
fn of_session(catalogs: &Value, id: &str) -> Option<Value> {
    let mine = |c: &&Value| c["scope"].as_str().is_some_and(|s| s.ends_with(&format!("/{id}")));
    catalogs.as_array()?.iter().find(mine).cloned()
}

/// The same in the desktop app. It uses an already-installed Electron only:
/// unlike the general desktop harness, this test never invokes an installer
/// or updates the running user's app.
pub fn TestAntigravityModelCatalogDesktop(t: &T) {
    if !cfg!(target_os = "macos") {
        t.skip("desktop macOS e2e");
    }
    let dir = join(&[&program::repo_root().to_string_lossy(), "apps", "desktop"]);
    if !exists(&join(&[&dir, "node_modules/electron/dist/Electron.app/Contents/MacOS/Electron"])) {
        t.skip("Electron must already be installed");
    }
    let w = OwnerMac::with_agents(t, &antigravity(t, &["FAKE_ACP_MODELS=small,large"]), &["antigravity"]);
    let (s, r) =
        w.start_session(MINUTE, &["--agent", "antigravity", "--model", "large", "--wait", "--prompt", "say observed"]);
    if r.code != 0 {
        fatal!(t, "fake session: {r:?}");
    }
    let pnpm = |env: &[String], within, args: &[&str]| {
        let r = run(t, env, within, "pnpm", &[&["--dir", dir.as_str()], args].concat());
        if r.code != 0 {
            fatal!(t, "pnpm {args:?}: {r:?}");
        }
    };
    let out = format!("AIDE_DESKTOP_OUT={}", join(&[&t.temp_dir(), "app"]));
    pnpm(&[out.clone(), "VERSION=0.1.0-rc7".into()], secs(300), &["build"]);
    let file = join(&[&t.temp_dir(), "fixture.json"]);
    let fixture = json!({"socket": w.sock, "sessions": {"observed": s.session_id}, "cli": w.program("aide"),
        "cliEnv": w.cli_env});
    write(t, &file, fixture.to_string());
    let env = [
        format!("AIDE_E2E_FIXTURE={file}"),
        out,
        format!("AIDE_PW_OUT={}", join(&[&t.temp_dir(), "results"])),
        "AIDE_MODEL_CATALOG_TEST=1".into(),
    ];
    pnpm(&env, secs(180), &["exec", "playwright", "test", "model-catalogs.spec.ts"]);
}

/// Antigravity is a first-class local coding agent (工单 #111 升级补充) with
/// 3-tier permission presets, read-only enforcement, real session
/// continuation, and #117 unified "Provider · Model ID" naming.
pub fn TestAntigravityFirstClassDispatch(t: &T) {
    let env = antigravity(
        t,
        &[
            "FAKE_ACP_OPTIONS=1",
            "FAKE_ACP_REQUIRE_MODE=1",
            "FAKE_ACP_RESUME=resume",
            "FAKE_ACP_MODELS=gemini-2.5-pro,claude-sonnet-4-5",
        ],
    );
    let w = OwnerMac::with_agents(t, &env, &["antigravity"]);

    // 1. agent list exposes 3 permission presets and #117 formatted observed
    // models.
    let a = w.agent_list("antigravity");
    if len(&a["modes"]) != 3 || a["modes"][0]["id"] != "read-only" {
        fatal!(t, "expected 3 permission presets, got {}", a["modes"]);
    }
    let models = &a["model_catalogs"][0]["models"];
    if len(models) != 2
        || models[0]["name"] != "Google · gemini-2.5-pro"
        || models[1]["name"] != "Anthropic · claude-sonnet-4-5"
    {
        fatal!(t, "expected #117 model names, got {}", a["model_catalogs"]);
    }

    // 2. With --mode read-only a write is blocked by Aide's gate; the same
    // session goes on cleanly.
    let args = ["--agent", "antigravity", "--mode", "read-only", "--prompt", "write blocked.txt nope"];
    let id = w.run_session(MINUTE, &args).session_id;
    let says = |want: &str| {
        let ev = w.events_text(&id);
        if !ev.contains(want) {
            fatal!(t, "expected {want:?} in the events, got:\n{ev}");
        }
    };
    says("read-only mode");
    w.turn(&id, "say continued");
    says("continued");

    // 3. An invalid permission preset fails inline.
    let args = [
        "session",
        "start",
        "--project",
        "demo",
        "--agent",
        "antigravity",
        "--mode",
        "invalid-tier",
        "--prompt",
        "say no",
    ];
    let r = w.cli(secs(30), &args);
    if r.code == 0 {
        fatal!(t, "expected invalid mode to fail, got: {r:?}");
    }
}

/// Antigravity's models with thinking levels take a reasoning effort from
/// Aide (工单 #197). A session started with one is not refused for the machine
/// having no list of its models (they are its sessions' catalogs), the agent
/// sets it, and the catalog its session left tells the model's efforts, so
/// the desktop offers them.
pub fn TestAntigravityReasoningEffort(t: &T) {
    let env = antigravity(
        t,
        &[
            "FAKE_ACP_MODELS=gemini-3.5-flash,gemini-4-carbon",
            "FAKE_ACP_EFFORTS=gemini-3.5-flash=low|high;gemini-4-carbon=low|medium|high",
        ],
    );
    let w = OwnerMac::with_agents(t, &env, &["antigravity"]);
    let args =
        ["--agent", "antigravity", "--model", "gemini-4-carbon", "--effort", "medium", "--prompt", "say thought"];
    let id = w.run_session(MINUTE, &args).session_id;
    let a = w.agent_list("antigravity");
    let c = of_session(&a["model_catalogs"], &id).or_fatal(t, format_args!("no catalog of its session: {a}"));
    let efforts = json!(["low", "medium", "high"]);
    if !c["models"]
        .as_array()
        .is_some_and(|l| l.iter().any(|m| m["id"] == "gemini-4-carbon" && m["efforts"] == efforts))
    {
        fatal!(t, "its session's catalog: {c}");
    }
}
