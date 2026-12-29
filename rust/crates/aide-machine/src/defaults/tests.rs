//! defaults_test.go, as far as it needs no sessions: setting and refusing
//! defaults, the default workspace, what an ACP agent offered (kept, read
//! back, given way to), and the checks a session's start makes. Those that
//! start sessions are in sessions/settings_tests.rs.

use std::sync::Arc;
use std::time::Duration;

use aide_identity::pb::__buffa::oneof::admin_command::Command;
use aide_identity::pb::{AddProject, AdminCommand, RemoveProject, Workspace};

use super::*;
use crate::machine::Providers;
use crate::machine::test_machine_with;

/// An agent with no optional interfaces, as the stand-in's default was:
/// the fake.
fn fake() -> Arc<dyn aide_provider::Provider> {
    Arc::new(aide_provider::fake::Provider)
}

fn agents(names: &[&str]) -> Providers {
    names.iter().map(|n| (n.to_string(), fake())).collect()
}

async fn admin(n: &Machine, c: Command) -> Result<String> {
    n.exec_admin(&AdminCommand { command: Some(c), ..Default::default() }).await
}

fn defaults(d: AgentDefaults) -> Command {
    Command::SetAgentDefaults(Box::new(d))
}

/// TestAgentDefaults, its settings: kept, read back after the machine opens
/// again, and the wrong ones refused.
#[tokio::test]
async fn agent_defaults_set_and_refused() {
    let (dir, n) = test_machine_with(agents(&["codex", "claude"]));
    assert_eq!(n.agent_defaults("codex"), Settings::default(), "the agent's own configuration");
    let std = EnumValue::from(AgentSpeed::AGENT_SPEED_STANDARD);
    admin(
        &n,
        defaults(AgentDefaults {
            agent: "codex".into(),
            model: "gpt-5.6-luna".into(),
            effort: "low".into(),
            speed: std,
            ..Default::default()
        }),
    )
    .await
    .unwrap();
    let want = Settings { model: "gpt-5.6-luna".into(), effort: "low".into(), speed: std, mode: String::new() };
    assert_eq!(n.agent_defaults("codex"), want);
    // Kept: read as the machine opens.
    n.close();
    let st = std::sync::Arc::new(crate::store::Store::open(&dir.path().join(crate::machine::STORE_NAME)).unwrap());
    let again = Machine::assemble(
        crate::machine::Config {
            providers: agents(&["codex"]),
            log: Some(std::sync::Arc::new(|_, _, _| {})),
            ..Default::default()
        },
        st,
        "m".into(),
    );
    assert_eq!(again.agent_defaults("codex"), want);

    for (d, why) in [
        (AgentDefaults { agent: "nosuch".into(), model: "m".into(), ..Default::default() }, "no such coding agent"),
        (
            AgentDefaults {
                agent: "claude".into(),
                speed: EnumValue::from(AgentSpeed::AGENT_SPEED_FAST),
                ..Default::default()
            },
            "only Codex has a speed",
        ),
        (AgentDefaults { agent: "codex".into(), model: "two words".into(), ..Default::default() }, "not a model name"),
        (
            AgentDefaults { agent: "codex".into(), effort: "High".into(), ..Default::default() },
            "not a reasoning effort",
        ),
        (AgentDefaults { agent: "codex".into(), speed: EnumValue::from(9), ..Default::default() }, "unknown speed"),
        (
            AgentDefaults { agent: "codex".into(), mode: "ask".into(), ..Default::default() },
            "the agent offers no such mode here",
        ),
    ] {
        let e = admin(&n, defaults(d.clone())).await.unwrap_err();
        assert_eq!((e.code, crate::text(&e)), (ErrorCode::InvalidArgument, why.to_string()), "{d:?}");
    }
}

