//! models_test.go: Antigravity's model catalogs against Go's fakeacp.

use std::time::{Duration, SystemTime};

use super::*;
use crate::acp::agents::antigravity_agent;
use crate::acp::antigravity::tests::agy;
use crate::acp::tests::{fake_bin, fixture, of, real, tmp};
use crate::{EventKind, Provider as _};

fn methods(log: &str) -> String {
    std::fs::read_to_string(log).unwrap_or_default()
}

/// `TestAntigravityModelDiscovery`.
#[tokio::test]
async fn antigravity_model_discovery() {
    for (name, options, models, failure, want) in [
        ("unsupported", "", "small,large", "", "session_required"),
        ("supported", "1", "small,large", "", "known"),
        ("empty", "1", "", "", "known"),
        ("auth", "1", "small", "-32000", "auth_required"),
        ("error", "1", "small", "-32603", "error"),
    ] {
        let (home, state, logs) = (tmp(), tmp(), tmp());
        let log = format!("{}/methods", real(&logs));
        let p = agy(
            &real(&home),
            &[
                format!("FAKE_ACP_STATE={}", real(&state)),
                format!("FAKE_ACP_OPTIONS={options}"),
                format!("FAKE_ACP_MODELS={models}"),
                format!("FAKE_ACP_OPTIONS_ERROR={failure}"),
                format!("FAKE_ACP_LOG={log}"),
            ],
        );
        let c = p.model_catalogs();
        assert!(c.len() == 1 && c[0].state == "unknown", "{name}: before discovery: {c:?}");
        assert!(p.discover(Check::default()).await.available, "{name}");
        let cs = p.model_catalogs();
        assert!(
            cs.len() == 1 && cs[0].state == want && cs[0].scope == "isolated" && cs[0].observed_at.is_some(),
            "{name}: catalogs: {cs:?}"
        );
        let c = &cs[0];
        if name == "supported" {
            assert!(
                c.models.len() == 2
                    && c.models[1].id == "large"
                    && c.default_model == "small"
                    && c.source == "acp_options",
                "models: {c:?}"
            );
        }
        if name == "empty" {
            assert!(c.models.is_empty() && c.default_model.is_empty(), "empty: {c:?}");
        }
        let before = methods(&log);
        p.model_catalogs();
        p.discover(Check::default()).await;
        let after = methods(&log);
        assert_eq!(before, after, "{name}: fresh catalog re-probed");
        // Its check's handshake (工单 #176), then its models' own.
        let mut want = "initialize\ninitialize\n".to_string();
        if options == "1" {
            want += "session/options\n";
        }
        assert_eq!(after, want, "{name}: discovery sent unexpected RPCs");
        assert_eq!(std::fs::read_dir(state.path()).unwrap().count(), 0, "{name}: model discovery created a session");
    }
}

/// `TestAntigravityModelTimeout`.
#[tokio::test]
async fn antigravity_model_timeout() {
    let (home, state) = (tmp(), tmp());
    let p = agy(&real(&home), &[]);
    let mut env = p.probe_env();
    env.extend([
        format!("FAKE_ACP_STATE={}", real(&state)),
        "FAKE_ACP_OPTIONS=1".into(),
        "FAKE_ACP_OPTIONS_ERROR=wait".into(),
    ]);
    let check = Check::default().within(Duration::from_millis(200));
    p.discover_models(&check, &fake_bin(), &[], &env).await;
    let cs = p.model_catalogs();
    assert!(cs.len() == 1 && cs[0].state == "timeout", "timeout: {cs:?}");
}

/// The fixture as Antigravity, its catalogs read from home's folder as its
/// sessions have it.
fn agy_fixture(env: &[&str]) -> (crate::acp::tests::Fixture, tempfile::TempDir) {
    let home = tmp();
    let mut f = fixture(env);
    f.p.agent = antigravity_agent("darwin");
    f.p.home.set_home(&real(&home));
    f.env.push(format!("GEMINI_HOME={}", real(&home)));
    (f, home)
}

