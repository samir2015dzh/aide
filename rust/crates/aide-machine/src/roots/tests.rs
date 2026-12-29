//! roots_test.go.

use std::path::Path;

use aide_identity::pb::__buffa::oneof::admin_command::Command;
use aide_identity::pb::{AddProject, AdminCommand, SetWorkspaceRoots};
use buffa::EnumValue;
use connectrpc::ErrorCode;

use super::*;
use crate::machine::test_machine;

fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// TestInRoot.
#[test]
fn in_roots() {
    let sep = MAIN_SEPARATOR.to_string();
    let root = go_join(&format!("{sep}srv"), "code");
    for (path, want) in [
        (root.clone(), true),
        (go_join(&root, "app"), true),
        (root.clone() + "x", false), // a sibling sharing the name's start
        (aide_base::paths::clean(&format!("{root}{sep}..")), false),
        (sep.clone(), false),
    ] {
        assert_eq!(in_root(&root, &path), want, "in_root({root:?}, {path:?})");
    }
    assert!(in_root(&sep, &go_join(&sep, "x")), "everything is under the top folder");
    if cfg!(windows) {
        assert!(in_root(r"C:\Code", r"c:\code\app") && !in_root(r"C:\Code", r"D:\Code"));
    }
}

/// TestCheckRoots: check_roots lets in what is inside a root, by its real path: neither
/// ".." nor a link leads out, and no roots is anywhere.
#[test]
fn check_roots_by_real_path() {
    let base = tempfile::tempdir().unwrap();
    let root = base.path().join("root");
    let out = base.path().join("out");
    std::fs::create_dir_all(root.join("app")).unwrap();
    std::fs::create_dir_all(&out).unwrap();
    let real = real_dir(&s(&root)).unwrap();
    let roots = vec![real.clone()];
    for p in [s(&out), s(base.path()), s(&root.join("app")), aide_base::paths::clean(&s(&root.join("..").join("out")))]
    {
        assert!(check_roots(&[], &p).is_ok(), "no roots, {p}");
    }
    for p in [s(&root), s(&root.join("app"))] {
        assert!(check_roots(&roots, &p).is_ok(), "{p}");
    }
    for p in [
        s(&out),
        s(base.path()),
        aide_base::paths::clean(&s(&root.join("app").join("..").join("..").join("out"))),
        s(&root.join("nowhere")),
    ] {
        let e = check_roots(&roots, &p).unwrap_err();
        assert!(
            e.code == ErrorCode::PermissionDenied && is_outside_roots(&e) && crate::text(&e).contains(&real),
            "{p}: {e:?}"
        );
    }
    assert!(!is_outside_roots(&connectrpc::ConnectError::new(ErrorCode::PermissionDenied, "permission denied")));
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&out, root.join("escape")).unwrap();
        assert!(
            is_outside_roots(&check_roots(&roots, &s(&root.join("escape"))).unwrap_err()),
            "a link out of the root"
        );
        std::os::unix::fs::symlink(root.join("app"), out.join("in")).unwrap();
        assert!(check_roots(&roots, &s(&out.join("in"))).is_ok(), "a link into the root");
    }
}