/// TestDefaultProject (工单 #230), its defaults: one of the agent's
/// projects, gone when its project is removed; the first workspace an
/// agent without a default is given becomes its default, the next doesn't
/// replace it; a narrowed project is no longer a default of the agents it
/// left out.
#[tokio::test]
async fn default_project() {
    let (_dir, n) = test_machine_with(agents(&["codex", "claude"]));
    let folders = tempfile::tempdir().unwrap();
    let add = |id: &str, agents: &[&str]| {
        let path = folders.path().join(id);
        std::fs::create_dir_all(&path).unwrap();
        Command::AddProject(Box::new(AddProject {
            project_id: id.into(),
            path: path.to_string_lossy().into_owned(),
            workspace: EnumValue::from(Workspace::WORKSPACE_IN_PLACE),
            agents: agents.iter().map(|a| a.to_string()).collect(),
            ..Default::default()
        }))
    };
    admin(&n, add("other", &["claude"])).await.unwrap();
    assert_eq!(n.default_project("claude"), "other", "its first workspace");
    assert_eq!(n.default_project("codex"), "");
    let set = |p: &str| defaults(AgentDefaults { agent: "codex".into(), project: p.into(), ..Default::default() });
    for p in ["nosuch", "other"] {
        assert!(admin(&n, set(p)).await.is_err(), "default {p:?} accepted");
    }
    admin(&n, add("third", &["codex"])).await.unwrap();
    admin(&n, add("fourth", &["codex"])).await.unwrap();
    assert_eq!(n.default_project("codex"), "third", "the next doesn't replace it");
    admin(&n, set("fourth")).await.unwrap();
    assert_eq!(n.default_project("codex"), "fourth");
    // Narrowed to claude: no longer codex's default.
    admin(&n, add("fourth", &["claude"])).await.unwrap();
    assert_eq!(n.default_project("codex"), "");
    admin(&n, Command::RemoveProject(Box::new(RemoveProject { project_id: "other".into(), ..Default::default() })))
        .await
        .unwrap();
    assert_eq!(n.default_project("claude"), "", "its default removed");
    n.move_default_project("", "x");
    assert_eq!(n.default_project("codex"), "x", "a move from none sets it");
}

const BEFORE: &str = concat!(
    r#"{"Models":["#,
    r#"{"ID":"[\"deepseek\",\"deepseek-v4-flash\"]","Name":"deepseek-v4-flash (DeepSeek)","Efforts":["high"]},"#,
    r#"{"ID":"[\"deepseek-account\",\"deepseek-v4-flash\"]","Name":"DeepSeek-V4.1-Flash (DeepSeek Account)","Efforts":null},"#,
    r#"{"ID":"[\"deepseek-account\",\"deepseek-v4-pro\"]","Name":"DeepSeek-V4-Pro (DeepSeek Account)","Efforts":null}],"#,
    r#""Modes":null,"Own":{"Model":"[\"deepseek\",\"deepseek-v4-flash\"]"}}"#
);

