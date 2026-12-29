//! workspacereq_test.go.

use std::collections::HashMap;
use std::path::Path;

use aide_proto::aide::inbox::v1::Message;
use aide_proto::aide::session::v1::WorkspaceRequest;
use buffa::MessageField;
use connectrpc::ErrorCode;

use super::*;

fn write_mark(dir: &Path, body: &str) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join(WORKSPACE_MARKER), body).unwrap();
}

fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// TestFindWorkspace.
#[test]
fn find_workspace_nearest_marker() {
    let t = tempfile::tempdir().unwrap();
    let base = t.path();
    assert_eq!(find_workspace(&s(base)), None, "no marker");
    let root = base.join("工作 区");
    let repo = root.join("repos").join("演示 仓库").join("src");
    std::fs::create_dir_all(&repo).unwrap();
    write_mark(
        &root,
        r#"{"workspace_id":"ws-1","rules_file":"rules/R.md","requests_file":"../outside.md","tools_manifest":"/abs/MANIFEST.md",
		"channel":{"coordinator":"c_coord","coordinator_name":"Coord","provisioner":"not-a-client"}}"#,
    );
    let w = find_workspace(&s(&repo)).unwrap();
    assert!(
        w.root == s(&root)
            && w.mark.id == "ws-1"
            && w.coordinator() == "c_coord"
            && w.mark.channel.as_ref().unwrap().provisioner.is_empty(),
        "found: {w:?}"
    );
    let j = |a: &str, b: &str| s(&Path::new(a).join(b));
    assert!(
        w.mark.rules_file == j("rules", "R.md")
            && w.mark.requests_file == j("_inbox", "requests.md")
            && w.mark.tools_manifest == j("_tools", "MANIFEST.md"),
        "paths stay inside the root: {:?}",
        w.mark
    );
    // The nearest marker wins; one that doesn't parse marks a workspace
    // without a channel; a coordinator that is no client means no channel.
    write_mark(&root.join("repos"), "{not json");
    let w = find_workspace(&s(&repo)).unwrap();
    assert!(
        w.root == s(&root.join("repos"))
            && w.coordinator().is_empty()
            && w.mark.rules_file == "CLAUDE-WORKSPACE-RULES.md",
        "a broken marker: {w:?}"
    );
    write_mark(&root.join("repos"), r#"{"channel":{"coordinator":"Muse"}}"#);
    assert_eq!(find_workspace(&s(&repo)).unwrap().coordinator(), "", "a coordinator by name only");
}