/// TestWorkspaceRoots: the roots fence what the owner's devices browse and
/// make projects of; projects added before stay, named.
#[tokio::test]
async fn workspace_roots() {
    let home = tempfile::tempdir().unwrap();
    let code = home.path().join("code");
    let other = home.path().join("other");
    std::fs::create_dir_all(code.join("app").join(".git")).unwrap();
    std::fs::create_dir_all(other.join(".git")).unwrap();
    let home_dir = s(home.path());
    let folders = |n: &Machine, p: &str| crate::setup::list_folders_in(&home_dir, &n.workspace_roots(), p, false);
    let repos = |n: &Machine| crate::setup::find_repos_in(&home_dir, &n.workspace_roots());
    let (_dir, n) = test_machine();
    let add = |id: &str, path: String| {
        let n = n.clone();
        let id = id.to_string();
        async move {
            n.exec_admin(&AdminCommand {
                command: Some(Command::AddProject(Box::new(AddProject {
                    project_id: id,
                    path,
                    workspace: EnumValue::from(aide_identity::pb::Workspace::WORKSPACE_IN_PLACE),
                    ..Default::default()
                }))),
                ..Default::default()
            })
            .await
        }
    };
    let set_roots = |roots: Vec<String>| {
        let n = n.clone();
        async move {
            n.exec_admin(&AdminCommand {
                command: Some(Command::SetWorkspaceRoots(Box::new(SetWorkspaceRoots { roots, ..Default::default() }))),
                ..Default::default()
            })
            .await
        }
    };
    // None set: anywhere, as before.
    assert!(n.workspace_roots().is_empty());
    add("old", s(&other)).await.unwrap();
    folders(&n, &s(&other)).unwrap();
    assert_eq!(repos(&n).len(), 2, "repositories without roots");

    let e = set_roots(vec![s(&home.path().join("nowhere"))]).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::InvalidArgument);
    let e = set_roots(vec!["relative/path".into()]).await.unwrap_err();
    assert!(crate::text(&e).contains("is not a full path"), "{e:?}");
    let msg = set_roots(vec![s(&code), s(&code)]).await.unwrap();
    let real_code = real_dir(&s(&code)).unwrap();
    assert_eq!(n.workspace_roots(), vec![real_code.clone()]);
    assert!(msg.contains("old ("), "{msg}");
    let out = n.projects_outside_roots();
    assert!(out.len() == 1 && out[0].starts_with("old ("), "{out:?}");
    assert_eq!(n.st.projects().unwrap().len(), 1, "the project from before stays");

    let found: Vec<String> = repos(&n).into_iter().map(|r| r.path).collect();
    assert_eq!(found, [format!("~{MAIN_SEPARATOR}code{MAIN_SEPARATOR}app")], "repositories in the roots");
    for p in [&*s(&other), "~"] {
        assert!(is_outside_roots(&folders(&n, p).unwrap_err()), "listing {p}, outside");
    }
    let first = folders(&n, "").unwrap();
    assert!(
        first.full_path == real_code && first.folders.len() == 1 && first.folders[0].name == "app",
        "the first place to list is the first root: {first:?}"
    );
    add("new", s(&code.join("app"))).await.unwrap();
    for p in [s(&other), s(&code.join("app").join("..").join("..").join("other"))] {
        let e = add("bad", p.clone()).await.unwrap_err();
        assert!(is_outside_roots(&e), "a project at {p}: {e:?}");
    }

    let msg = set_roots(vec![]).await.unwrap();
    assert!(n.workspace_roots().is_empty() && msg.contains("cleared"), "{msg}");
    add("bad", s(&other)).await.unwrap();
}

#[test]
fn error_info_round_trip() {
    let d = error_info(OUTSIDE_ROOTS_REASON, "aide");
    let e = connectrpc::ConnectError::new(ErrorCode::PermissionDenied, "x").with_detail(d);
    assert!(is_outside_roots(&e));
    let other =
        connectrpc::ConnectError::new(ErrorCode::PermissionDenied, "x").with_detail(error_info("OTHER", "aide"));
    assert!(!is_outside_roots(&other));
}

/// TestExecInRoots: a command starts only inside the roots, and a refused
/// one is in the ops log.
#[tokio::test]
async fn exec_in_roots() {
    use aide_proto::aide::machine::v1::{ExecOutcome, ExecRequest};
    let (_dir, n) = test_machine();
    let (root, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let c = SetWorkspaceRoots { roots: vec![s(root.path())], ..Default::default() };
    n.exec_admin(&AdminCommand { command: Some(Command::SetWorkspaceRoots(Box::new(c))), ..Default::default() })
        .await
        .unwrap();
    let g = aide_identity::pb::Grant { machine_exec: true, ..Default::default() };
    let bot = crate::sessions::Principal::client("c_bot", g);
    let run = async |dir: &Path| {
        let req = ExecRequest { command: "exit 0".into(), workdir: s(dir), ..Default::default() };
        n.exec(Some(&bot), &req).await
    };
    run(root.path()).await.unwrap();
    assert!(is_outside_roots(&run(out.path()).await.unwrap_err()));
    let r = n.exec_log().unwrap().records.remove(0);
    assert!(
        r.outcome == ExecOutcome::EXEC_OUTCOME_REFUSED
            && r.reason.contains("workspace roots")
            && r.workdir == s(out.path()),
        "logged: {r:?}"
    );
}
