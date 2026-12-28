//! projectname_test.go: TestFolderOf, TestProjectFolderName and
//! TestProjectNamesSetRight (TestProjectDSHPreset needs sessions: M1.4),
//! and the folder helpers of projectmerge.go.

use aide_identity::pb::__buffa::oneof::admin_command::Command;
use aide_identity::pb::{AddProject, AdminCommand, Workspace};
use buffa::EnumValue;

use super::*;
use crate::machine::test_machine;

#[test]
fn folder_of_paths() {
    for (path, want) in [
        (r"D:\报表", "报表"),
        (r"D:\资料\", "资料"),
        (r"C:\Users\me\My App", "My App"),
        ("/home/me/app", "app"),
        ("/home/me/app/", "app"),
        (r"D:\", ""),
        ("D:", ""),
        ("/", ""),
        ("", ""),
    ] {
        assert_eq!(folder_of(path), want, "folder_of({path:?})");
    }
}

/// 工单 #88: a new project is named by its folder, "-2" on the folder's
/// name when another project is shown by it; one shown by its id already
/// gets no name.
#[test]
fn project_folder_name() {
    let others = vec![
        Project { id: "project".into(), name: "报表".into(), path: r"D:\报表".into(), ..Default::default() },
        Project { id: "app".into(), ..Default::default() },
    ];
    for (id, path, want) in [
        ("project-2", r"D:\资料", "资料"),
        ("project-3", r"E:\备份\报表", "报表-2"),
        ("myapp", "/home/me/MyApp", "MyApp"),
        ("app-2", "/srv/app", "app-2"),
        ("web", "/home/me/web", ""),
        ("billing", "/tmp/001", ""),
        ("project", "/home/me/app", ""),
        ("project-4", r"D:\", ""),
    ] {
        assert_eq!(folder_name(id, path, &others), want, "folder_name({id:?}, {path:?})");
    }
    assert_eq!(project_id_from_folder("报表", &others), "project-2");
    assert_eq!(project_id_from_folder("My App", &others), "my-app");
}

/// 工单 #88: through the admin command, a new project in a folder named in
/// Chinese is named by the folder, its twin elsewhere "报表-2"; added
/// again, it keeps the name. As the store opens, projects still shown by
/// the placeholder id made of such a folder are named by their folders.
#[tokio::test]
async fn project_names_set_right() {
    let (_dir, n) = test_machine();
    let root = tempfile::tempdir().unwrap();
    let dir = |parts: &[&str]| {
        let mut d = root.path().to_path_buf();
        for p in parts {
            d = d.join(p);
        }
        std::fs::create_dir_all(&d).unwrap();
        d.to_string_lossy().into_owned()
    };
    let add = |id: &str, path: String| {
        let n = n.clone();
        let id = id.to_string();
        async move {
            n.exec_admin(&AdminCommand {
                command: Some(Command::AddProject(Box::new(AddProject {
                    project_id: id,
                    path,
                    workspace: EnumValue::from(Workspace::WORKSPACE_IN_PLACE),
                    ..Default::default()
                }))),
                ..Default::default()
            })
            .await
        }
    };
    let name = |id: &str| n.st.project(id).unwrap().unwrap().name;
    add("project", dir(&["报表"])).await.unwrap();
    add("project-2", dir(&["备份", "报表"])).await.unwrap();
    assert_eq!((name("project"), name("project-2")), ("报表".into(), "报表-2".into()));
    add("project", dir(&["报表"])).await.unwrap();
    assert_eq!(name("project"), "报表", "added again");

    // One folder is one project (工单 #297): another id for the same folder joins it.
    let msg = add("dup", dir(&["报表"])).await.unwrap();
    assert_eq!(folder_is_project(&msg).as_deref(), Some("project"), "{msg}");
    assert!(n.st.project("dup").unwrap().is_none());

    // The projects as an older machine kept them: placeholders, and one the owner named.
    for (id, path) in [
        ("project-5", r"D:\资料".to_string()),
        ("project-6", dir(&["合同"])),
        ("project-7", dir(&["报价"])),
        ("project-8", dir(&["app"])),
    ] {
        n.st.put_project(&Project { id: id.into(), path, ..Default::default() }).unwrap();
    }
    n.st.set_project_name("project-7", "我的报价").unwrap();
    n.st.name_by_folder().unwrap();
    for (id, want) in [("project-5", "资料"), ("project-6", "合同"), ("project-7", "我的报价"), ("project-8", "")]
    {
        assert_eq!(name(id), want, "{id}");
    }
}

#[test]
fn folder_helpers() {
    assert_eq!(folder_is_project("the folder is project app already: its agents are all").as_deref(), Some("app"));
    assert_eq!(folder_is_project("project app added (sessions work in place)"), None);
    assert_eq!(union_agents(&["claude".into()], &[]), Vec::<String>::new());
    assert_eq!(
        union_agents(&["claude".into()], &["codex".into(), "claude".into()]),
        vec!["claude".to_string(), "codex".to_string()]
    );
    let ps = vec![
        Project { id: "b".into(), path: "/srv/app".into(), created: 5, ..Default::default() },
        Project { id: "a".into(), path: "/srv/app/".into(), created: 5, ..Default::default() },
        Project { id: AIDE_BRIDGE_PROJECT.into(), path: "/srv/app".into(), created: 1, ..Default::default() },
    ];
    let keeps = folder_keeps(&ps);
    assert_eq!(keeps.get("b").map(String::as_str), Some("a"));
    assert_eq!(folder_project(&ps, "/srv/app").map(|p| p.id), Some("a".into()));
}
