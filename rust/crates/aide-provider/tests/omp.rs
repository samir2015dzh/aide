//! oh-my-pi's Go tests (omp_test.go), each with a shell script playing
//! omp's side of the rpc-ui protocol, and what the Rust port adds: the
//! handshake, failures and an exit mid-turn.
#![cfg(all(unix, feature = "omp"))]

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use aide_proto::aide::session::v1::FailureKind;
use aide_provider::conformance::TempDir;
use aide_provider::omp::Provider;
use aide_provider::{
    Check, Event, EventKind, Events, Failure, Info, Input, Problem, Provider as _, Session, StartSpec,
};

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

const FAKE_OMP: &str = r#"#!/bin/sh
if [ "$1" = "--version" ]; then
  echo "omp 1.2.0"
  exit 0
fi
if [ "$1" = "--list-models" ]; then
  echo "anthropic/claude-opus-4-5"
  exit 0
fi
echo '{"type":"ready","protocolVersion":2}'
while IFS= read -r line; do
  case "$line" in
    *'"type":"negotiate_protocol"'*)
      echo '{"type":"response","command":"negotiate_protocol","success":true}'
      ;;
    *'"type":"get_state"'*)
      echo '{"type":"response","command":"get_state","success":true,"data":{"sessionId":"omp-sess-7","sessionFile":"/tmp/omp-7.jsonl"}}'
      ;;
    *'"type":"prompt"'*)
      echo '{"type":"message_update","assistantMessageEvent":{"type":"text_delta","delta":"hello from omp"}}'
      echo '{"type":"agent_end"}'
      ;;
  esac
done
"#;

/// `TestOmpDiscoverAndTurn`.
#[tokio::test]
async fn discover_and_turn() {
    let d = TempDir::new();
    let p = Provider::with_binary(write_exe(&d.path().join("omp"), FAKE_OMP));
    let info = discover(&p).await;
    let caps = info.capabilities.clone().unwrap();
    assert!(info.available && caps.restart && !caps.switch_model_in_session, "{info:?}");
    assert!(info.logged_in && info.version == "omp 1.2.0", "{info:?}");
    let work = TempDir::new();
    let (s, mut events) =
        start(&p, StartSpec { work_dir: work.str(), prompt: "ping omp".into(), ..Default::default() }).await;
    let evs = turn(&mut events).await;
    let text: String = evs.iter().map(|e| e.text.as_str()).collect();
    assert!(evs.last().is_some_and(|e| e.kind == EventKind::TurnCompleted), "{evs:?}");
    assert!(text.contains("hello from omp"), "{text:?}");
    s.close().await.unwrap();
}

