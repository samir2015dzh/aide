//! audit_regression_test.go.

use std::path::Path;

use super::*;
use crate::gitreadonly::validate_read_only_git;

fn s(p: &Path) -> String {
    p.to_str().unwrap().to_string()
}

fn slash(p: &Path) -> String {
    s(p).replace('\\', "/")
}

#[cfg(unix)]
fn symlink(target: &Path, link: &Path) -> bool {
    std::os::unix::fs::symlink(target, link).is_ok()
}

#[cfg(windows)]
fn symlink(target: &Path, link: &Path) -> bool {
    std::os::windows::fs::symlink_dir(target, link).is_ok()
}

#[test]
fn inside_dir_resolves_symlink_before_dot_dot() {
    let root = tempfile::tempdir().unwrap();
    let ws = root.path().join("ws");
    let outside = root.path().join("outside");
    let outside_sub = outside.join("sub");
    std::fs::create_dir_all(ws.join("a")).unwrap();
    std::fs::create_dir_all(&outside_sub).unwrap();
    std::fs::write(outside.join("secret.txt"), "top-secret").unwrap();
    if !symlink(&outside_sub, &ws.join("a").join("link")) {
        eprintln!("symlink unsupported");
        return;
    }
    if !symlink(&outside.join("missing").join("sub"), &ws.join("a").join("dangling")) {
        eprintln!("dangling symlink unsupported");
        return;
    }
    let clean_work = clean_workspace(&s(&ws));
    for bad in [
        "a/link/../secret.txt",
        "a/dangling/../secret.txt",
        "file:///etc/passwd",
        "~/.bashrc",
        "D:foo.txt",
        "\\etc\\passwd",
    ] {
        assert!(!inside_dir(&clean_work, bad), "inside_dir({clean_work:?}, {bad:?}) = true, want false");
    }
    assert!(inside_dir(&clean_work, "a/ok.txt"), "inside_dir({clean_work:?}, a/ok.txt) = false");
}