/// `TestAntigravitySessionModelCatalog`.
#[tokio::test]
async fn antigravity_session_model_catalog() {
    let (mut f, home) = agy_fixture(&["FAKE_ACP_CONFIG=1", "FAKE_ACP_MODELS=small,large"]);
    let mut s = f.start("say ok", "", "large").await.expect("start");
    let (evs, _) = s.collect().await;
    let r#ref = of(&evs, EventKind::Ref)[0].r#ref.clone();
    let catalog = |p: &Provider| {
        let cs = p.model_catalogs();
        assert_eq!(cs.len(), 1, "catalogs: {cs:?}");
        cs[0].clone()
    };
    let c = catalog(&f.p);
    assert!(
        c.default_model == "small" && c.current_model == "large" && c.models.len() == 2,
        "override replaced default: {c:?}"
    );
    let options = r#"[{"id":"model","category":"model","type":"select","currentValue":"next","options":[{"value":"next","name":"Next"}]}]"#;
    s.send(&format!("model-options {options}\nsay changed")).await;
    s.collect().await;
    let c = catalog(&f.p);
    assert!(
        c.default_model == "small"
            && c.current_model == "next"
            && c.models.len() == 1
            && c.models[0].name == "Next"
            && c.source == "acp_update",
        "update: {c:?}"
    );
    s.close().await;
    // A resumed session's selected model does not become a new-session default.
    f.p = Provider { agent: antigravity_agent("darwin"), binary: fake_bin(), ..Default::default() };
    f.p.home.set_home(&real(&home));
    let mut s = f.start("say resumed", &r#ref, "").await.expect("resume");
    s.collect().await;
    let c = catalog(&f.p);
    assert!(c.default_model.is_empty() && c.current_model == "small", "resume inferred default: {c:?}");
    s.close().await;
}

/// `TestAntigravityCatalogExpiryAndIsolation`.
#[tokio::test]
async fn antigravity_catalog_expiry_and_isolation() {
    let (h, state) = (tmp(), tmp());
    let home = real(&h);
    let mut p = agy(
        &home,
        &[format!("FAKE_ACP_STATE={}", real(&state)), "FAKE_ACP_OPTIONS=1".into(), "FAKE_ACP_MODELS=small".into()],
    );
    p.discover(Check::default()).await;
    let key = model_context(&fake_bin(), &p.probe_env());
    let initial = serde_json::to_vec(&json!({"configOptions": [{"id": "model", "type": "select",
        "currentValue": "project-only", "options": [{"value": "project-only"}]}]}))
    .unwrap();
    p.catalogs.observe(&key, "one/session-a", "acp_session", &initial, true);
    let empty = RawValue::from_string("[]".into()).unwrap();
    p.catalogs.observe(&key, "two/session-b", "acp_session", &params_for_options(&empty), true);
    let mut cs = p.model_catalogs();
    assert!(
        cs.len() == 3
            && cs[1].default_model == "project-only"
            && cs[2].default_model.is_empty()
            && cs[2].state == "unknown",
        "scopes mixed: {cs:?}"
    );
    // Returned data cannot change the cache.
    cs[0].models[0].id = "mutated".into();
    assert_eq!(p.model_catalogs()[0].models[0].id, "small", "catalog aliases cache");
    {
        let mut cats = p.catalogs.lock();
        let v = cats.get_mut(&format!("{key}:isolated")).unwrap();
        v.value.expires_at = Some(SystemTime::now() - Duration::from_secs(1));
        v.checked = SystemTime::now() - MODEL_CATALOG_TTL;
    }
    p.agent.env.push("FAKE_ACP_OPTIONS_ERROR=-32603".into());
    // Past its TTL a passive check still starts nothing (工单 #112); only
    // one on purpose asks again.
    let before = format!("{:?}", p.model_catalogs());
    p.discover(Check::default()).await;
    assert_eq!(format!("{:?}", p.model_catalogs()), before, "a passive check re-probed");
    p.discover(Check::default().on_purpose()).await;
    for _ in 0..2 {
        // Repeated failures must not erase the last observation.
        p.catalogs.save(&key, ModelCatalog { scope: "isolated".into(), state: "error".into(), ..Default::default() });
    }
    let c = p.model_catalogs()[0].clone();
    assert!(
        c.state == "error"
            && c.models.len() == 1
            && c.models[0].id == "small"
            && c.expires_at.is_some_and(|e| e <= SystemTime::now()),
        "expired observation: {c:?}"
    );
    let other = tmp();
    p.home.set_home(&real(&other));
    let cs = p.model_catalogs();
    assert!(cs.len() == 1 && cs[0].state == "unknown" && cs[0].models.is_empty(), "auth contexts mixed: {cs:?}");
    p.home.set_home(&home);
    let rt = tmp();
    p.binary = format!("{}/different-runtime", real(&rt));
    let cs = p.model_catalogs();
    assert!(cs.len() == 1 && cs[0].state == "unknown", "runtimes mixed: {cs:?}");
}

/// `TestAntigravityModelResponseOrdering`: a setter's answer does not
/// overwrite the update that followed it.
#[tokio::test]
async fn antigravity_model_response_ordering() {
    let options = r#"[{"id":"model","type":"select","currentValue":"newer","options":[{"value":"newer"}]}]"#;
    let eager = format!("FAKE_ACP_EAGER_UPDATE={options}");
    let (f, _home) = agy_fixture(&["FAKE_ACP_CONFIG=1", "FAKE_ACP_MODELS=small,large", &eager]);
    let mut s = f.start("say ok", "", "large").await.expect("start");
    s.collect().await;
    let cs = f.p.model_catalogs();
    assert!(
        cs.len() == 1 && cs[0].current_model == "newer" && cs[0].default_model == "small",
        "setter response overwrote the following notification: {cs:?}"
    );
    s.close().await;
}

/// `TestModelOptionsStates`.
#[test]
fn model_options_states() {
    for (data, state, count) in [
        ("{}", "unknown", 0),
        (r#"{"configOptions":[]}"#, "unknown", 0),
        (r#"{"configOptions":[{"id":"model","type":"select","currentValue":"","options":[]}]}"#, "known", 0),
        (r#"{"configOptions":[{"id":"model","type":"select","currentValue":null,"options":[]}]}"#, "known", 0),
        (r#"{"configOptions":[{"id":"model","type":"select","currentValue":"x"}]}"#, "error", 0),
        (r#"{"configOptions":[{"id":"model","type":"select","currentValue":"x","options":null}]}"#, "error", 0),
        (
            r#"{"configOptions":[{"id":"other","type":"boolean","currentValue":true},{"id":"llm","category":"model","type":"select","currentValue":"x","options":[{"group":"g","options":[{"value":"x"},{"value":"x"}]}]}]}"#,
            "known",
            1,
        ),
        (r#"{"configOptions":[{"id":"model","type":"boolean","currentValue":true}]}"#, "error", 0),
        ("invalid", "error", 0),
    ] {
        let (models, _, got) = model_options(data.as_bytes());
        assert!(got == state && models.len() == count, "{data}: {got} {models:?}");
    }
    assert!(!model_context(&fake_bin(), &["GEMINI_HOME=/private/path".into()]).contains("/private/path"));
    assert_eq!(model_hash("x").len(), 16);
}

/// `TestAntigravityModelLevels` (工单 #197).
#[test]
fn antigravity_model_levels() {
    let data = br#"{
        "configOptions":[
            {"id":"model","category":"model","type":"select","currentValue":"gemini-3.5-flash","options":[
                {"value":"gemini-3.5-flash","name":"Gemini 3.5 Flash"},
                {"value":"gemini-4-carbon","name":"Gemini 4 Carbon"},
                {"value":"claude-sonnet-4-6","name":"Claude Sonnet 4.6"},
                {"value":"gpt-oss-120b-medium","name":"GPT-OSS 120B (Medium)"}]},
            {"id":"thinking_level","category":"thought_level","type":"select","currentValue":"high","options":[
                {"value":"low","name":"Low"},{"value":"medium","name":"Medium"},{"value":"high","name":"High"}]},
            {"id":"mode","category":"mode","type":"select","currentValue":"default","options":[{"value":"default","name":"Default"}]}],
        "models":{"currentModelId":"gemini-3-flash-agent","availableModels":[
            {"modelId":"gemini-3-flash-agent"},{"modelId":"gemini-3.5-flash-low"},{"modelId":"gemini-3.5-flash-extra-low"},
            {"modelId":"gemini-4-carbon-xhigh"},{"modelId":"gemini-4-carbon-high"},{"modelId":"gemini-4-carbon-low"},{"modelId":"gemini-4-carbon-medium"},
            {"modelId":"claude-sonnet-4-6"},
            {"modelId":"gpt-oss-120b-medium"}]}}"#;
    let (models, current, state) = model_options(data);
    assert!(state == "known" && current == "gemini-3.5-flash", "{state} {current}");
    let efforts = |ms: &[Model], id: &str| {
        ms.iter().find(|m| m.id == id).and_then(|m| m.efforts.clone()).unwrap_or_default().join(",")
    };
    for (id, want) in [
        ("gemini-3.5-flash", "low,medium,high"),      // the session's model: its option's
        ("gemini-4-carbon", "low,medium,high,xhigh"), // another family: from its variants, least first
        ("claude-sonnet-4-6", ""),                    // no levels
        ("gpt-oss-120b-medium", ""),                  // one variant only, and itself a model
    ] {
        assert_eq!(efforts(&models, id), want, "{id}");
    }
    // An update says the levels of the session's model only; the others'
    // known before stay.
    let p = Provider { agent: antigravity_agent("darwin"), binary: fake_bin(), ..Default::default() };
    p.catalogs.observe("k", "workspace", "acp_session", data, true);
    p.catalogs.observe(
        "k",
        "workspace",
        "acp_session",
        br#"{"configOptions":[
            {"id":"model","category":"model","type":"select","currentValue":"gemini-4-carbon","options":[
                {"value":"gemini-3.5-flash"},{"value":"gemini-4-carbon"},{"value":"claude-sonnet-4-6"}]},
            {"id":"thinking_level","category":"thought_level","type":"select","currentValue":"medium","options":[
                {"value":"low"},{"value":"medium"},{"value":"high"},{"value":"xhigh"}]}]}"#,
        false,
    );
    let c = p.catalogs.lock()["k:workspace"].value.clone();
    assert!(
        efforts(&c.models, "gemini-3.5-flash") == "low,medium,high"
            && efforts(&c.models, "gemini-4-carbon") == "low,medium,high,xhigh"
            && efforts(&c.models, "claude-sonnet-4-6").is_empty(),
        "after an update: {:?}",
        c.models
    );
}

/// `TestAntigravityModelEnrichment` (工单 #208 / #214).
#[test]
fn antigravity_model_enrichment() {
    let data = br#"{"configOptions":[{"id":"model","category":"model","type":"select","currentValue":"gemini-4-carbon","options":[
        {"value":"gemini-4-carbon","name":"Gemini 4 Carbon"},
        {"value":"gemini-4-argon","name":"Gemini 4 Argon"},
        {"value":"gemini-4-neon","name":"Gemini 4 Neon"},
        {"value":"gemini-4-hydrogen","name":"Gemini 4 Hydrogen"},
        {"value":"gemini-custom-exp","name":"Gemini Custom"},
        {"value":"claude-opus-5-5","name":"Claude Opus 5.5"},
        {"value":"claude-sonnet-5-5","name":"Claude Sonnet 5.5"},
        {"value":"claude-custom-exp","name":"Claude Custom"},
        {"value":"other-model","name":"Other"}
    ]}]}"#;
    let (models, _, state) = model_options(data);
    assert!(state == "known" && models.len() == 9, "{state} {}", models.len());
    for (id, ctx, input, output) in [
        ("gemini-4-carbon", 1_048_576, 2.0, 10.0),
        ("gemini-4-argon", 1_048_576, 2.0, 10.0),
        ("gemini-4-neon", 1_048_576, 3.0, 15.0),
        ("gemini-4-hydrogen", 1_048_576, 1.5, 7.5),
        ("gemini-custom-exp", 1_048_576, 0.0, 0.0),
        ("claude-opus-5-5", 200_000, 4.0, 20.0),
        ("claude-sonnet-5-5", 200_000, 2.0, 10.0),
        ("claude-custom-exp", 200_000, 0.0, 0.0),
        ("other-model", 0, 0.0, 0.0),
    ] {
        let m = models.iter().find(|m| m.id == id).unwrap();
        assert!(
            m.context_window == ctx && m.input_cost_per_million == input && m.output_cost_per_million == output,
            "{id}: {m:?}"
        );
    }
    // Values already set are never overwritten.
    let mut preset = Model {
        id: "gemini-4-carbon".into(),
        context_window: 500_000,
        input_cost_per_million: 9.0,
        output_cost_per_million: 99.0,
        ..Default::default()
    };
    enrich_antigravity_model(&mut preset);
    assert!(
        preset.context_window == 500_000
            && preset.input_cost_per_million == 9.0
            && preset.output_cost_per_million == 99.0
    );
}

