//! config_test.go, with the file as JSON (the CLI's YAML form is M5's).

use std::collections::HashMap;

use aide_identity::pb::__buffa::oneof::admin_command::Command;
use aide_identity::pb::{AddProject, AdminCommand, AgentDefaults};

use super::*;
use crate::customagents::CustomEnv;
use crate::machine::test_machine;

async fn add_local(n: &Machine, cmd: Command) {
    n.apply_local(AdminCommand { command: Some(cmd), ..Default::default() }).await.unwrap();
}

fn in_place(id: &str, path: String) -> Command {
    Command::AddProject(Box::new(AddProject {
        project_id: id.into(),
        path,
        workspace: EnumValue::from(Workspace::WORKSPACE_IN_PLACE),
        ..Default::default()
    }))
}

fn export(n: &Machine) -> String {
    serde_json::to_string_pretty(&n.export_config().unwrap()).unwrap()
}

/// TestConfigRoundTrip: a machine's projects and roots, exported and
/// applied to a clean machine, export the same; a dry run changes nothing;
/// applying again changes nothing.
#[tokio::test]
async fn config_round_trip() {
    let base = tempfile::tempdir().unwrap();
    let root = base.path().join("root");
    for d in ["app", "notes"] {
        std::fs::create_dir_all(root.join(d)).unwrap();
    }
    let root_s = root.to_string_lossy().into_owned();
    let ((_da, a), (_db, b)) = (test_machine(), test_machine());
    add_local(
        &a,
        Command::SetWorkspaceRoots(Box::new(SetWorkspaceRoots { roots: vec![root_s.clone()], ..Default::default() })),
    )
    .await;
    let app = AddProject {
        project_id: "app".into(),
        path: root.join("app").to_string_lossy().into_owned(),
        workspace: EnumValue::from(Workspace::WORKSPACE_IN_PLACE),
        description: "the app".into(),
        agents: vec!["claude".into()],
        ..Default::default()
    };
    add_local(&a, Command::AddProject(Box::new(app.clone()))).await;
    add_local(&a, in_place("notes", root.join("notes").to_string_lossy().into_owned())).await;

    let want = export(&a);
    let c: ConfigFile = serde_json::from_str(&want).unwrap();
    let clean = export(&b);

    let res = b.apply_config(&c, true).await;
    assert!(
        res.error.is_none()
            && res.changes.len() == 3
            && res.changes[0].section == "workspace_roots"
            && res.changes[1].name == "app"
            && !res.changes[1].applied,
        "dry run: {res:?}"
    );
    assert_eq!(export(&b), clean, "the dry run changed something");
    let res = b.apply_config(&c, false).await;
    assert!(res.error.is_none() && res.changes.len() == 3 && res.changes[2].applied, "apply: {res:?}");
    assert_eq!(export(&b), want, "exported after apply");
    let res = b.apply_config(&c, false).await;
    assert!(res.error.is_none() && res.changes.is_empty(), "applied again: {res:?}");

    // A changed description is an update.
    let mut c2 = c.clone();
    c2.projects[0].description = "changed".into();
    let res = b.apply_config(&c2, false).await;
    assert!(res.error.is_none() && res.changes.len() == 1 && res.changes[0].action == "update", "{res:?}");
}

/// TestConfigRefusals: a project id at another path is a conflict: nothing
/// is changed. A file naming a folder that isn't here, or a project outside
/// the roots it sets, changes nothing either.
#[tokio::test]
async fn config_refusals() {
    let base = tempfile::tempdir().unwrap();
    let root = base.path().join("root");
    let other = base.path().join("other");
    std::fs::create_dir_all(root.join("app")).unwrap();
    std::fs::create_dir_all(&other).unwrap();
    let other_s = other.to_string_lossy().into_owned();
    let (_d, n) = test_machine();
    add_local(&n, in_place("app", other_s.clone())).await;
    let stored = n.st.project("app").unwrap().unwrap();
    let project = |id: &str, path: String, workspace: &str| ConfigProject {
        id: id.into(),
        path,
        workspace: workspace.into(),
        ..Default::default()
    };
    for (name, file, kind) in [
        (
            "conflict",
            ConfigFile {
                version: 1,
                workspace_roots: Some(vec![]),
                projects: vec![project("app", root.join("app").to_string_lossy().into_owned(), "in_place")],
                ..Default::default()
            },
            "invalid_state",
        ),
        (
            "missing folder",
            ConfigFile {
                version: 1,
                projects: vec![project("gone", base.path().join("gone").to_string_lossy().into_owned(), "in_place")],
                ..Default::default()
            },
            "not_found",
        ),
        (
            "outside",
            ConfigFile {
                version: 1,
                workspace_roots: Some(vec![root.to_string_lossy().into_owned()]),
                projects: vec![project("out", other_s.clone(), "in_place")],
                ..Default::default()
            },
            "outside_roots",
        ),
        ("version", ConfigFile { version: 9, ..Default::default() }, "usage"),
        (
            "workspace",
            ConfigFile { version: 1, projects: vec![project("x", other_s.clone(), "cloud")], ..Default::default() },
            "usage",
        ),
    ] {
        let res = n.apply_config(&file, false).await;
        let e = res.error.as_ref();
        assert!(e.is_some_and(|e| e.kind == kind && !e.hint.is_empty()), "{name}: {res:?}");
        assert!(n.workspace_roots().is_empty(), "{name}: the roots changed");
        assert_eq!(n.st.project("app").unwrap().unwrap().path, stored.path, "{name}: the project changed");
    }
}