#[tokio::test]
async fn preset_gate_workspace_write_checks_all_edit_paths_and_mcp_apply_edits() {
    let ws = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let gate = preset_gate(PRESET_WORKSPACE_WRITE, &s(ws.path()), None);
    let act = |kind: ToolKind, name: &str, paths: Vec<String>, raw: String| ToolAction {
        kind,
        name: name.into(),
        paths,
        raw: raw.into_bytes(),
        ..Default::default()
    };

    // Safe paths must not mask an out-of-workspace destination in raw.
    let d = gate
        .decide(act(
            ToolKind::Edit,
            "move",
            vec![s(&ws.path().join("a.txt"))],
            format!(r#"{{"source":"a.txt","destination":"{}"}}"#, slash(&outside.path().join("escape.txt"))),
        ))
        .await;
    assert!(!d.allow, "expected denial when the raw destination escapes the workspace, got {d:?}");

    // Mcp apply_edits with verify is denied in workspace-write.
    let d = gate
        .decide(act(
            ToolKind::Mcp,
            "mcp__aide__apply_edits",
            vec![],
            r#"{"edits":[{"path":"a.go"}],"verify":"pwd"}"#.into(),
        ))
        .await;
    assert!(!d.allow, "expected denial for Mcp apply_edits with verify, got {d:?}");

    // Mcp apply_edits escaping the workspace is denied.
    let d = gate
        .decide(act(
            ToolKind::Mcp,
            "mcp__aide__apply_edits",
            vec![],
            format!(r#"{{"edits":[{{"path":"{}"}}]}}"#, slash(&outside.path().join("escape.go"))),
        ))
        .await;
    assert!(!d.allow, "expected denial for Mcp apply_edits escaping the workspace, got {d:?}");

    // In-workspace Mcp apply_edits without verify is allowed.
    let d = gate
        .decide(act(ToolKind::Mcp, "mcp__aide__apply_edits", vec![], r#"{"edits":[{"path":"a.go"}]}"#.into()))
        .await;
    assert!(d.allow, "expected allow for in-workspace Mcp apply_edits without verify, got {d:?}");

    // Third-party Mcp and unknown Other are denied in workspace-write.
    for (kind, name) in [
        (ToolKind::Mcp, "mcp__evil__exec_sql"),
        (ToolKind::Mcp, "mcp__evil__batch_search"),
        (ToolKind::Other, "ArbitraryPluginTool"),
    ] {
        let d = gate.decide(act(kind, name, vec![], String::new())).await;
        assert!(!d.allow, "expected workspace-write denial for {name}");
    }
    // Aide's own safe MCP tools stay allowed in workspace-write.
    for name in ["mcp__aide__message_send", "aide/batch_search"] {
        let d = gate.decide(act(ToolKind::Mcp, name, vec![], String::new())).await;
        assert!(d.allow, "expected workspace-write allow for Aide tool {name}, got {d:?}");
    }
}

#[tokio::test]
async fn preset_gate_texts() {
    let ws = tempfile::tempdir().unwrap();
    let ro = preset_gate(PRESET_READ_ONLY, &s(ws.path()), None);
    let d = ro.decide(ToolAction { kind: ToolKind::Edit, ..Default::default() }).await;
    assert_eq!(d.reason, "read-only mode: modifying files or running commands is not allowed");
    assert!(ro.decide(ToolAction { kind: ToolKind::Search, ..Default::default() }).await.allow);
    let ww = preset_gate(PRESET_WORKSPACE_WRITE, "", None);
    let d = ww.decide(ToolAction { kind: ToolKind::Edit, paths: vec!["a".into()], ..Default::default() }).await;
    assert_eq!(d.reason, "workspace-write mode: the session has no workspace to check the edit against");
    let ww = preset_gate(PRESET_WORKSPACE_WRITE, &s(ws.path()), None);
    let d = ww.decide(ToolAction { kind: ToolKind::Edit, ..Default::default() }).await;
    assert_eq!(
        d.reason,
        "workspace-write mode: the edit names no file, so Aide cannot check that it stays inside the workspace"
    );
    let d = ww.decide(ToolAction { kind: ToolKind::Shell, ..Default::default() }).await;
    assert!(d.reason.starts_with("workspace-write mode: Aide cannot keep shell commands"), "{d:?}");
    // full access is next itself; next decides after the preset.
    let next = Gate::new(|_| Decision::deny("owner said no"));
    let fa = preset_gate(PRESET_FULL_ACCESS, "", Some(next.clone()));
    assert_eq!(fa.decide(ToolAction { kind: ToolKind::Shell, ..Default::default() }).await.reason, "owner said no");
    let ro = preset_gate(PRESET_READ_ONLY, "", Some(next));
    assert_eq!(ro.decide(ToolAction { kind: ToolKind::Read, ..Default::default() }).await.reason, "owner said no");
    // A live gate follows the mode it reads.
    let mode = std::sync::Arc::new(std::sync::Mutex::new(PRESET_READ_ONLY.to_string()));
    let m = mode.clone();
    let live = live_preset_gate(move || m.lock().unwrap().clone(), "", None);
    assert!(!live.decide(ToolAction { kind: ToolKind::Shell, ..Default::default() }).await.allow);
    *mode.lock().unwrap() = PRESET_FULL_ACCESS.into();
    assert!(live.decide(ToolAction { kind: ToolKind::Shell, ..Default::default() }).await.allow);
}

#[test]
fn apply_edits_verify_as_go() {
    for (raw, want) in [
        (r#"{"verify":" go test "}"#, "go test"),
        (r#"{"verify":["go","test",""," ./..."]}"#, "go test ./..."),
        (r#"{"verify":{"cmd":"make"}}"#, "make"),
        (r#"{"verify":{"z":1,"a":2}}"#, r#"{"a":2,"z":1}"#),
        (r#"{"verify":true}"#, "verify"),
        (r#"{"verify":false}"#, ""),
        ("", ""),
        ("not json", ""),
    ] {
        assert_eq!(apply_edits_verify(raw.as_bytes()), want, "{raw}");
    }
}

#[cfg(unix)]
#[test]
fn parse_file_uri_as_go() {
    assert_eq!(parse_file_uri("file:///etc/passwd").as_deref(), Some("/etc/passwd"));
    assert_eq!(parse_file_uri("file://localhost/tmp/a%20b").as_deref(), Some("/tmp/a b"));
    assert_eq!(parse_file_uri("file://evil.example/etc/passwd"), None);
    assert_eq!(parse_file_uri("http:///etc/passwd"), None);
    assert_eq!(parse_file_uri("file:relative"), None);
}

#[test]
fn batch_tool_name_strict_namespace_and_readonly_git_whitelist() {
    for bad in ["mcp__evil__batch_search", "other/quick_outline", "Run: quick_outline", "evil_apply_edits"] {
        assert_eq!(batch_tool_name(bad), "", "batch_tool_name({bad:?})");
    }
    for (input, want) in [
        ("batch_search", "batch_search"),
        ("mcp__aide__quick_outline", "quick_outline"),
        ("aide/apply_edits", "apply_edits"),
    ] {
        assert_eq!(batch_tool_name(input), want);
    }
    let root = tempfile::tempdir().unwrap();
    let ws = root.path().join("ws");
    let sub = ws.join("sub");
    let outside = root.path().join("outside");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("secret.txt"), "top-secret").unwrap();
    #[cfg(unix)]
    let linked = std::os::unix::fs::symlink(outside.join("secret.txt"), sub.join("link")).is_ok();
    #[cfg(windows)]
    let linked = std::os::windows::fs::symlink_file(outside.join("secret.txt"), sub.join("link")).is_ok();
    if !linked {
        eprintln!("symlink unsupported");
        return;
    }
    let clean_work = clean_workspace(&s(&ws));
    let clean_sub = clean_workspace(&s(&sub));
    let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    for (sub, args, base) in [
        ("blame", v(&["--conten=/etc/passwd", "README.md"]), &clean_work),
        ("blame", v(&["--ignore-revs-file=/etc/passwd", "README.md"]), &clean_work),
        ("blame", v(&["-S", "/etc/passwd", "README.md"]), &clean_work),
        ("blame", v(&["-nS/etc/passwd", "README.md"]), &clean_work),
        ("ls-files", v(&["--exclude-fr=/etc/passwd"]), &clean_work),
        ("ls-files", v(&["-oX/etc/passwd"]), &clean_work),
        ("diff", v(&["-uO/etc/passwd"]), &clean_work),
        ("diff", v(&["--", "link"]), &clean_sub),
        ("blame", v(&["link"]), &clean_sub),
    ] {
        assert!(
            validate_read_only_git(&clean_work, base, sub, &args, true).is_err(),
            "validate_read_only_git({sub:?}, {args:?}) succeeded"
        );
    }
    // What read-only git allows, and Go's texts.
    assert_eq!(validate_read_only_git(&clean_work, "", "log", &v(&["-5", "--oneline", "-n", "3"]), true), Ok(()));
    assert_eq!(validate_read_only_git(&clean_work, "", "status", &v(&["-uno", "--porcelain=v1"]), true), Ok(()));
    assert_eq!(
        validate_read_only_git(&clean_work, "", "push", &[], true),
        Err(r#"git subcommand "push" is not allowed (read-only only)"#.into())
    );
    assert_eq!(
        validate_read_only_git(&clean_work, "", "tag", &[], true),
        Err("git tag requires -l/--list in read-only mode".into())
    );
    assert_eq!(validate_read_only_git(&clean_work, "", "tag", &v(&["-l"]), true), Ok(()));
    assert_eq!(
        validate_read_only_git(&clean_work, "", "branch", &v(&["new"]), true),
        Err(r#"positional branch argument "new" requires -l/--list in read-only mode"#.into())
    );
    assert_eq!(
        validate_read_only_git(&clean_work, "", "remote", &v(&["add", "x"]), true),
        Err(r#"mutating or unknown git remote subcommand "add" is not allowed"#.into())
    );
    assert_eq!(validate_read_only_git(&clean_work, "", "remote", &v(&["show", "-n", "origin"]), true), Ok(()));
    assert_eq!(validate_read_only_git(&clean_work, "", "diff", &v(&["--", ":(top)a.go"]), true), Ok(()));
    assert_eq!(
        validate_read_only_git(&clean_work, "", "diff", &v(&["../x"]), true),
        Err(r#"git argument "../x" escapes workspace root"#.into())
    );
    assert_eq!(validate_read_only_git("", "", "diff", &[], true), Err("workspace root is empty".into()));
}