/// What an agent offered, as an earlier Aide kept it and as this one keeps
/// it: Go's JSON, read back as written.
#[test]
fn kept_offers_json() {
    let k = KeptOffers::from_json(BEFORE.as_bytes()).unwrap();
    assert_eq!((k.format, k.at, k.offers.models.len()), (0, None, 3));
    assert_eq!(k.offers.models[0].efforts, Some(vec!["high".to_string()]));
    assert_eq!(k.offers.models[1].efforts, None, "null is not told, as Go's nil");
    assert_eq!(k.offers.own.model, r#"["deepseek","deepseek-v4-flash"]"#);
    let at = std::time::UNIX_EPOCH + Duration::new(1_772_582_400, 5_000);
    let kept = KeptOffers {
        offers: Offers {
            models: vec![Model {
                id: r#"["p","a"]"#.into(),
                name: "A <p>".into(),
                efforts: Some(vec![]),
                source: "p".into(),
                input_cost_per_million: 1.5,
                ..Default::default()
            }],
            modes: vec![Mode { id: "ask".into(), name: "Ask".into() }],
            own: Settings { model: r#"["p","a"]"#.into(), mode: "ask".into(), ..Default::default() },
        },
        format: OFFERS_FORMAT,
        at: Some(at),
    };
    let j = kept.to_json();
    assert_eq!(
        j,
        r#"{"Models":[{"ID":"[\"p\",\"a\"]","Name":"A \u003cp\u003e","Efforts":[],"Source":"p","InputCostPerMillion":1.5}],"Modes":[{"ID":"ask","Name":"Ask"}],"Own":{"Model":"[\"p\",\"a\"]","Effort":"","Speed":0,"Mode":"ask"},"Format":4,"At":"2026-03-04T00:00:00.000005Z"}"#
    );
    assert_eq!(KeptOffers::from_json(j.as_bytes()), Some(kept));
    // Go's names match case aside, and an offset time reads as its instant.
    let k = KeptOffers::from_json(br#"{"models":[{"id":"x","name":"X"}],"format":4,"at":"2026-03-04T08:00:00+08:00"}"#)
        .unwrap();
    assert_eq!(
        (k.offers.models[0].id.as_str(), k.format, k.at),
        ("x", 4, Some(std::time::UNIX_EPOCH + Duration::from_secs(1_772_582_400)))
    );
    assert!(KeptOffers::from_json(b"not json").is_none());
}

/// What an agent's session offered is kept, in the format of now, and read
/// as the machine opens again; offered efforts fill those a session did not
/// tell (TestOfferedPreservesProbedMultiModelEfforts, 工单 #218).
#[tokio::test]
async fn offered_kept_and_efforts_preserved() {
    let (_dir, n) = test_machine_with(agents(&["deepseek"]));
    let flash = Model {
        id: r#"["d","flash"]"#.into(),
        name: "flash".into(),
        efforts: Some(vec!["low".into(), "high".into()]),
        ..Default::default()
    };
    let pro = Model {
        id: r#"["d","pro"]"#.into(),
        name: "pro".into(),
        efforts: Some(vec!["medium".into(), "xhigh".into()]),
        ..Default::default()
    };
    n.mu.lock().unwrap().infos.insert(
        "deepseek".into(),
        Info { available: true, models: vec![flash.clone(), pro.clone()], ..Default::default() },
    );
    let untold = |m: &Model| Model { efforts: None, ..m.clone() };
    n.offered(
        "deepseek",
        Offers {
            models: vec![flash.clone(), untold(&pro)],
            own: Settings { model: flash.id.clone(), ..Default::default() },
            ..Default::default()
        },
    );
    let efforts = |n: &Machine| -> Vec<Option<Vec<String>>> {
        n.mu.lock().unwrap().offers["deepseek"].models.iter().map(|m| m.efforts.clone()).collect()
    };
    assert_eq!(efforts(&n), vec![flash.efforts.clone(), pro.efforts.clone()], "the probed efforts of pro stay");
    n.offered("deepseek", Offers { models: vec![untold(&flash), untold(&pro)], ..Default::default() });
    assert_eq!(efforts(&n), vec![flash.efforts.clone(), pro.efforts.clone()], "both kept from what it offered before");
    let b = n.st.get(&format!("{K_AGENT_OFFERS}deepseek")).unwrap().unwrap();
    assert!(String::from_utf8_lossy(&b).contains(&format!(r#""Format":{OFFERS_FORMAT}"#)));
    // The info a check found now lists what the session offered.
    assert_eq!(n.mu.lock().unwrap().infos["deepseek"].models.len(), 2);
    n.offered_efforts("deepseek", &pro.id, Some(vec!["high".into()]));
    assert_eq!(efforts(&n)[1], Some(vec!["high".to_string()]));
    // Read back as the machine opens.
    n.mu.lock().unwrap().offers.clear();
    n.load_defaults();
    assert_eq!(efforts(&n)[1], Some(vec!["high".to_string()]));
}

/// TestProbeGivesWayToASession (工单 #129 返修): models a check kept from an
/// earlier probe give way to those a session offered since, and a probe
/// newer than the session's offer stands.
#[test]
fn probe_gives_way_to_a_session() {
    let (_dir, n) = test_machine_with(agents(&["deepseek"]));
    let flash = Model { id: "flash".into(), name: "flash".into(), ..Default::default() };
    let probe = |at: SystemTime| Info {
        available: true,
        models: vec![flash.clone()],
        models_at: Some(at),
        ..Default::default()
    };
    let listed = |i: Info| with_offers(&n.mu.lock().unwrap(), "deepseek", i).models.len();
    let earlier = SystemTime::now() - Duration::from_secs(60);
    assert_eq!(listed(probe(earlier)), 1);
    let full = vec![
        flash.clone(),
        Model { id: "m1".into(), ..Default::default() },
        Model { id: "m2".into(), ..Default::default() },
    ];
    n.offered("deepseek", Offers { models: full, ..Default::default() });
    assert_eq!(listed(probe(earlier)), 3, "after a session offered more");
    {
        let mut c = n.mu.lock().unwrap();
        c.offers.clear();
        c.offers_at.clear();
    }
    n.load_defaults();
    assert_eq!(listed(probe(earlier)), 3, "after a restart");
    assert_eq!(listed(probe(SystemTime::now() + Duration::from_secs(1))), 1, "a newer probe");
}

#[test]
fn checks_of_a_start() {
    let i = Info {
        models: vec![
            Model {
                id: "gpt-big".into(),
                efforts: Some(vec!["low".into(), "high".into(), "xhigh".into()]),
                ..Default::default()
            },
            Model { id: "gpt-small".into(), efforts: Some(vec!["low".into(), "high".into()]), ..Default::default() },
        ],
        modes: vec![Mode { id: "ask".into(), name: "Ask".into() }],
        all_models: true,
        ..Default::default()
    };
    let msg = |r: Result<()>| r.map_err(|e| crate::text(&e)).err().unwrap_or_default();
    assert_eq!(
        msg(check_settings("codex", &i, "gpt-nope", "", "")),
        r#"codex on this machine has no model "gpt-nope" (one of: gpt-big, gpt-small)"#
    );
    assert_eq!(
        msg(check_settings("codex", &i, "gpt-small", "xhigh", "gpt-small")),
        r#"codex's model gpt-small has no reasoning effort "xhigh" (one of: low, high)"#
    );
    assert_eq!(
        msg(check_settings("codex", &i, "", "max", "")),
        r#"codex has no reasoning effort "max" (one of: low, high, xhigh)"#
    );
    assert!(check_settings("codex", &i, "", "xhigh", "").is_ok());
    let none = Info::default();
    assert_eq!(msg(check_settings("pi", &none, "any", "low", "")), "pi on this machine takes no reasoning effort");
    assert!(check_settings("dsh", &Info { some_efforts: true, ..Default::default() }, "", "low", "").is_ok());

    assert!(check_mode("kimi", &i, "ask").is_ok() && check_mode("kimi", &i, "").is_ok());
    assert_eq!(msg(check_mode("kimi", &i, "code")), r#"kimi on this machine has no mode "code" (one of: ask)"#);
    assert!(msg(check_mode("kimi", &none, "code")).contains("offers no session modes"));

    assert!(check_default_mode("kimi", &i, "", false).is_ok());
    let e = check_default_mode("kimi", &i, "", true).unwrap_err();
    assert_eq!(e.code, ErrorCode::FailedPrecondition);
    assert_eq!(
        crate::text(&e),
        "no mode named, and kimi has no default mode on this machine (one of: ask): name a mode"
    );
    assert!(
        crate::text(&check_default_mode("kimi", &i, "gone", true).unwrap_err())
            .contains(r#"default mode on this machine, "gone", is not one it offers"#)
    );

    let proj = Project { id: "app".into(), dsh_preset: "workspace-write".into(), ..Default::default() };
    assert_eq!(claude_ceiling("claude", Some(&proj)), "workspace-write");
    assert_eq!(claude_ceiling("codex", Some(&proj)), "");
    assert!(check_ceiling("claude", Some(&proj), "acceptEdits").is_ok());
    let e = check_ceiling("claude", Some(&proj), "").unwrap_err();
    assert_eq!(
        crate::text(&e),
        r#"project "app" holds Claude Code sessions to workspace-write, and mode "danger-full-access" goes past it: choose a mode within it (default, acceptEdits, plan, dontAsk, read-only, workspace-write), or raise the project's permission"#
    );
    assert!(check_ceiling("claude", None, "bypassPermissions").is_ok());
    assert_eq!(
        by_source(&[Model { source: "a · b".into(), ..Default::default() }, Model::default()]),
        "map[-:1 a:1 b:1]"
    );
}

/// TestKeptOffersFromBefore (工单 #117): what DSH offered as an earlier
/// Aide kept it (each earlier format) is read as it is listed now, both
/// lines said, without waiting for a new session; kept again, it is kept
/// as now.
#[test]
fn kept_offers_from_before() {
    let (_dir, n) = test_machine_with(agents(&["deepseek"]));
    let key = format!("{K_AGENT_OFFERS}deepseek");
    let read_again = |kept: &str| {
        n.st.set(&key, kept.as_bytes()).unwrap();
        n.mu.lock().unwrap().offers.clear();
        n.load_defaults(); // as when aided starts again
        n.mu.lock().unwrap().offers["deepseek"].models.clone()
    };
    let want = [
        Model {
            id: r#"["deepseek","deepseek-v4-flash"]"#.into(),
            name: "DeepSeek · deepseek-v4-flash".into(),
            source: "DeepSeek · DeepSeek Account".into(),
            efforts: Some(vec!["high".into()]),
            ..Default::default()
        },
        Model {
            id: r#"["deepseek-account","deepseek-v4-pro"]"#.into(),
            name: "DeepSeek · deepseek-v4-pro".into(),
            source: "DeepSeek Account".into(),
            ..Default::default()
        },
    ];
    assert_eq!(read_again(BEFORE), want);
    let listed = with_offers(&n.mu.lock().unwrap(), "deepseek", Info::default()).models;
    assert_eq!(listed, want, "what its status lists");
    // Format 2: names of the market.
    let fmt2 = r#"{"Models":[{"ID":"[\"deepseek\",\"deepseek-v4-flash\"]","Name":"DeepSeek-V4.1-Flash","Source":"DeepSeek · DeepSeek Account","Efforts":["high"]},{"ID":"[\"deepseek-account\",\"deepseek-v4-pro\"]","Name":"DeepSeek-V4-Pro","Source":"DeepSeek Account"}],"Own":{"Model":"[\"deepseek\",\"deepseek-v4-flash\"]"},"Format":2}"#;
    assert_eq!(read_again(fmt2), want, "from format 2");
    let o = n.mu.lock().unwrap().offers["deepseek"].clone();
    n.offered("deepseek", o);
    let b = n.st.get(&key).unwrap().unwrap();
    assert!(String::from_utf8_lossy(&b).contains(&format!(r#""Format":{OFFERS_FORMAT}"#)), "kept: {b:?}");
    // Format 3 cut a route's tag short.
    let fmt3 = r#"{"Models":[{"ID":"[\"openrouter\",\"deepseek/deepseek-r1:free\"]","Name":"openrouter · free","Source":"openrouter"}],"Own":{"Model":"[\"openrouter\",\"deepseek/deepseek-r1:free\"]"},"Format":3}"#;
    let got: Vec<String> = read_again(fmt3).into_iter().map(|m| m.name).collect();
    assert_eq!(got, ["openrouter · deepseek-r1:free"], "from format 3");
}