/// TestWorkspacePrompt.
#[test]
fn workspace_prompt_fills_the_template() {
    let t = tempfile::tempdir().unwrap();
    assert_eq!(workspace_prompt(&s(t.path())), "", "outside a managed workspace");
    let root = t.path().join("ws");
    write_mark(&root, r#"{"workspace_id":"ws-9","channel":{"coordinator":"c_coord","coordinator_name":"Coord"}}"#);
    let p = workspace_prompt(&s(&root.join("repos").join("app")));
    for want in [
        "ws-9",
        &s(&root),
        "CLAUDE-WORKSPACE-RULES.md",
        "Coord（c_coord）",
        "workspace_request",
        "workspace_confirm",
        "pending",
        "approved",
        "rejected",
        "provisioned",
        "confirmed",
        "探测类",
        "防冒充",
        "批准 ≠ 自己动手",
    ] {
        assert!(p.contains(want), "the prompt lacks {want:?}:\n{p}");
    }
    assert!(!p.contains(['{', '}']), "a placeholder left:\n{p}");
    write_mark(&root, r#"{"workspace_id":"ws-9"}"#);
    let p = workspace_prompt(&s(&root.join("repos").join("app")));
    assert!(
        p.contains(&s(&Path::new("_inbox").join("requests.md")))
            && !p.contains("workspace_request")
            && !p.contains(['{', '}']),
        "the file channel's prompt:\n{p}"
    );
}

/// TestWorkspaceTemplateNamesNoMachine: the fixed text names no drive,
/// home directory, host or address of any machine.
#[test]
fn workspace_template_names_no_machine() {
    let bad =
        regex::Regex::new(r"(?i)[a-z]:\\|/home/|/users/|\.local\b|\.lan\b|@|https?://|\d+\.\d+\.\d+\.\d+").unwrap();
    for t in [WORKSPACE_PROMPT_TEMPLATE, WORKSPACE_CHANNEL_ONLINE, WORKSPACE_CHANNEL_FILE] {
        assert!(bad.find(t).is_none(), "the template names {:?}", bad.find(t).map(|m| m.as_str()));
    }
}

/// TestCheckWorkspaceRequest.
#[test]
fn check_workspace_requests() {
    let r = |kind: &str, item: &str, purpose: &str| WorkspaceRequest {
        kind: kind.into(),
        item: item.into(),
        purpose: purpose.into(),
        ..Default::default()
    };
    for (w, want) in [
        (r("download", "x", "y"), "kind is one of"),
        (r("tool", "rg", "search"), "needs version, repo, source"),
        (r("permission", "write", "p"), "needs scope"),
        (r("system_change", "service", "p"), "needs rollback"),
        (r("info", "timezone", &"x".repeat(2001)), "too long"),
        (r("info", "timezone", "logs"), ""),
    ] {
        let got = check_workspace_request(&w);
        assert!(
            (want.is_empty()) == got.is_ok() && got.as_ref().err().is_none_or(|e| e.contains(want)),
            "{w:?}: {got:?}, want {want:?}"
        );
    }
}

/// TestWorkspaceReply.
#[test]
fn workspace_reply_checks_who_answers() {
    let mut reqs: HashMap<String, WorkspaceRequest> = HashMap::new();
    reqs.insert(
        "wr_a".into(),
        WorkspaceRequest {
            request_id: "wr_a".into(),
            kind: "tool".into(),
            item: "rg".into(),
            status: "pending".into(),
            from: "agent".into(),
            coordinator: "c_coord".into(),
            provisioner: "c_prov".into(),
            ..Default::default()
        },
    );
    let msg = |id: &str, status: &str, text: &str| Message {
        message_id: "msg_1".into(),
        text: text.into(),
        workspace_request: MessageField::some(WorkspaceRequest {
            request_id: id.into(),
            status: status.into(),
            ..Default::default()
        }),
        ..Default::default()
    };
    for (from, status, text, want) in [
        ("c_other", "approved", "ok", Some(ErrorCode::PermissionDenied)),
        ("c_prov", "approved", "ok", Some(ErrorCode::PermissionDenied)), // a provisioner only provisions
        ("c_coord", "confirmed", "ok", Some(ErrorCode::PermissionDenied)), // only the coding agent confirms
        ("c_coord", "provisioned", "ok", Some(ErrorCode::FailedPrecondition)), // not approved yet
        ("c_coord", "rejected", "  ", Some(ErrorCode::InvalidArgument)), // a rejection says why
        ("c_coord", "approved", "low risk", None),
    ] {
        let got = workspace_reply_in(&reqs, "s_1", from, "Name", &msg("wr_a", status, text));
        match want {
            None => assert!(got.is_ok(), "{from} {status}: {:?}", got.err()),
            Some(c) => assert_eq!(got.err().map(|e| e.code), Some(c), "{from} {status}"),
        }
    }
    let got = workspace_reply_in(&reqs, "s_1", "c_coord", "", &msg("wr_x", "approved", ""));
    assert_eq!(got.err().map(|e| e.code), Some(ErrorCode::NotFound), "an unknown request");
    reqs.get_mut("wr_a").unwrap().status = "approved".into();
    let (w, text) =
        workspace_reply_in(&reqs, "s_1", "c_prov", "Name", &msg("wr_a", "provisioned", "at _tools/rg, 14.1.0"))
            .unwrap();
    assert!(
        w.status == "provisioned"
            && w.from == "c_prov"
            && w.from_name == "Name"
            && w.note == "at _tools/rg, 14.1.0"
            && w.message_id == "msg_1"
            && w.item == "rg"
            && w.coordinator == "c_coord",
        "provisioned by its provisioner: {w:?}"
    );
    for want in [
        "[Aide]",
        "wr_a",
        "「已就位」(provisioned)",
        "Aide 已核验批复者身份",
        "workspace_confirm",
        "at _tools/rg, 14.1.0",
    ] {
        assert!(text.contains(want), "what the agent is told lacks {want:?}: {text}");
    }
    assert_eq!(reqs["wr_a"].status, "approved", "a checked reply changes nothing until it is delivered");
}
