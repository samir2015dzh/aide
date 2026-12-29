//! ZCode's Go tests (zcode_test.go), each with a shell script playing
//! ZCode's app server, and what the Rust port adds: the requests it is
//! sent, a resume, its sign-in, an exit mid-turn.
#![cfg(all(unix, feature = "zcode"))]

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use aide_proto::aide::session::v1::FailureKind;
use aide_provider::conformance::TempDir;
use aide_provider::zcode::Provider;
use aide_provider::{Check, Event, EventKind, Events, Failure, Info, Input, Provider as _, Session, StartSpec};

fn write_exe(path: &Path, script: &str) -> String {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(path, script).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path.to_string_lossy().into_owned()
}

/// Starts p, again while the script just written is busy (a fork elsewhere
/// in this process holds it open for a moment).
async fn start(p: &Provider, spec: StartSpec) -> (Arc<dyn Session>, Events) {
    for _ in 0..40 {
        match p.start(spec.clone()).await {
            Ok(st) => return (st.session, st.events),
            Err(e) if e.to_string().contains("text file busy") => tokio::time::sleep(Duration::from_millis(50)).await,
            Err(e) => panic!("start: {e}"),
        }
    }
    panic!("start: text file busy");
}

async fn discover(p: &Provider) -> Info {
    for _ in 0..40 {
        let info = p.discover(Check::default()).await;
        if !info.detail.contains("text file busy") {
            return info;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("discover: text file busy");
}

/// The events up to and with the first TurnCompleted (all of them if the
/// session ends first).
async fn turn(events: &mut Events) -> Vec<Event> {
    let mut out = Vec::new();
    while let Some(e) = tokio::time::timeout(Duration::from_secs(10), events.recv()).await.expect("timed out") {
        let done = e.kind == EventKind::TurnCompleted;
        out.push(e);
        if done {
            break;
        }
    }
    out
}

const FAKE_ZCODE: &str = r#"#!/bin/sh
if [ "$1" = "--version" ]; then
  echo "zcode 0.4.0"
  exit 0
fi
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*)
      echo '{"jsonrpc":"2.0","id":1,"result":{"capabilities":{}}}'
      ;;
    *'"method":"thread/start"'*)
      echo '{"jsonrpc":"2.0","id":2,"result":{"thread":{"id":"zth_99"}}}'
      ;;
    *'"method":"turn/start"'*)
      echo '{"jsonrpc":"2.0","id":3,"result":{"turn":{"id":"zt_1"}}}'
      echo '{"jsonrpc":"2.0","method":"item/agentMessage/delta","params":{"delta":"hello from zcode"}}'
      echo '{"jsonrpc":"2.0","method":"turn/completed","params":{"turn":{"id":"zt_1","status":"completed"}}}'
      ;;
  esac
done
"#;

/// `TestZCodeDiscoverStartStandbyAndTurn`.
#[tokio::test]
async fn discover_start_and_turn() {
    let d = TempDir::new();
    let p = Provider { binary: write_exe(&d.path().join("zcode"), FAKE_ZCODE), home: d.str(), ..Default::default() };
    let info = discover(&p).await;
    let caps = info.capabilities.clone().unwrap();
    assert!(info.available && caps.restart && !caps.switch_model_in_session, "{info:?}");
    // No sign-in of its own in this home: unconfirmed, not signed out.
    if std::env::var("ZCODE_PERSONAL_PROVIDER_CONFIG_FILE").is_err() {
        assert!(!info.logged_in && info.login_unconfirmed, "{info:?}");
    }
    let work = TempDir::new();
    let (s, mut events) =
        start(&p, StartSpec { work_dir: work.str(), prompt: "hello".into(), ..Default::default() }).await;
    let evs = turn(&mut events).await;
    let r#ref = evs.iter().rev().find(|e| !e.r#ref.is_empty()).map(|e| e.r#ref.clone()).unwrap_or_default();
    let text: String = evs.iter().map(|e| e.text.as_str()).collect();
    assert!(evs.last().is_some_and(|e| e.kind == EventKind::TurnCompleted), "{evs:?}");
    assert_eq!(r#ref, "zth_99");
    assert!(text.contains("hello from zcode"), "{text:?}");
    s.close().await.unwrap();
}

/// `TestZcodeDiscoverUsesSearchPath` (工单 #297 条目 11).
#[tokio::test]
async fn discover_uses_search_path() {
    let d = TempDir::new();
    write_exe(&d.path().join("fakenode297"), "#!/bin/sh\nexec /bin/sh \"$@\"\n");
    let bin = write_exe(&d.path().join("zcode"), "#!/usr/bin/env fakenode297\necho \"zcode 9.9.9\"\n");
    let path = format!("{}:{}", d.str(), std::env::var("PATH").unwrap_or_default());
    let info = discover(&Provider { binary: bin, path_env: path, ..Default::default() }).await;
    assert!(info.available && info.version.contains("9.9.9"), "{info:?}");
}

/// `TestZCodeAnswersServerRequestsAndReadsErrorObject`: ZCode is started
/// with no approvals asked (as Codex is); a request it sends anyway is
/// answered, never left waiting, and a failed turn's error object reads as
/// its message (工单 #297 条目 6).
#[tokio::test]
async fn answers_server_requests_and_reads_error_object() {
    let d = TempDir::new();
    let bin = write_exe(
        &d.path().join("zcode"),
        r#"#!/bin/sh
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*)
      echo '{"jsonrpc":"2.0","id":1,"result":{}}'
      ;;
    *'"thread/start"'*'"approvalPolicy":"never"'*'"sandbox":"danger-full-access"'*)
      echo '{"jsonrpc":"2.0","id":2,"result":{"thread":{"id":"zth_1"}}}'
      ;;
    *'"thread/start"'*)
      echo '{"jsonrpc":"2.0","id":2,"error":{"code":1,"message":"no approval policy"}}'
      ;;
    *'"method":"turn/start"'*)
      echo '{"jsonrpc":"2.0","id":3,"result":{"turn":{"id":"zt_1"}}}'
      echo '{"jsonrpc":"2.0","id":"srv-7","method":"item/commandExecution/requestApproval","params":{"command":"rm -rf x"}}'
      ;;
    *'"id":"srv-7"'*'"decision":"decline"'*)
      echo '{"jsonrpc":"2.0","method":"turn/completed","params":{"turn":{"id":"zt_1","status":"failed","error":{"message":"command was declined"}}}}'
      ;;
  esac
