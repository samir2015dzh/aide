//! The conformance suite (Go's providertest) against the codex provider:
//! with testdata/scriptcodex, a Go stand-in Codex that runs the suite's
//! scripts over the app-server protocol; and, with AIDE_REAL_CLI=1, against
//! the Codex on PATH, with providertest's codexthreads_test.go. Then Go's
//! own fakecodex (bench/fakecodex), the stand-in the end-to-end tests run
//! sessions with: its models and configuration, threads named, archived
//! and resumed, a copy of a thread open elsewhere, the turns' usage, a
//! failed turn, a compaction, and what a thread starts with.
#![cfg(all(unix, feature = "codex"))]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use aide_proto::aide::identity::v1::AgentSpeed;
use aide_proto::aide::session::v1::FailureKind;
use aide_provider::codex::Provider;
use aide_provider::conformance::{self, Subject, Verdict, environ, git_repo};
use aide_provider::{
    Archiver, Check, Event, EventKind, Events, Gate, Input, McpServer, Provider as _, Session, StartSpec,
};
use buffa::EnumValue;
use serde_json::Value;

fn go_build(name: &str, pkg: &str) -> PathBuf {
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let out = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    let st = Command::new("go")
        .current_dir(&repo)
        .args(["build", "-o"])
        .arg(&out)
        .arg(pkg)
        .status()
        .expect("go is needed for the codex conformance tests");
    assert!(st.success(), "go build {pkg} failed");
    out
}

fn scriptcodex() -> &'static Path {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| go_build("scriptcodex", "./rust/crates/aide-provider/tests/testdata/scriptcodex"))
}

fn fakecodex() -> &'static Path {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| go_build("fakecodex", "./bench/fakecodex"))
}

fn scripted() -> Subject {
    Subject::new(Arc::new(Provider::with_binary(scriptcodex().to_string_lossy())), true)
}

#[tokio::test]
async fn two_turns() {
    conformance::two_turns(&scripted()).await.expect_ran();
}

#[tokio::test]
async fn drafts_add_up_to_messages() {
    conformance::drafts_add_up_to_messages(&scripted()).await.expect_ran();
}

#[tokio::test]
async fn real_failure_kinds_skip_the_script() {
    assert!(matches!(conformance::real_failure_kinds(&scripted()).await, Verdict::Skipped(_)));
}

#[tokio::test]
async fn steer_mid_turn() {
    conformance::steer_mid_turn(&scripted()).await.expect_ran();
}

#[tokio::test]
async fn attached_files() {
    conformance::attached_files(&scripted()).await.expect_ran();
}

#[tokio::test]
async fn questions() {
    conformance::questions(&scripted(), false).await.expect_ran();
}

#[tokio::test]
async fn questions_declined() {
    conformance::questions(&scripted(), true).await.expect_ran();
}

fn real() -> Option<Provider> {
    if std::env::var("AIDE_REAL_CLI").as_deref() != Ok("1") {
        return None;
    }
    Some(Provider { path_env: std::env::var("PATH").unwrap_or_default(), ..Default::default() })
}

/// The whole suite against the Codex on PATH (it costs tokens).
#[tokio::test]
async fn real_codex() {
    let Some(p) = real() else { return };
    let s = Subject::new(Arc::new(p), false);
    for (name, v) in [
        ("two turns", conformance::two_turns(&s).await),
        ("drafts", conformance::drafts_add_up_to_messages(&s).await),
        ("failure kinds", conformance::real_failure_kinds(&s).await),
        ("steer", conformance::steer_mid_turn(&s).await),
        ("attached files", conformance::attached_files(&s).await),
        ("questions", conformance::questions(&s, false).await),
        ("questions declined", conformance::questions(&s, true).await),
    ] {
        eprintln!("real Codex, {name}: {v:?}");
    }
}

struct Run {
    session: Arc<dyn Session>,
    events: Events,
}

impl Run {
    /// Events up to the turn's result.
    async fn turn(&mut self, within: Duration) -> Vec<Event> {
        let deadline = tokio::time::Instant::now() + within;
        let mut out = Vec::new();
        loop {
            match tokio::time::timeout_at(deadline, self.events.recv()).await {
                Err(_) => panic!("timed out; so far {out:?}"),
                Ok(None) => panic!("events ended: {:?}; so far {out:?}", self.session.err()),
                Ok(Some(e)) => {
                    let done = e.kind == EventKind::TurnCompleted;
                    out.push(e);
                    if done {
                        return out;
                    }
                }
            }
        }
    }