/// `TestOmpTurnEndsAtAgentEndOnlyWithTextDeltas`: one prompt that calls a
/// tool is two model calls, two turn_end, then one agent_end. Only
/// agent_end ends the turn; thinking and tool-call argument deltas are not
/// reply text (工单 #297 条目 5、10).
#[tokio::test]
async fn turn_ends_at_agent_end_only_with_text_deltas() {
    let d = TempDir::new();
    let bin = write_exe(
        &d.path().join("omp"),
        r#"#!/bin/sh
while IFS= read -r line; do
  case "$line" in
    *'"type":"prompt"'*)
      echo '{"type":"agent_start"}'
      echo '{"type":"turn_start"}'
      echo '{"type":"message_update","assistantMessageEvent":{"type":"thinking_delta","delta":"SECRET-THOUGHT"}}'
      echo '{"type":"message_update","assistantMessageEvent":{"type":"text_delta","delta":"let me look"}}'
      echo '{"type":"message_update","assistantMessageEvent":{"type":"toolcall_delta","delta":"{\"cmd\":\"ls\"}"}}'
      echo '{"type":"tool_execution_start","toolCallId":"tc_1","toolName":"bash","args":{"cmd":"ls"}}'
      echo '{"type":"tool_execution_end","toolCallId":"tc_1","toolName":"bash","result":{"output":"ok"}}'
      echo '{"type":"turn_end"}'
      echo '{"type":"turn_start"}'
      echo '{"type":"message_update","assistantMessageEvent":{"type":"text_delta","delta":"all done"}}'
      echo '{"type":"turn_end"}'
      echo '{"type":"agent_end"}'
      ;;
  esac
done
"#,
    );
    let work = TempDir::new();
    let (s, mut events) = start(
        &Provider::with_binary(bin),
        StartSpec { work_dir: work.str(), prompt: "go".into(), ..Default::default() },
    )
    .await;
    let (mut msgs, mut completed, mut all, mut tools) = (Vec::new(), Vec::new(), String::new(), Vec::new());
    while let Some(e) = tokio::time::timeout(Duration::from_secs(10), events.recv()).await.expect("timed out") {
        if e.kind != EventKind::ToolCall && e.kind != EventKind::ToolResult {
            all += &e.text;
        }
        match e.kind {
            EventKind::AgentMessage => msgs.push(e.text.clone()),
            EventKind::ToolCall | EventKind::ToolResult => tools.push(e),
            EventKind::TurnCompleted => {
                completed.push(e);
                if completed.len() == 1 {
                    s.close().await.unwrap();
                }
            }
            _ => {}
        }
    }
    assert!(completed.len() == 1 && !completed[0].is_error && completed[0].text == "all done", "{completed:?}");
    assert_eq!(msgs.join("|"), "let me look|all done");
    assert!(!all.contains("SECRET-THOUGHT") && !all.contains("cmd"), "leaked into reply text: {all:?}");
    assert_eq!(tools[0].summary, r#"{"cmd":"ls"}"#);
    assert_eq!((tools[0].call_id.as_str(), tools[0].tool_name.as_str()), ("tc_1", "bash"));
    assert_eq!(tools[1].summary, r#"{"output":"ok"}"#);
}

/// `TestOmpDiscoverUsesSearchPath`: found on the PATH it was looked for
/// on, its interpreter is there too: the check runs with that PATH, not the
/// service's own bare one (工单 #297 条目 11).
#[tokio::test]
async fn discover_uses_search_path() {
    let d = TempDir::new();
    write_exe(&d.path().join("fakenode297"), "#!/bin/sh\nexec /bin/sh \"$@\"\n");
    let bin = write_exe(&d.path().join("omp"), "#!/usr/bin/env fakenode297\necho \"omp 9.9.9\"\n");
    let path = format!("{}:{}", d.str(), std::env::var("PATH").unwrap_or_default());
    let info = discover(&Provider { binary: bin, path_env: path }).await;
    assert!(info.available && info.version.contains("9.9.9"), "{info:?}");
}

/// Its v2 ready is answered with negotiate_protocol before the first
/// prompt; prompt and abort commands carry ids of their own.
#[tokio::test]
async fn handshake_then_prompt() {
    let d = TempDir::new();
    let log = d.path().join("in.log");
    let bin = write_exe(
        &d.path().join("omp"),
        &format!(
            r#"#!/bin/sh
echo '{{"type":"ready","protocolVersion":2}}'
while IFS= read -r line; do
  printf '%s\n' "$line" >> '{}'
  case "$line" in
    *'"type":"prompt"'*) echo '{{"type":"agent_end","text":"  from the end  "}}' ;;
  esac
done
"#,
            log.display()
        ),
    );
    let work = TempDir::new();
    let (s, mut events) = start(
        &Provider::with_binary(bin),
        StartSpec { work_dir: work.str(), prompt: "hi".into(), instructions: "be brief".into(), ..Default::default() },
    )
    .await;
    let evs = turn(&mut events).await;
    assert_eq!(evs[0].kind, EventKind::Ref);
    assert!(evs[0].r#ref.starts_with("omp-"), "{:?}", evs[0]);
    let msg = evs.iter().find(|e| e.kind == EventKind::AgentMessage).expect("message");
    assert_eq!(msg.text, "from the end");
    assert_eq!(evs.last().unwrap().text, "from the end");
    s.interrupt().await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    s.close().await.unwrap();
    let lines: Vec<serde_json::Value> =
        std::fs::read_to_string(&log).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(lines[0], serde_json::json!({"id": "neg-1", "protocolVersion": 2, "type": "negotiate_protocol"}));
    assert_eq!(lines[1], serde_json::json!({"id": "omp-2", "message": "be brief\n\nhi", "type": "prompt"}));
    assert_eq!(lines[2], serde_json::json!({"id": "abort-3", "type": "abort"}));
}

/// A failed response ends the turn with its error; an error between turns
/// is an Error event; the process exiting mid-turn is a crash.
#[tokio::test]
async fn failures() {
    let d = TempDir::new();
    let bin = write_exe(
        &d.path().join("omp"),
        r#"#!/bin/sh
n=0
while IFS= read -r line; do
  n=$((n+1))
  case "$n" in
    1) echo '{"type":"response","command":"prompt","success":false,"error":"401 Unauthorized: invalid api key"}'
       echo '{"type":"error","message":"overloaded_error"}' ;;
    2) echo '{"type":"error"}' ;;
    3) echo 'not json'; echo '[1]'; exit 3 ;;
  esac