done
"#,
    );
    let work = TempDir::new();
    let (s, mut events) = start(
        &Provider::with_binary(bin),
        StartSpec { work_dir: work.str(), prompt: "delete x".into(), ..Default::default() },
    )
    .await;
    let done = tokio::time::timeout(Duration::from_secs(5), turn(&mut events))
        .await
        .expect("turn stuck: the approval request was never answered")
        .pop()
        .unwrap();
    assert_eq!(done.kind, EventKind::TurnCompleted, "events ended before the turn did");
    assert!(done.is_error && done.text == "command was declined", "{done:?}");
    s.close().await.unwrap();
}

/// What it is sent, in order: initialize, thread/resume (no approvals),
/// turn/start with the model, a request for user input declined as an
/// action, turn/interrupt; the reply is the last agent message.
#[tokio::test]
async fn requests_sent_and_resume() {
    let d = TempDir::new();
    let log = d.path().join("in.log");
    let bin = write_exe(
        &d.path().join("zcode"),
        &format!(
            r#"#!/bin/sh
while IFS= read -r line; do
  printf '%s\n' "$line" >> '{log}'
  case "$line" in
    *'"method":"initialize"'*) echo '{{"jsonrpc":"2.0","id":1,"result":{{}}}}' ;;
    *'"method":"thread/resume"'*) echo '{{"jsonrpc":"2.0","id":2,"result":{{}}}}' ;;
    *'"method":"turn/start"'*)
      echo '{{"jsonrpc":"2.0","id":3,"result":{{}}}}'
      echo '{{"jsonrpc":"2.0","id":9,"method":"item/tool/requestUserInput","params":{{}}}}'
      echo '{{"jsonrpc":"2.0","method":"item/started","params":{{"item":{{"type":"mcpToolCall","id":"c1","tool":"search"}}}}}}'
      echo '{{"jsonrpc":"2.0","method":"item/started","params":{{"item":{{"type":"reasoning","id":"r1"}}}}}}'
      echo '{{"jsonrpc":"2.0","method":"agent/delta","params":{{"delta":"draft"}}}}'
      echo '{{"jsonrpc":"2.0","method":"item/completed","params":{{"item":{{"type":"agentMessage","text":"final text"}}}}}}'
      echo '{{"jsonrpc":"2.0","method":"turn/completed","params":{{"status":"completed"}}}}'
      ;;
    *'"method":"turn/interrupt"'*) echo '{{"jsonrpc":"2.0","id":4,"error":{{"code":-1,"message":"no turn"}}}}' ;;
  esac
