//! pi's Go tests (pi_test.go), each with a shell script playing pi's side
//! of its rpc protocol, and what the Rust port adds: agent_end's messages,
//! a session file resumed, not found.
#![cfg(all(unix, feature = "pi"))]

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use aide_proto::aide::session::v1::FailureKind;
use aide_provider::conformance::TempDir;
use aide_provider::pi::Provider;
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

const FAKE_PI: &str = r#"#!/bin/sh
if [ "$1" = "--version" ]; then
  echo "pi 0.9.1"
  exit 0
fi
if [ "$1" = "--list-models" ]; then
  echo "anthropic/claude-sonnet-4-5"
  echo "openai/gpt-5.4"
  exit 0
fi
while IFS= read -r line; do
  case "$line" in
    *'"type":"get_state"'*)
      echo '{"type":"response","command":"get_state","success":true,"data":{"sessionId":"pi-sess-42","sessionFile":"/tmp/pi-42.jsonl","model":{"id":"claude-sonnet-4-5","provider":"anthropic"}}}'
      ;;
    *'"type":"prompt"'*)
      echo '{"type":"turn_start"}'
      echo '{"type":"message_update","assistantMessageEvent":{"type":"text_delta","delta":"hello from pi"}}'
      echo '{"type":"tool_execution_start","toolCallId":"tc_1","toolName":"bash","args":{"cmd":"ls"}}'
      echo '{"type":"tool_execution_end","toolCallId":"tc_1","toolName":"bash","result":{"output":"ok"}}'
      echo '{"type":"agent_end"}'
      ;;
    *'"type":"abort"'*)
      echo '{"type":"response","command":"abort","success":true}'
      ;;
  esac
done
"#;

/// `TestPiDiscoverStartStandbyAndSend`: its models from --list-models;
/// standby (工单 #258) starts the process without a first turn.
#[tokio::test]
async fn discover_start_standby_and_send() {
    let d = TempDir::new();
    let p = Provider::with_binary(write_exe(&d.path().join("pi"), FAKE_PI));
    let info = discover(&p).await;
    assert!(info.available, "{info:?}");
    let caps = info.capabilities.clone().unwrap();
    assert!(caps.restart && !caps.switch_model_in_session, "{caps:?}");
    assert!(info.models.len() >= 2, "{:?}", info.models);
    assert_eq!(info.version, "pi 0.9.1");

    let work = TempDir::new();
    let (s, mut events) = start(&p, StartSpec { work_dir: work.str(), standby: true, ..Default::default() }).await;
    assert!(s.pgid() > 0, "pgid {}", s.pgid());
    let r = events.recv().await.unwrap();
    assert_eq!(r.kind, EventKind::Ref);
    assert!(tokio::time::timeout(Duration::from_millis(300), events.recv()).await.is_err(), "a turn in standby");
    s.send(Input { text: "hi pi".into(), ..Default::default() }).await.unwrap();
    let evs = turn(&mut events).await;
    let text: String = evs.iter().map(|e| e.text.as_str()).collect();
    assert!(evs.iter().any(|e| e.kind == EventKind::ToolCall && e.tool_name == "bash"), "{evs:?}");
    assert!(evs.last().is_some_and(|e| e.kind == EventKind::TurnCompleted), "{evs:?}");
    assert!(text.contains("hello from pi"), "{text:?}");
    s.close().await.unwrap();
}