    async fn close(self) {
        self.session.close().await.ok();
        self.session.done().wait().await;
    }
}

fn ref_of(events: &[Event]) -> String {
    events.iter().find(|e| e.kind == EventKind::Ref).map(|e| e.r#ref.clone()).unwrap_or_default()
}

fn result(events: &[Event]) -> &Event {
    events.last().expect("a turn's events")
}

async fn start(p: &Provider, spec: StartSpec) -> Run {
    let st = p.start(spec).await.unwrap_or_else(|e| panic!("start: {e}"));
    Run { session: st.session, events: st.events }
}

/// threadName (codexthreads_test.go): a thread's name, as Codex's own app
/// server tells it, as the Codex apps read it.
async fn thread_name(bin: &str, r#ref: &str) -> String {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
    let mut c = tokio::process::Command::new(bin)
        .arg("app-server")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut stdin = c.stdin.take().unwrap();
    for (i, m) in ["initialize", "thread/read"].iter().enumerate() {
        let params = if *m == "thread/read" {
            serde_json::json!({"threadId": r#ref})
        } else {
            serde_json::json!({"clientInfo": {"name": "test", "version": "0"}})
        };
        let b = serde_json::json!({"id": i, "method": m, "params": params}).to_string() + "\n";
        stdin.write_all(b.as_bytes()).await.unwrap();
    }
    let mut lines = tokio::io::BufReader::new(c.stdout.take().unwrap()).lines();
    while let Ok(Some(l)) = lines.next_line().await {
        let Ok(v) = serde_json::from_str::<Value>(&l) else { continue };
        if v.get("id").and_then(Value::as_i64) != Some(1) {
            continue;
        }
        assert!(v.get("error").is_none(), "thread/read: {v}");
        return v.pointer("/result/thread/name").and_then(Value::as_str).unwrap_or("").to_string();
    }
    panic!("codex app-server ended before answering thread/read");
}

/// `TestCodexThreadTitleAndArchive`: the real Codex names a session's
/// thread after its title and renames it while it runs; the thread archives
/// and unarchives (twice is no error), and an archived thread still resumes
/// with its conversation.
#[tokio::test]
async fn real_codex_thread_title_and_archive() {
    let Some(p) = real() else { return };
    let info = p.discover(Check::default()).await;
    if !info.available || !info.logged_in {
        eprintln!("codex not available: {info:?}");
        return;
    }
    let (_repo, dir) = git_repo();
    let spec = StartSpec {
        work_dir: dir.clone(),
        env: environ(),
        gate: Some(Gate::allow_all()),
        title: "PR 1251 review: Feishu QR sign-in".into(),
        prompt: "Remember the word kumquat. Reply with just: ok".into(),
        ..Default::default()
    };
    let mut r = start(&p, spec.clone()).await;
    let tr = r.turn(Duration::from_secs(180)).await;
    let r#ref = ref_of(&tr);
    assert!(!result(&tr).is_error && !r#ref.is_empty(), "turn: {:?}", result(&tr));
    assert_eq!(thread_name(&info.binary, &r#ref).await, "PR 1251 review: Feishu QR sign-in");
    r.session.as_titler().unwrap().set_title("Feishu QR review").await.unwrap();
    assert_eq!(thread_name(&info.binary, &r#ref).await, "Feishu QR review");
    r.close().await;
    for archived in [true, true, false, false, true] {
        p.archive(&r#ref, archived, None).await.unwrap_or_else(|e| panic!("archive {archived}: {e}"));
    }
    let mut r = start(
        &p,
        StartSpec {
            resume_ref: r#ref.clone(),
            title: "Feishu QR review".into(),
            prompt: "Which word did I ask you to remember? Reply with just the word.".into(),
            ..spec
        },
    )
    .await;
    let tr2 = r.turn(Duration::from_secs(180)).await;
    r.close().await;
    assert!(
        !result(&tr2).is_error && ref_of(&tr2) == r#ref && result(&tr2).text.to_lowercase().contains("kumquat"),
        "resumed: {tr2:?}"
    );
}

/// `TestCodexThreadOpenElsewhere`: the real Codex lets one process write a
/// thread. While another Codex process has a session's thread open (as the
/// Codex app does once the user opens it there), a resume goes on in a copy
/// that has the conversation, says so, and resumes like any thread later.
#[tokio::test]
async fn real_codex_thread_open_elsewhere() {
    let Some(p) = real() else { return };
    let info = p.discover(Check::default()).await;
    if !info.available || !info.logged_in {
        eprintln!("codex not available: {info:?}");
        return;
    }
    let (_repo, dir) = git_repo();
    let spec = StartSpec {
        work_dir: dir,
        env: environ(),
        gate: Some(Gate::allow_all()),
        title: "kumquat".into(),
        prompt: "Remember the word kumquat. Reply with just: ok".into(),
        ..Default::default()
    };
    let mut other = start(&p, spec.clone()).await; // stays open, as the thread in the Codex app
    let tr = other.turn(Duration::from_secs(180)).await;
    let first = ref_of(&tr);
    assert!(!result(&tr).is_error && !first.is_empty(), "turn: {:?}", result(&tr));
    let ask = "Which word did I ask you to remember? Reply with just the word.";
    let mut r = start(&p, StartSpec { resume_ref: first.clone(), prompt: ask.into(), ..spec.clone() }).await;
    let tr2 = r.turn(Duration::from_secs(180)).await;
    let copy = ref_of(&tr2);
    assert!(
        !result(&tr2).is_error
            && !copy.is_empty()
            && copy != first
            && result(&tr2).text.to_lowercase().contains("kumquat"),
        "in the copy: {tr2:?}"
    );
    assert!(
        tr2.iter().any(|e| e.kind == EventKind::Error && e.text.contains("open in another Codex program")),
        "no word of the copy: {tr2:?}"
    );
    r.close().await;
    let mut r = start(
        &p,
        StartSpec {
            resume_ref: copy.clone(),
            prompt: "Say the word once more. Reply with just the word.".into(),
            ..spec
        },
    )
    .await;
    let tr3 = r.turn(Duration::from_secs(180)).await;
    r.close().await;
    other.close().await;
    assert!(
        !result(&tr3).is_error && ref_of(&tr3) == copy && result(&tr3).text.to_lowercase().contains("kumquat"),
        "the copy resumed: {tr3:?}"
    );
}

/// A Codex on Go's fakecodex, as the end-to-end tests set it up: a wrapper
/// that answers its version and sign-in and runs fakecodex with the
/// variables given.
fn fake(dir: &Path, vars: &str) -> Provider {
    use std::os::unix::fs::PermissionsExt;
    let bin = dir.join("codex");
    let script = format!(
        "#!/bin/sh\ncase \"$1\" in\n--version) echo \"codex-cli 0.167.0\";;\nlogin) echo \"Logged in using ChatGPT\";;\n*) {vars} exec {} \"$@\";;\nesac\n",
        fakecodex().display()
    );
    std::fs::write(&bin, script).unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    Provider::with_binary(bin.to_string_lossy())
}

fn read(p: &Path) -> String {
    std::fs::read_to_string(p).unwrap_or_default()
}

/// A check on purpose: fakecodex's models, and what its configuration
/// says a session runs with (priority service is fast).
#[tokio::test]
async fn fakecodex_models_and_configuration() {
    let dir = tempfile::tempdir().unwrap();
    let cfg =
        r#"FAKE_CODEX_CONFIG='{"model":"gpt-fake-small","model_reasoning_effort":"high","service_tier":"priority"}'"#;
    let p = fake(dir.path(), cfg);
    let info = p.discover(Check::default().on_purpose()).await;
    assert!(info.available && info.logged_in && info.version == "0.167.0", "{info:?}");
    let ids: Vec<&str> = info.models.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, ["gpt-fake-big", "gpt-fake-small"]);
    assert_eq!(info.models[0].efforts.as_deref(), Some(&["low".to_string(), "high".into(), "xhigh".into()][..]));
    assert!(info.all_models && !info.models_skipped, "{info:?}");
    assert_eq!((info.own.model.as_str(), info.own.effort.as_str()), ("gpt-fake-small", "high"));
    assert_eq!(info.own.speed, EnumValue::from(AgentSpeed::AGENT_SPEED_FAST));
    // Without one: the default model's, at standard speed.
    let p = fake(dir.path(), "");
    let info = p.discover(Check::default().on_purpose()).await;
    assert_eq!((info.own.model.as_str(), info.own.effort.as_str()), ("gpt-fake-big", "high"));
    assert_eq!(info.own.speed, EnumValue::from(AgentSpeed::AGENT_SPEED_STANDARD));
}

/// What a thread starts with (FAKE_CODEX_LOG): its folder, full access,
/// never asking, the model, effort, speed, MCP servers and instructions,
/// and the model and effort Codex says it runs with.
#[tokio::test]
async fn fakecodex_thread_start_params() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("log");
    let p = fake(dir.path(), &format!("FAKE_CODEX_LOG={} FAKE_CODEX_TURN_MS=20", log.display()));
    let (_repo, work) = git_repo();
    let mut r = start(
        &p,
        StartSpec {
            work_dir: work.clone(),
            env: environ(),
            model: "gpt-fake-small".into(),
            effort: "xhigh".into(),
            speed: EnumValue::from(AgentSpeed::AGENT_SPEED_FAST),
            instructions: "Be brief.".into(),
            mcp_servers: vec![McpServer {
                name: "aide".into(),
                command: "/bin/aide-mcp".into(),
                args: vec!["--stdio".into()],
                env: [("AIDE_TOKEN".to_string(), "t".to_string())].into(),
            }],
            prompt: "hello".into(),
            ..Default::default()
        },
    )
    .await;
    let tr = r.turn(Duration::from_secs(20)).await;
    r.close().await;
    let first = &tr[0];
    assert_eq!(first.kind, EventKind::Ref);
    assert_eq!((first.model.as_str(), first.effort.as_str()), ("gpt-fake-small", "xhigh"));
    assert_eq!(result(&tr).text, "done: hello");
    let got: Value = serde_json::from_str(read(&log).trim()).unwrap();
    let want = serde_json::json!({
        "cwd": work, "sandbox": "danger-full-access", "approvalPolicy": "never",
        "model": "gpt-fake-small", "serviceTier": "fast",
        "config": {
            "model_reasoning_effort": "xhigh",
            "developer_instructions": "Be brief.",
            "mcp_servers": {"aide": {"command": "/bin/aide-mcp", "args": ["--stdio"], "env": {"AIDE_TOKEN": "t"}}},
        },
    });
    assert_eq!(got, want);
    // Standard speed is no tier, whatever its configuration says.
    std::fs::remove_file(&log).unwrap();
    let mut r = start(
        &p,
        StartSpec {
            work_dir: work,
            env: environ(),
            speed: EnumValue::from(AgentSpeed::AGENT_SPEED_STANDARD),
            prompt: "x".into(),
            ..Default::default()
        },
    )
    .await;
    r.turn(Duration::from_secs(20)).await;
    r.close().await;
    let got: Value = serde_json::from_str(read(&log).trim()).unwrap();
    assert!(got.get("serviceTier").is_some_and(Value::is_null) && got.get("config").is_none(), "{got}");
}

/// e2e's TestCodexThreads at the provider: a thread named after the
/// session's title and renamed while it runs; archived and unarchived (twice
/// is no error); one the user archived resumes, unarchived first; one open
/// in another Codex process goes on in a copy, which says so. A turn's
/// usage is its own, also in a resumed thread whose total holds the earlier
/// turns'; the gate sees every call.
#[tokio::test]
async fn fakecodex_threads() {
    let dir = tempfile::tempdir().unwrap();
    let threads = dir.path().join("threads");
    std::fs::create_dir(&threads).unwrap();
    let p = fake(dir.path(), &format!("FAKE_CODEX_THREADS={} FAKE_CODEX_TURN_MS=20", threads.display()));
    let calls = || read(&threads.join("calls"));
    let (_repo, work) = git_repo();
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let gate = {
        let seen = seen.clone();
        Gate::new(move |a| {
            seen.lock().unwrap().push((a.kind, a.summary.clone()));
            aide_provider::Decision::allow()
        })
    };
    let spec = StartSpec {
        work_dir: work,
        env: environ(),
        gate: Some(gate),
        title: "PR 1251 review: Feishu QR sign-in".into(),
        prompt: "Read the diff and list what breaks.".into(),
        ..Default::default()
    };
    let mut r = start(&p, spec.clone()).await;
    let tr = r.turn(Duration::from_secs(20)).await;
    let r#ref = ref_of(&tr);
    // Two commands and the reply: three requests of 100 in and 50 out.
    assert_eq!((result(&tr).usage.input_tokens, result(&tr).usage.output_tokens), (300, 150));
    assert_eq!(result(&tr).usage.context_tokens, 100);
    assert_eq!(read(&threads.join(format!("{}.name", r#ref))), "PR 1251 review: Feishu QR sign-in");
    let kinds: Vec<_> = seen.lock().unwrap().clone();
    assert_eq!(kinds.len(), 3, "the gate saw {kinds:?}");
    assert!(kinds.iter().filter(|(k, s)| *k == aide_provider::ToolKind::Shell && s == "echo fake").count() == 2);
    r.session.as_titler().unwrap().set_title("Feishu QR review").await.unwrap();
    assert_eq!(read(&threads.join(format!("{}.name", r#ref))), "Feishu QR review");
    r.close().await;

    let archived = threads.join(format!("{}.archived", r#ref));
    for a in [true, true, false, false] {
        p.archive(&r#ref, a, None).await.unwrap_or_else(|e| panic!("archive {a}: {e}"));
        assert_eq!(archived.exists(), a);
    }
    // The user archives it in the Codex app; the next message resumes it.
    std::fs::write(&archived, "").unwrap();
    let mut r =
        start(&p, StartSpec { resume_ref: r#ref.clone(), prompt: "And the tests?".into(), ..spec.clone() }).await;
    let tr = r.turn(Duration::from_secs(20)).await;
    r.close().await;
    assert!(!result(&tr).is_error && ref_of(&tr) == r#ref, "{tr:?}");
    assert!(!archived.exists());
    assert!(calls().contains(&format!("thread/unarchive {}\nthread/resume {}\n", r#ref, r#ref)), "{}", calls());
    assert_eq!((result(&tr).usage.input_tokens, result(&tr).usage.output_tokens), (300, 150), "the turn's own");

    // Open in another Codex process: a copy, which says so.
    std::fs::write(threads.join(format!("{}.busy", r#ref)), "").unwrap();
    let mut r = start(&p, StartSpec { resume_ref: r#ref.clone(), prompt: "More?".into(), ..spec }).await;
    let tr = r.turn(Duration::from_secs(20)).await;
    r.close().await;
    let copy = ref_of(&tr);
    assert!(!copy.is_empty() && copy != r#ref && !result(&tr).is_error, "{tr:?}");
    assert!(tr.iter().any(|e| e.kind == EventKind::Error && e.text.contains("open in another Codex program")));
    assert!(calls().contains(&format!("thread/fork {}", r#ref)), "{}", calls());
}

/// A turn that fails as Codex's does on a model at capacity is told once,
/// as the turn ends, with its kind; a prompt that compacts the context is
/// told once although Codex says it twice.
#[tokio::test]
async fn fakecodex_failure_and_compaction() {
    let dir = tempfile::tempdir().unwrap();
    let count = dir.path().join("overloaded");
    std::fs::write(&count, "1").unwrap();
    let p = fake(dir.path(), &format!("FAKE_CODEX_OVERLOADED={} FAKE_CODEX_TURN_MS=20", count.display()));
    let (_repo, work) = git_repo();
    let mut r =
        start(&p, StartSpec { work_dir: work, env: environ(), prompt: "one".into(), ..Default::default() }).await;
    let tr = r.turn(Duration::from_secs(20)).await;
    let e = result(&tr);
    assert!(e.is_error && e.text == "Selected model is at capacity. Please try a different model.", "{e:?}");
    assert_eq!(e.failure.as_ref().map(|f| f.kind), Some(FailureKind::FAILURE_KIND_RATE_LIMIT));
    assert!(!tr.iter().any(|e| e.kind == EventKind::Error), "told twice: {tr:?}");
    r.session.send(Input { text: "compact-now".into(), ..Default::default() }).await.unwrap();
    let tr = r.turn(Duration::from_secs(20)).await;
    assert!(!result(&tr).is_error && result(&tr).text == "done: compact-now", "{tr:?}");
    assert_eq!(tr.iter().filter(|e| e.kind == EventKind::Compacted).count(), 1, "{tr:?}");
    assert!(r.session.last_activity().is_some());
    // Between turns: nothing to steer, nothing to interrupt.
    assert_eq!(r.session.steer(Input::default()).await.unwrap_err().to_string(), "no active turn");
    r.session.interrupt().await.unwrap();
    r.close().await;
}

/// An interrupted turn ends as Codex says it, and the session goes on.
#[tokio::test]
async fn fakecodex_interrupt() {
    let dir = tempfile::tempdir().unwrap();
    let p = fake(dir.path(), "FAKE_CODEX_TURN_MS=5000");
    let (_repo, work) = git_repo();
    let mut r =
        start(&p, StartSpec { work_dir: work, env: environ(), prompt: "long".into(), ..Default::default() }).await;
    loop {
        let e = tokio::time::timeout(Duration::from_secs(10), r.events.recv()).await.unwrap().unwrap();
        if e.kind == EventKind::ToolCall {
            break;
        }
    }
    r.session.interrupt().await.unwrap();
    let tr = r.turn(Duration::from_secs(10)).await;
    assert!(result(&tr).is_error && result(&tr).text == "turn interrupted", "{tr:?}");
    r.close().await;
}
