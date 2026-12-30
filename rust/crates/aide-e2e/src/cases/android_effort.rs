use aide_e2e::phone::app_value;
use aide_e2e::*;

/// 工单 #203 A: the phone chooses an Antigravity conversation's reasoning
/// effort as its composer does, on the core the Android app runs. Once a
/// session here has told its models, the phone's machine list carries the
/// catalog with each model's efforts (#197), as the app reads it (protojson:
/// modelCatalogs, its times as strings); a conversation the phone starts
/// with an effort and the default model runs at that effort (the agent
/// itself says so), and the phone reads the effort back from the session.
pub fn TestAndroidAntigravityEffort(t: &T) {
    let env = strings(&[
        &format!("GEMINI_HOME={}", antigravity_home(t)),
        &format!("FAKE_ACP_STATE={}", t.temp_dir()),
        &format!("AIDE_ANTIGRAVITY_BIN={}", fake(t, "fakeacp")),
        "FAKE_ACP_CONFIG=1",
        "FAKE_ACP_MODELS=gemini-4-carbon,gemini-3.5-flash",
        "FAKE_ACP_EFFORTS=gemini-4-carbon=low|medium|high;gemini-3.5-flash=low|high",
    ]);
    let w = OwnerMac::with_agents(t, &env, &["antigravity"]);
    let st = w.app().status(t);
    // Its models are told in a session: one first, on its default model.
    w.run_session(MINUTE, &["--agent", "antigravity", "--prompt", "say first"]);
    let phone = Phone::join(&w, &st.relay_url, &t.temp_dir(), "Xiaomi 15 Pro", "android");
    let phone = &phone.app;

    // The efforts its composer offers: the default model's, from the catalog its session left.
    let known = |c: &mv1::AgentModelCatalog| {
        let offers = |m: &mv1::AgentModel| m.id == "gemini-4-carbon" && m.efforts == ["low", "medium", "high"];
        c.state == "known" && c.default_model == "gemini-4-carbon" && c.models.iter().any(offers)
    };
    let mut doc = Value::Null;
    eventually(t, MINUTE, "Antigravity's model catalog on the phone", || {
        let ms = phone.list_machines(Default::default()).unwrap_or_default().machines;
        let mut agents = ms.iter().flat_map(|m| &m.status.agents);
        let a = agents.find(|a| a.name == "antigravity" && a.model_catalogs.iter().any(known));
        doc = app_value(&a);
        a.is_some()
    });
    // As the app's AgentStatus reads it (api/Models.kt AgentModelCatalog).
    let reads = |c: &Value| {
        let efforts = |m: &Value| m["efforts"] == json!(["low", "medium", "high"]);
        c["defaultModel"] == "gemini-4-carbon"
            && list(&c["models"]).iter().any(efforts)
            && c["observedAtUnixMs"].is_string()
    };
    if !list(&doc["modelCatalogs"]).iter().any(reads) {
        fatal!(t, "the app reads the catalog in: {doc}");
    }

    // A new conversation from the phone, its effort chosen and its model left at the default, as the composer sends it.
    let chosen = sv1::StartSessionRequest {
        idempotency_key: "t203-effort".into(),
        effort: "high".into(),
        ..in_project("demo", "antigravity", "config")
    };
    let id = phone.start(&st.local_machine_id, chosen).or_fatal(t, "start from the phone").session_id;
    let s = phone
        .wait_session(t, &id, "the phone's conversation done", |s| s.status == sv1::SessionStatus::SESSION_STATUS_IDLE);
    // The agent ran it at the effort chosen, on its default model; the phone reads the effort back.
    let got = format!("{} {}", s.result, w.events_text(&id));
    if !got.contains("config: gemini-4-carbon high") {
        fatal!(t, "the agent ran with: {got}");
    }
    if s.effort != "high" {
        fatal!(t, "the effort read back on the phone: {:?}", s.effort);
    }
}