/// `TestPiTurnEndsAtAgentEndOnlyWithTextDeltas` (工单 #297 条目 5、10).
#[tokio::test]
async fn turn_ends_at_agent_end_only_with_text_deltas() {
    let d = TempDir::new();
    let bin = write_exe(
        &d.path().join("pi"),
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
    let (mut msgs, mut completed, mut all) = (Vec::new(), Vec::new(), String::new());
    while let Some(e) = tokio::time::timeout(Duration::from_secs(10), events.recv()).await.expect("timed out") {
        if e.kind != EventKind::ToolCall && e.kind != EventKind::ToolResult {
            all += &e.text;
        }
        match e.kind {
            EventKind::AgentMessage => msgs.push(e.text.clone()),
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
}

/// `TestPiDiscoverUsesSearchPath` (工单 #297 条目 11).
#[tokio::test]
async fn discover_uses_search_path() {
    let d = TempDir::new();
    write_exe(&d.path().join("fakenode297"), "#!/bin/sh\nexec /bin/sh \"$@\"\n");
    let bin = write_exe(&d.path().join("pi"), "#!/usr/bin/env fakenode297\necho \"pi 9.9.9\"\n");
    let path = format!("{}:{}", d.str(), std::env::var("PATH").unwrap_or_default());
    let info = discover(&Provider { binary: bin, path_env: path }).await;
    assert!(info.available && info.version.contains("9.9.9"), "{info:?}");
}

/// With nothing streamed, agent_end's last assistant message is the
/// reply; a resumed session runs the file it names; no ready, no
/// negotiate_protocol.
#[tokio::test]
async fn agent_end_messages_and_resume() {
    let d = TempDir::new();
    let log = d.path().join("in.log");
    let bin = write_exe(
        &d.path().join("pi"),
        &format!(
            r#"#!/bin/sh
echo "$@" > '{args}'
while IFS= read -r line; do
  printf '%s\n' "$line" >> '{log}'
  case "$line" in
    *'"type":"prompt"'*)
      echo '{{"type":"agent_end","messages":[{{"role":"assistant","content":"old"}},{{"role":"user","content":"x"}},{{"role":"assistant","content":[{{"type":"text","text":"new"}},{{"type":"text","text":"reply"}}]}}]}}'
      ;;
  esac
done
"#,
            args = d.path().join("args").display(),
            log = log.display()
        ),
    );
    let work = TempDir::new();
    let (s, mut events) = start(
        &Provider::with_binary(bin),
        StartSpec {
            work_dir: work.str(),
            resume_ref: "/s/pi-1.jsonl".into(),
            prompt: "go".into(),
            ..Default::default()
        },
    )
    .await;
    let evs = turn(&mut events).await;
    assert_eq!(evs[0].r#ref, "/s/pi-1.jsonl");
    let msg = evs.iter().find(|e| e.kind == EventKind::AgentMessage).expect("message");
    assert_eq!(msg.text, "new\nreply");
    assert_eq!(evs.last().unwrap().text, "new\nreply");
    s.close().await.unwrap();
    let args = std::fs::read_to_string(d.path().join("args")).unwrap();
    assert_eq!(args.trim(), "--mode rpc --session /s/pi-1.jsonl");
    let lines: Vec<serde_json::Value> =
        std::fs::read_to_string(&log).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(lines, [serde_json::json!({"id": "req-1", "message": "go", "type": "prompt"})]);
}

/// The process exiting mid-turn is a crash, with what it printed.
#[tokio::test]
async fn exit_mid_turn() {
    let d = TempDir::new();
    let bin = write_exe(&d.path().join("pi"), "#!/bin/sh\nread line\necho 'no key configured' >&2\nexit 1\n");
    let work = TempDir::new();
    let (s, mut events) = start(
        &Provider::with_binary(bin),
        StartSpec { work_dir: work.str(), prompt: "go".into(), ..Default::default() },
    )
    .await;
    let done = turn(&mut events).await.pop().unwrap();
    assert!(done.is_error && done.kind == EventKind::TurnCompleted, "{done:?}");
    assert_eq!(Failure::kind_of(done.failure.as_ref()), FailureKind::FAILURE_KIND_AGENT_CRASHED);
    assert!(events.recv().await.is_none());
    s.done().wait().await;
    assert_eq!(s.err().map(|e| e.to_string()), Some(done.text));
}

/// Not found: its check says how to install it, a start fails.
#[tokio::test]
async fn not_found() {
    let p = Provider { binary: String::new(), path_env: TempDir::new().str() };
    if std::env::var("PI_BIN").is_ok() || p.discover(Check::default()).await.available {
        return; // a pi of this machine's
    }
    let info = p.discover(Check::default()).await;
    assert_eq!(info.problem, Problem::NotFound);
    assert!(info.detail.contains("npm i -g @mariozechner/pi-coding-agent"));
    let e = match p.start(StartSpec::default()).await {
        Ok(_) => panic!("started"),
        Err(e) => e,
    };
    assert_eq!(e.to_string(), "pi CLI not found");
    assert_eq!(Failure::kind_of(e.failure()), FailureKind::FAILURE_KIND_START_FAILED);
}