/// TestConfigOwnerOnly: agent defaults and custom agents are exported, a
/// secret's value never; apply names those that differ and changes none
/// (the owner's devices set them), applying the rest, refused with kind
/// denied.
#[tokio::test]
async fn config_owner_only() {
    let dir = tempfile::tempdir().unwrap();
    let ((_da, a), (_db, b)) = (test_machine(), test_machine());
    a.mu.lock().unwrap().defaults.insert(
        "codex".into(),
        AgentDefaults {
            agent: "codex".into(),
            model: "gpt-5".into(),
            speed: EnumValue::from(AgentSpeed::AGENT_SPEED_FAST),
            ..Default::default()
        },
    );
    {
        let mut c = a.customs.write().unwrap();
        c.list = vec![CustomAgent {
            name: "mine".into(),
            command: "my-agent".into(),
            args: vec!["--acp".into()],
            env: vec![
                CustomEnv { name: "MODE".into(), value: "fast".into(), secret: false },
                CustomEnv { name: "MY_API_KEY".into(), ..Default::default() },
                CustomEnv { name: "OTHER".into(), secret: true, ..Default::default() },
            ],
            ..Default::default()
        }];
        c.secrets = HashMap::from([(
            "mine".to_string(),
            HashMap::from([
                ("MY_API_KEY".to_string(), "sk-very-secret".to_string()),
                ("OTHER".to_string(), "hidden-value".to_string()),
            ]),
        )]);
    }
    let mut c = a.export_config().unwrap();
    let y = serde_json::to_string(&c).unwrap();
    assert!(
        !y.contains("sk-very-secret")
            && !y.contains("hidden-value")
            && y.contains("MY_API_KEY")
            && y.contains(r#""speed":"fast""#)
            && y.contains(r#""value":"fast""#),
        "exported: {y}"
    );
    let want = vec![
        ConfigEnv { name: "MODE".into(), value: "fast".into(), secret: false },
        ConfigEnv { name: "MY_API_KEY".into(), value: String::new(), secret: true },
        ConfigEnv { name: "OTHER".into(), value: String::new(), secret: true },
    ];
    assert_eq!(c.custom_agents[0].env, want);
    // The same machine: nothing differs, nothing refused.
    let res = a.apply_config(&c, false).await;
    assert!(res.error.is_none() && res.changes.is_empty(), "applied to itself: {res:?}");

    c.projects = vec![ConfigProject {
        id: "here".into(),
        path: dir.path().to_string_lossy().into_owned(),
        workspace: "in_place".into(),
        ..Default::default()
    }];
    let res = b.apply_config(&c, false).await;
    let e = res.error.clone().unwrap();
    assert!(
        e.kind == "denied" && e.message.contains("agent_defaults codex") && e.message.contains("custom_agents mine"),
        "owner-only: {res:?}"
    );
    assert!(b.st.project("here").unwrap().is_some(), "the project was not applied");
    assert!(!b.mu.lock().unwrap().defaults.contains_key("codex") && b.customs.read().unwrap().list.is_empty());
}

/// The JSON as Go writes it: a section left out is null, and read back as
/// left out.
#[test]
fn config_json() {
    let c: ConfigFile = serde_json::from_str(r#"{"version":1,"workspace_roots":null,"projects":null}"#).unwrap();
    assert_eq!(c, ConfigFile { version: 1, ..Default::default() });
    let c: ConfigFile = serde_json::from_str(r#"{"version":1,"workspace_roots":[]}"#).unwrap();
    assert_eq!(c.workspace_roots, Some(vec![]));
    let r = ConfigResult { dry_run: true, ..Default::default() };
    assert_eq!(serde_json::to_string(&r).unwrap(), r#"{"dry_run":true,"changes":[]}"#);
}
