//! claudecontinue_test.go.

use std::time::{SystemTime, UNIX_EPOCH};

use super::*;
use crate::agysessions::TEST_ENV;
use crate::sessions::Limits;
use crate::sessions::tests_m16::{Recorder, harness_with, wait_for};

/// `claudeAppSession`: what the Claude desktop app and Claude Code keep of
/// a session they had without Aide: the app's record and the transcript.
/// app_data is %APPDATA% (where the app keeps them on Windows; read on
/// every system, as the Claude provider's own tests do).
fn claude_app_session(app_data: &Path, config: &Path, id: &str, cli_id: &str, cwd: &str) {
    let dir = app_data.join("Claude/claude-code-sessions/acct/org");
    std::fs::create_dir_all(&dir).unwrap();
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64;
    let rec = serde_json::json!({"sessionId": id, "cliSessionId": cli_id, "title": "Rust 迁移难点", "cwd": cwd,
        "createdAt": now, "lastActivityAt": now});
    std::fs::write(dir.join(format!("{id}.json")), rec.to_string()).unwrap();
    let tdir = config.join("projects/-x");
    std::fs::create_dir_all(&tdir).unwrap();
    let line = serde_json::json!({"type": "user", "sessionId": cli_id, "timestamp": jiff::Timestamp::now().to_string(),
        "message": {"role": "user", "content": "看看迁移"}});
    std::fs::write(tdir.join(format!("{cli_id}.jsonl")), format!("{line}\n")).unwrap();
}

fn go_on(id: &str, prompt: &str) -> mv1::ContinueClaudeSessionRequest {
    mv1::ContinueClaudeSessionRequest { session_id: id.into(), prompt: prompt.into(), ..Default::default() }
}

/// TestContinueClaudeSession (工单 #181): a Claude Code session of the
/// app's, in a worktree of a project's repository, goes on in Aide: a
/// session of Aide's that resumes Claude Code's own id in that worktree,
/// the owner's message its turn; it stays in the app's list saying so, and
/// going on with it again is that session. A folder no project holds, or
/// gone, is said so, with the folder.
#[tokio::test]
async fn continue_claude_session() {
    let claude = Arc::new(Recorder::default());
    let h = harness_with(Limits::default_limits(), vec![("claude", claude.clone())]);
    let tmp = tempfile::tempdir().unwrap();
    // As canonical names it: macOS' temporary folder is a link.
    let tmp_path = aide_base::paths::real(tmp.path()).unwrap();
    let (app_data, config) = (tmp_path.join("appdata"), tmp_path.join("config"));
    TEST_ENV.lock().unwrap().push((
        h.n.sessions.data_dir.clone(),
        vec![
            format!("HOME={}", tmp_path.join("home").display()),
            format!("USERPROFILE={}", tmp_path.join("home").display()),
            format!("APPDATA={}", app_data.display()),
            format!("LOCALAPPDATA={}", tmp_path.join("local").display()),
            format!("CLAUDE_CONFIG_DIR={}", config.display()),
        ],
    ));
    let proj = h.n.st.project("demo").unwrap().unwrap();
    let wt = tmp_path.join("wt").to_string_lossy().into_owned();
    let out = std::process::Command::new("git")
        .args(["-C", &proj.path, "worktree", "add", "-q", "-b", "rust", &wt])
        .output()
        .unwrap();
    assert!(out.status.success(), "worktree: {}", String::from_utf8_lossy(&out.stderr));
    claude_app_session(&app_data, &config, "local_rust", "cli-rust", &wt);
    let owner = Principal::owner();

    let req = mv1::ContinueClaudeSessionRequest { idempotency_key: "k1".into(), ..go_on("local_rust", "say go on") };
    let s = h.n.continue_claude_session(&owner, &req).await.unwrap();
    assert!(s.project_id == "demo" && s.agent == "claude" && s.title == "Rust 迁移难点", "session: {s:?}");
    wait_for("session idle", || {
        h.n.sessions.get(&owner, &s.session_id).is_ok_and(|g| g.status == sv1::SessionStatus::SESSION_STATUS_IDLE)
    })
    .await;
    let spec = claude.spec(0);
    assert!(
        spec.resume_ref == "cli-rust" && spec.new_ref.is_empty() && spec.work_dir == wt,
        "started with: resume {:?} new {:?} in {:?}",
        spec.resume_ref,
        spec.new_ref,
        spec.work_dir
    );
    // Still listed — its earlier conversation is only there — saying the
    // session it goes on in; going on again is that one.
    let list = h.n.claude_sessions().unwrap();
    let listed = list.sessions.iter().find(|c| c.session_id == "local_rust").expect("still listed");
    assert_eq!(listed.continued_in, s.session_id);
    let again = h.n.continue_claude_session(&owner, &go_on("local_rust", "say twice")).await.unwrap();
    assert_eq!((again.session_id, claude.count()), (s.session_id.clone(), 1), "again");
    // It is read with its conversation.
    let read = mv1::ReadClaudeSessionRequest { session_id: "local_rust".into(), ..Default::default() };
    let read = h.n.read_claude_session(&read).unwrap();
    assert!(read.events.len() == 1 && read.session.continued_in == s.session_id, "{read:?}");

    // A folder no project holds: said so, with the folder.
    let lone = tmp_path.join("lone").to_string_lossy().into_owned();
    std::fs::create_dir_all(&lone).unwrap();
    claude_app_session(&app_data, &config, "local_lone", "cli-lone", &lone);
    let e = h.n.continue_claude_session(&owner, &go_on("local_lone", "hi")).await.unwrap_err();
    let text = crate::text(&e);
    assert!(
        e.code == ErrorCode::FailedPrecondition
            && text.contains(&lone)
            && text.contains("add that folder as a project"),
        "no project: {text}"
    );
    // A folder that is gone.
    let gone = tmp_path.join("gone").to_string_lossy().into_owned();
    claude_app_session(&app_data, &config, "local_gone", "cli-gone", &gone);
    let e = h.n.continue_claude_session(&owner, &go_on("local_gone", "hi")).await.unwrap_err();
    assert!(crate::text(&e).contains("no longer here"), "gone: {}", crate::text(&e));
    // Owner only.
    let e = h.n.rpc_continue_claude_session(h.p.clone(), go_on("local_lone", "hi")).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::PermissionDenied, "a client");
}