/// `TestAntigravityClientName` (工单 #187): as the owner set, Aide tells
/// Antigravity's server it is T3 Code, and what it found of its models as
/// Aide is asked again; a name it does not take, or another agent, is
/// refused.
#[tokio::test]
async fn antigravity_client_name() {
    let (home, state, n) = (tmp(), tmp(), tmp());
    let names = format!("{}/names", real(&n));
    let p = agy(
        &real(&home),
        &[
            format!("FAKE_ACP_STATE={}", real(&state)),
            "FAKE_ACP_OPTIONS=1".into(),
            "FAKE_ACP_MODELS=small".into(),
            format!("FAKE_ACP_CLIENT_LOG={names}"),
        ],
    );
    let told = || std::fs::read_to_string(&names).unwrap_or_default().split_whitespace().collect::<Vec<_>>().join(",");
    p.discover(Check::default()).await;
    assert_eq!(told(), "aide,aide", "its check's handshake, its models'");
    p.set_client_name("t3-code").expect("t3-code");
    p.discover(Check::default()).await; // not on purpose: its models asked again all the same
    assert_eq!(told(), "aide,aide,t3-code,t3-code");
    assert!(p.set_client_name("zed").is_err(), "a name it does not take");
    let other =
        Provider { agent: crate::acp::Agent { name: "gemini".into(), ..Default::default() }, ..Default::default() };
    assert!(other.set_client_name("t3-code").is_err(), "another agent took a name");
    p.set_client_name("").expect("back to Aide's own");
    assert_eq!(p.client_name(), "aide");
}