done
"#,
    );
    let work = TempDir::new();
    let (s, mut events) = start(
        &Provider::with_binary(bin),
        StartSpec { work_dir: work.str(), prompt: "a".into(), ..Default::default() },
    )
    .await;
    let evs = turn(&mut events).await;
    let done = evs.last().unwrap();
    assert!(done.is_error && done.text == "401 Unauthorized: invalid api key", "{done:?}");
    assert_eq!(Failure::kind_of(done.failure.as_ref()), FailureKind::FAILURE_KIND_AUTH);
    let e = tokio::time::timeout(Duration::from_secs(10), events.recv()).await.unwrap().unwrap();
    assert!(e.kind == EventKind::Error && e.text == "overloaded_error", "{e:?}");
    assert!(e.failure.is_some());

    s.send(Input { text: "b".into(), ..Default::default() }).await.unwrap();
    let done = turn(&mut events).await.pop().unwrap();
    assert!(done.is_error && done.text == "omp error", "{done:?}");

    s.send(Input { text: "c".into(), ..Default::default() }).await.unwrap();
    let done = turn(&mut events).await.pop().unwrap();
    assert!(done.is_error, "{done:?}");
    assert_eq!(Failure::kind_of(done.failure.as_ref()), FailureKind::FAILURE_KIND_AGENT_CRASHED);
    assert!(tokio::time::timeout(Duration::from_secs(10), events.recv()).await.unwrap().is_none());
    s.done().wait().await;
    assert!(s.err().is_some());
    assert!(s.steer(Input::default()).await.unwrap_err().to_string().contains("mid-turn steering"));
    assert!(s.answer("q", Default::default()).await.unwrap_err().to_string().contains("question answers"));
}

/// Not found: its check says how to install it, a start fails.
#[tokio::test]
async fn not_found() {
    let p = Provider { binary: String::new(), path_env: TempDir::new().str() };
    if std::env::var("OMP_BIN").is_ok() || p.discover(Check::default()).await.available {
        return; // an omp of this machine's
    }
    let info = p.discover(Check::default()).await;
    assert_eq!(info.problem, Problem::NotFound);
    assert!(info.detail.contains("npm i -g @oh-my-pi/pi-coding-agent"));
    let e = match p.start(StartSpec::default()).await {
        Ok(_) => panic!("started"),
        Err(e) => e,
    };
    assert_eq!(e.to_string(), "omp CLI not found");
    assert_eq!(Failure::kind_of(e.failure()), FailureKind::FAILURE_KIND_START_FAILED);
}