done
"#,
            log = log.display()
        ),
    );
    let work = TempDir::new();
    let p = Provider::with_binary(bin);
    let (s, mut events) = start(
        &p,
        StartSpec {
            work_dir: work.str(),
            resume_ref: "zth_old".into(),
            model: "glm-4.6".into(),
            prompt: "go".into(),
            ..Default::default()
        },
    )
    .await;
    let evs = turn(&mut events).await;
    assert_eq!((evs[0].kind, evs[0].r#ref.as_str(), evs[0].model.as_str()), (EventKind::Ref, "zth_old", "glm-4.6"));
    let tools: Vec<&Event> = evs.iter().filter(|e| e.kind == EventKind::ToolCall).collect();
    assert_eq!(tools.len(), 1);
    assert_eq!((tools[0].call_id.as_str(), tools[0].tool_name.as_str()), ("c1", "search"));
    let msgs: Vec<&str> = evs.iter().filter(|e| e.kind == EventKind::AgentMessage).map(|e| e.text.as_str()).collect();
    assert_eq!(msgs, ["final text"]);
    assert_eq!(evs.last().unwrap().text, "final text");
    assert_eq!(s.interrupt().await.unwrap_err().to_string(), "no turn");
    s.close().await.unwrap();
    let w = work.str();
    let lines: Vec<serde_json::Value> =
        std::fs::read_to_string(&log).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    use serde_json::json;
    assert_eq!(
        lines,
        [
            json!({"id": 1, "jsonrpc": "2.0", "method": "initialize", "params": {"clientInfo": {"name": "aide", "version": "1.0.0"}}}),
            json!({"id": 2, "jsonrpc": "2.0", "method": "thread/resume",
                "params": {"approvalPolicy": "never", "cwd": w, "sandbox": "danger-full-access", "threadId": "zth_old"}}),
            json!({"id": 3, "jsonrpc": "2.0", "method": "turn/start",
                "params": {"input": [{"text": "go", "type": "text"}], "model": "glm-4.6", "threadId": "zth_old"}}),
            json!({"id": 9, "jsonrpc": "2.0", "result": {"action": "decline"}}),
            json!({"id": 4, "jsonrpc": "2.0", "method": "turn/interrupt", "params": {"threadId": "zth_old"}}),
        ]
    );
}

/// A failed initialize fails the start; the process exiting mid-turn is a
/// crash, and a call it never answered fails.
#[tokio::test]
async fn start_failures_and_exit() {
    let d = TempDir::new();
    let bin = write_exe(
        &d.path().join("zcode"),
        "#!/bin/sh\nread line\necho '{\"jsonrpc\":\"2.0\",\"id\":1,\"error\":{\"code\":1,\"message\":\"bad init\"}}'\nsleep 5\n",
    );
    let work = TempDir::new();
    let e = loop {
        match Provider::with_binary(bin.clone()).start(StartSpec { work_dir: work.str(), ..Default::default() }).await {
            Ok(_) => panic!("started"),
            Err(e) if e.to_string().contains("text file busy") => tokio::time::sleep(Duration::from_millis(50)).await,
            Err(e) => break e,
        }
    };
    assert_eq!(e.to_string(), "zcode initialize: bad init");
    assert_eq!(Failure::kind_of(e.failure()), FailureKind::FAILURE_KIND_START_FAILED);

    let bin = write_exe(
        &d.path().join("zcode2"),
        r#"#!/bin/sh
read line; echo '{"jsonrpc":"2.0","id":1,"result":{}}'
read line; echo '{"jsonrpc":"2.0","id":2,"result":{"threadId":"t9"}}'
read line; exit 2
"#,
    );
    let (s, mut events) = start(
        &Provider::with_binary(bin),
        StartSpec { work_dir: work.str(), new_ref: "unused".into(), standby: true, ..Default::default() },
    )
    .await;
    assert_eq!(events.recv().await.unwrap().r#ref, "t9");
    let e = s.send(Input { text: "go".into(), ..Default::default() }).await.unwrap_err();
    assert_eq!(e.to_string(), "zcode exited before responding");
    let done = turn(&mut events).await.pop().unwrap();
    assert!(done.is_error, "{done:?}");
    assert_eq!(Failure::kind_of(done.failure.as_ref()), FailureKind::FAILURE_KIND_AGENT_CRASHED);
    s.done().wait().await;
    assert_eq!(s.send(Input::default()).await.unwrap_err().to_string(), "zcode session closed");
    assert!(s.steer(Input::default()).await.is_err() && s.answer("q", Default::default()).await.is_err());
}

/// Its sign-in: a provider configuration or credentials in ~/.zcode/v2.
#[tokio::test]
async fn signed_in_with_credentials() {
    let d = TempDir::new();
    let bin = write_exe(&d.path().join("zcode"), FAKE_ZCODE);
    std::fs::create_dir_all(d.path().join(".zcode/v2")).unwrap();
    std::fs::write(d.path().join(".zcode/v2/provider_config.json"), "{}").unwrap();
    let info = discover(&Provider { binary: bin, home: d.str(), ..Default::default() }).await;
    assert!(info.available && info.logged_in && !info.login_unconfirmed, "{info:?}");
    assert_eq!(info.version, "zcode 0.4.0");
}
