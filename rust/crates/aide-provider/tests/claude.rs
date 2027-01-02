//! Claude Code's Go tests with a fake CLI:
//! each starts a shell script that plays Claude Code's
//! side of the stream-json protocol.
#![cfg(all(unix, feature = "claude"))]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use aide_proto::aide::session::v1::FailureKind;
use aide_provider::claude::{ClaudeSession, PERM_ALLOW, PERM_DENY, Provider, UserDirs};
use aide_provider::conformance::environ;
use aide_provider::{
    Answer, Check, Event, EventKind, Events, Input, Problem, Provider as _, Question, Reply, Session, StartSpec,
};
use serde_json::Value;

fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// Writes the fake CLI at dir/claude: a shell script.
fn fake(dir: &Path, script: &str) -> String {
    let bin = dir.join("claude");
    aide_provider::conformance::write_program(&bin, script);
    s(&bin)
}

fn spec(dir: &Path) -> StartSpec {
    StartSpec { work_dir: s(dir), prompt: "hi".into(), env: environ(), ..Default::default() }
}

struct Run {
    session: Arc<dyn Session>,
    events: Events,
}

impl Run {
    /// The next event, within 10s.
    async fn next(&mut self) -> Event {
        match tokio::time::timeout(Duration::from_secs(10), self.events.recv()).await {
            Err(_) => panic!("timed out"),
            Ok(None) => panic!("events ended: {:?}", self.session.err()),
            Ok(Some(e)) => e,
        }
    }

    /// Events up to the turn's result.
    async fn turn(&mut self) -> Vec<Event> {
        let mut out = Vec::new();
        loop {
            let e = self.next().await;
            let done = e.kind == EventKind::TurnCompleted;
            out.push(e);
            if done {
                return out;
            }
        }
    }

    /// Every event until they end.
    async fn all(&mut self) -> Vec<Event> {
        let mut out = Vec::new();
        while let Some(e) = tokio::time::timeout(Duration::from_secs(20), self.events.recv()).await.expect("events end")
        {
            out.push(e);
        }
        out
    }

    fn claude(&self) -> &ClaudeSession {
        self.session.as_any().downcast_ref::<ClaudeSession>().expect("a Claude session")
    }

    async fn set_mode(&self, mode: &str) {
        self.session.as_mode_setter().expect("modes").set_mode(mode).await.unwrap();
    }

    async fn close(&self) {
        let _ = self.session.close().await;
    }
}

/// Starts p with spec, again while the script just written is busy (a
/// fork elsewhere in this process holds it open for a moment).
async fn start_with(p: &Provider, spec: StartSpec) -> Run {
    for _ in 0..20 {
        match p.start(spec.clone()).await {
            Ok(st) => return Run { session: st.session, events: st.events },
            Err(e) if e.to_string().contains("text file busy") => tokio::time::sleep(Duration::from_millis(50)).await,
            Err(e) => panic!("start: {e}"),
        }
    }
    panic!("start: text file busy");
}

async fn start(bin: &str, spec: StartSpec) -> Run {
    start_with(&Provider::with_binary(bin), spec).await
}

fn kinds(es: &[Event]) -> Vec<EventKind> {
    es.iter().map(|e| e.kind).filter(|k| *k != EventKind::AgentDraft).collect()
}

fn replay(text: &str) -> String {
    format!(r#"echo '{{"type":"user","message":{{"role":"user","content":"{text}"}},"isReplay":true}}'"#) + "\n"
}

fn say(text: &str) -> String {
    format!(r#"echo '{{"type":"assistant","message":{{"content":[{{"type":"text","text":"{text}"}}]}}}}'"#) + "\n"
}

fn testdata(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("testdata/claude").join(name)
}

/// `TestStartReportsResumeRejection`: a refused --resume starts the
/// process normally; the reason only appears in the result line, which
/// must reach the kernel as a classified failure.
#[tokio::test]
async fn start_reports_resume_rejection() {
    let dir = tempfile::tempdir().unwrap();
    let script = format!(
        "#!/bin/sh\nread a\nread b\ncat {}\necho 'No conversation found with session ID: x' >&2\nexit 1\n",
        s(&testdata("claude-2.1.292-resume-not-found.result.json"))
    );
    let bin = fake(dir.path(), &script);
    let mut r =
        start(&bin, StartSpec { resume_ref: "00000000-0000-4000-8000-000000000000".into(), ..spec(dir.path()) }).await;
    let e = r.turn().await.pop().unwrap();
    let f = e.failure.as_ref();
    assert!(
        e.is_error
            && f.is_some_and(|f| f.kind == FailureKind::FAILURE_KIND_RESUME_REJECTED)
            && e.text.contains("No conversation found"),
        "turn: {e:?}"
    );
    r.close().await;
}

/// `TestRejectedRateLimitIsQuotaUntilReset`: a turn whose
/// rate_limit_event rejected the request fails as a used-up quota until
/// the window resets, its 429 too; one without such an event keeps its
/// kind and has no reset time.
#[tokio::test]
async fn rejected_rate_limit_is_quota_until_reset() {
    let reset = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_secs() + 3 * 3600;
    for (name, lines, kind, after) in [
        (
            "quota",
            format!(
                r#"{{"type":"rate_limit_event","rate_limit_info":{{"status":"rejected","resetsAt":{reset},"rateLimitType":"five_hour"}}}}
{{"type":"result","subtype":"success","is_error":true,"result":"You've hit your limit · resets 5pm"}}"#
            ),
            FailureKind::FAILURE_KIND_QUOTA,
            true,
        ),
        (
            "429",
            format!(
                r#"{{"type":"rate_limit_event","rate_limit_info":{{"status":"rejected","resetsAt":{reset},"rateLimitType":"seven_day"}}}}
{{"type":"result","subtype":"success","is_error":true,"api_error_status":429,"result":"API Error: 429 rate_limit_error"}}"#
            ),
            FailureKind::FAILURE_KIND_QUOTA,
            true,
        ),
        (
            "burst",
            r#"{"type":"rate_limit_event","rate_limit_info":{"status":"allowed_warning","resetsAt":1,"rateLimitType":"five_hour"}}
{"type":"result","subtype":"success","is_error":true,"api_error_status":429,"result":"API Error: 429 rate_limit_error"}"#
                .to_string(),
            FailureKind::FAILURE_KIND_RATE_LIMIT,
            false,
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("out.jsonl");
        std::fs::write(&out, lines + "\n").unwrap();
        let bin = fake(dir.path(), &format!("#!/bin/sh\nread init\nread prompt\ncat {}\nsleep 1\n", s(&out)));
        let mut r = start(&bin, spec(dir.path())).await;
        let e = r.turn().await.pop().unwrap();
        let f = e.failure.clone().unwrap_or_else(|| panic!("{name}: turn {e:?}"));
        assert_eq!(f.kind, kind, "{name}");
        let got = f.retry_after;
        assert!(
            after == !got.is_zero()
                && got <= Duration::from_secs(3 * 3600 + 1)
                && (!after || got >= Duration::from_secs(3 * 3600 - 60)),
            "{name}: retry after {got:?}"
        );
        r.close().await;
    }
}

/// `TestInitReportsModel`: Claude Code's init line names the session and
/// the model it runs on; it does not name the reasoning effort.
#[tokio::test]
async fn init_reports_model() {
    let dir = tempfile::tempdir().unwrap();
    let bin = fake(
        dir.path(),
        "#!/bin/sh\nread init\nread prompt\necho '{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"c1e9\",\"model\":\"claude-haiku-5-5\",\"per_turn_effort_active\":true}'\nsleep 1\n",
    );
    let mut r = start(&bin, StartSpec { model: "haiku".into(), ..spec(dir.path()) }).await;
    let e = r.next().await;
    assert!(
        e.kind == EventKind::Ref && e.r#ref == "c1e9" && e.model == "claude-haiku-5-5" && e.effort.is_empty(),
        "first event: {e:?}"
    );
    r.close().await;
}

fn result(text: &str, input: u64, output: u64) -> String {
    format!(
        r#"echo '{{"type":"result","subtype":"success","result":"{text}","usage":{{"input_tokens":{input},"output_tokens":{output}}}}}'"#
    ) + "\n"
}

/// `TestSteerAfterLastToolIsOneTurn`: a message steered after Claude
/// finished the turn's model calls is run as one more Claude turn (two
/// results): Aide reports one turn, ending with the last result.
#[tokio::test]
async fn steer_after_last_tool_is_one_turn() {
    let dir = tempfile::tempdir().unwrap();
    let script = "#!/bin/sh\nread init\nread prompt\n".to_string()
        + &replay("hi")
        + &say("first")
        + "read steer\n"
        + &result("first", 3, 2)
        + &replay("more")
        + &say("second")
        + &result("second", 3, 2)
        + "sleep 1\n";
    let bin = fake(dir.path(), &script);
    let mut r = start(&bin, spec(dir.path())).await;
    while r.next().await.kind != EventKind::AgentMessage {}
    r.session.steer(Input { text: "more".into(), ..Default::default() }).await.unwrap();
    let mut msgs = Vec::new();
    loop {
        let e = r.next().await;
        if e.kind == EventKind::AgentMessage {
            msgs.push(e.text.clone());
        }
        if e.kind == EventKind::TurnCompleted {
            assert!(
                e.text == "second" && !e.is_error && e.usage.input_tokens == 6 && msgs.len() == 1,
                "turn: {e:?}, messages {msgs:?}"
            );
            break;
        }
    }
    if let Ok(Some(e)) = tokio::time::timeout(Duration::from_millis(300), r.events.recv()).await {
        panic!("event after the turn: {e:?}");
    }
    assert!(
        r.session.steer(Input { text: "late".into(), ..Default::default() }).await.is_err(),
        "steer between turns must fail"
    );
    r.close().await;
}

/// `TestTurnContextIsLastRequest`: a turn's result adds up all its model
/// requests; how full the context is comes from the main conversation's
/// last request alone.
#[tokio::test]
async fn turn_context_is_last_request() {
    let dir = tempfile::tempdir().unwrap();
    let say = |input: u64, create: u64, read: u64, parent: &str| {
        format!(
            r#"echo '{{"type":"assistant","message":{{"content":[{{"type":"text","text":"x"}}],"usage":{{"input_tokens":{input},"cache_creation_input_tokens":{create},"cache_read_input_tokens":{read},"output_tokens":7}}}},"parent_tool_use_id":{parent}}}'"#
        ) + "\n"
    };
    let script = "#!/bin/sh\nread init\nread prompt\n".to_string()
        + &say(5, 1000, 60000, "null")
        + &say(3, 200, 61000, "null")
        + &say(9, 9000, 0, r#""toolu_1""#)
        + r#"echo '{"type":"result","subtype":"success","result":"x","usage":{"input_tokens":17,"cache_creation_input_tokens":10200,"cache_read_input_tokens":121000,"output_tokens":21}}'"#
        + "\nsleep 1\n";
    let bin = fake(dir.path(), &script);
    let mut r = start(&bin, spec(dir.path())).await;
    let e = r.turn().await.pop().unwrap();
    assert!(e.usage.input_tokens == 131217 && e.usage.context_tokens == 61203, "usage {:?}", e.usage);
    r.close().await;
}

/// `TestCompactBoundaryIsCompacted`: a compact_boundary line is the
/// session's context compacted: one event, before what the turn says
/// after it; a subagent's is its own.
#[tokio::test]
async fn compact_boundary_is_compacted() {
    let dir = tempfile::tempdir().unwrap();
    let script = "#!/bin/sh\nread init\nread prompt\n".to_string()
        + r#"echo '{"type":"system","subtype":"compact_boundary","compact_metadata":{"trigger":"auto","pre_tokens":180000},"parent_tool_use_id":"toolu_1"}'"#
        + "\n"
        + r#"echo '{"type":"system","subtype":"compact_boundary","compact_metadata":{"trigger":"auto","pre_tokens":190000}}'"#
        + "\n"
        + &say("after")
        + &result("after", 1, 1)
        + "sleep 1\n";
    let bin = fake(dir.path(), &script);
    let mut r = start(&bin, spec(dir.path())).await;
    let ks: Vec<EventKind> = r
        .turn()
        .await
        .iter()
        .map(|e| e.kind)
        .filter(|k| matches!(k, EventKind::Compacted | EventKind::AgentMessage))
        .collect();
    assert_eq!(ks, [EventKind::Compacted, EventKind::AgentMessage]);
    r.close().await;
}

/// `TestAskUserQuestion`: AskUserQuestion arrives as a permission request
/// (with Aide as the permission host); the answer goes back as the tool's
/// input with answers keyed by question text.
#[tokio::test]
async fn ask_user_question() {
    let dir = tempfile::tempdir().unwrap();
    let ask = r#"{"type":"control_request","request_id":"perm-1","request":{"subtype":"can_use_tool","tool_name":"AskUserQuestion","tool_use_id":"tu1","input":{"questions":[{"question":"Which color?","header":"Color","multiSelect":false,"options":[{"label":"Red","description":"warm"},{"label":"Blue","description":"cool"}]}]}}}"#;
    let script = "#!/bin/sh\nread init\nread prompt\n".to_string()
        + &replay("hi")
        + &format!("echo '{ask}'\nread resp\n")
        + r#"case "$resp" in *'"behavior":"allow"'*'"answers":{"Which color?":"Blue, deep"}'*) r=ok;; *) r=bad;; esac"#
        + "\n"
        + r#"echo '{"type":"result","subtype":"success","result":"'$r'"}'"#
        + "\nsleep 1\n";
    let bin = fake(dir.path(), &script);
    let mut r = start(&bin, spec(dir.path())).await;
    loop {
        let e = r.next().await;
        match e.kind {
            EventKind::Question => {
                let q = e.question.unwrap();
                let it = &q.items[0];
                assert!(
                    q.items.len() == 1
                        && it.header == "Color"
                        && it.text == "Which color?"
                        && it.options.len() == 2
                        && it.allow_other,
                    "question: {q:?}"
                );
                let reply = Reply {
                    answers: vec![Answer { item_id: "1".into(), selected: vec!["Blue".into()], text: "deep".into() }],
                    ..Default::default()
                };
                r.session.answer(&q.id, reply).await.unwrap();
            }
            EventKind::TurnCompleted => {
                assert_eq!(e.text, "ok", "the CLI got the wrong answer");
                break;
            }
            _ => {}
        }
    }
    r.close().await;
}

/// `TestDraftsAddUpToMessage`: with --include-partial-messages the reply
/// streams as drafts that add up to the assistant message; a subagent's
/// deltas are not the reply.
#[tokio::test]
async fn drafts_add_up_to_message() {
    let dir = tempfile::tempdir().unwrap();
    let delta = |text: &str, parent: &str| {
        format!(
            r#"echo '{{"type":"stream_event","event":{{"type":"content_block_delta","index":0,"delta":{{"type":"text_delta","text":"{text}"}}}},"parent_tool_use_id":{parent}}}'"#
        ) + "\n"
    };
    let script = "#!/bin/sh\nread init\nread prompt\n".to_string()
        + r#"echo '{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}},"parent_tool_use_id":null}'"#
        + "\n"
        + &delta("Hel", "null")
        + &delta("sub", r#""toolu_1""#)
        + &delta("lo", "null")
        + &say("Hello")
        + &result("Hello", 3, 2)
        + "sleep 1\n";
    let bin = fake(dir.path(), &script);
    let mut r = start(&bin, spec(dir.path())).await;
    let (mut drafts, mut msg) = (String::new(), String::new());
    while msg.is_empty() {
        let e = r.next().await;
        match e.kind {
            EventKind::AgentDraft => drafts.push_str(&e.text),
            EventKind::AgentMessage => msg = e.text,
            _ => {}
        }
    }
    assert_eq!((drafts.as_str(), msg.as_str()), ("Hello", "Hello"));
    r.close().await;
}

/// `TestStartEarlyExitPreservesAuthFailure` (工单 #126): a Claude Code that
/// refuses to start and exits before it read its input still gives its
/// structured failure, or its stderr when it gave none, not a broken pipe.
#[tokio::test]
async fn start_early_exit_preserves_auth_failure() {
    let auth =
        r#"echo '{"type":"result","subtype":"success","is_error":true,"result":"Not logged in · Please run /login"}'"#;
    for (name, script, loops, want_auth) in [
        ("exit before reading stdin", format!("#!/bin/sh\n{auth}\nexit 1\n"), 20, true),
        ("exit after init line", format!("#!/bin/sh\nread first\n{auth}\nexit 1\n"), 30, true),
        ("stderr only", "#!/bin/sh\necho 'fatal: missing config' >&2\nexit 1\n".to_string(), 10, false),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let bin = fake(dir.path(), &script);
        for i in 0..loops {
            let work = tempfile::tempdir().unwrap();
            let fut = start(
                &bin,
                StartSpec { work_dir: s(work.path()), prompt: "fix the header".into(), ..Default::default() },
            );
            let mut r = tokio::time::timeout(Duration::from_secs(10), fut).await.expect("start in time");
            let got_auth = r.all().await.iter().any(|e| {
                e.kind == EventKind::TurnCompleted
                    && e.failure.as_ref().is_some_and(|f| f.kind == FailureKind::FAILURE_KIND_AUTH)
            });
            r.session.done().wait().await;
            let err = r.session.err();
            assert_eq!(got_auth, want_auth, "{name} {i}: auth failure (process err {err:?})");
            if !want_auth {
                assert!(
                    err.is_some_and(|e| e.to_string().contains("fatal: missing config")),
                    "{name} {i}: stderr detail"
                );
            }
        }
    }
}

/// `TestP01StartEndsWithContextWhileWriteStuck` (工单 #239 P-01): Start
/// given up while Claude does not read stdin and the first prompt is
/// larger than the pipe holds ends, and so does the process.
#[tokio::test]
async fn start_given_up_while_write_stuck() {
    let dir = tempfile::tempdir().unwrap();
    let pid = dir.path().join("pid");
    let bin = fake(dir.path(), &format!("#!/bin/sh\necho $$ > {}\nexec sleep 1000\n", s(&pid)));
    let p = Provider::with_binary(&bin);
    let fut = p.start(StartSpec { prompt: "x".repeat(1 << 20), ..spec(dir.path()) });
    assert!(tokio::time::timeout(Duration::from_millis(500), fut).await.is_err(), "Start succeeded while stuck");
    let pid: i32 = std::fs::read_to_string(&pid).unwrap().trim().parse().unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    // SAFETY: kill with signal 0 only asks whether the process is there.
    while unsafe { libc::kill(pid, 0) } == 0 {
        assert!(tokio::time::Instant::now() < deadline, "the process outlived the given-up Start");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// `TestPL01SteeredMessageAfterErrorResult` (工单 #239 P-L01): a message
/// steered into a turn whose first request then fails still runs in that
/// turn, so the turn ends with its result.
#[tokio::test]
async fn steered_message_after_error_result() {
    let dir = tempfile::tempdir().unwrap();
    let script = "#!/bin/sh\nread init\nread prompt\n".to_string()
        + &replay("hi")
        + &say("first")
        + "read steer\n"
        + r#"echo '{"type":"result","subtype":"success","is_error":true,"result":"API Error: 500","usage":{"input_tokens":1,"output_tokens":1}}'"#
        + "\n"
        + &replay("more")
        + &result("second", 3, 2)
        + "sleep 1\n";
    let bin = fake(dir.path(), &script);
    let mut r = start(&bin, spec(dir.path())).await;
    let mut turns = Vec::new();
    while let Some(e) = r.events.recv().await {
        if e.kind == EventKind::AgentMessage && e.text == "first" {
            r.session.steer(Input { text: "more".into(), ..Default::default() }).await.unwrap();
        }
        if e.kind == EventKind::TurnCompleted {
            turns.push(e);
        }
    }
    assert!(
        turns.len() == 1 && turns[0].text == "second" && !turns[0].is_error && turns[0].usage.input_tokens == 4,
        "turns: {turns:?}"
    );
}

/// `TestPL03EventsKeptWhenAgentExitsBeforeRead` and
/// `TestPL03OutputKeptWhileReaderBehindPastDrain` (工单 #239 P-L03): all
/// of an ended agent's output reaches a reader that was behind, the
/// turn's result last.
#[tokio::test]
async fn events_kept_when_agent_exits_before_read() {
    for (n, text, wait_done) in [(400, "line".to_string(), true), (300, "x".repeat(1000), false)] {
        let dir = tempfile::tempdir().unwrap();
        let script = "#!/bin/sh\nread init\nread prompt\n".to_string()
            + &replay("hi")
            + &format!(
                r#"i=0; while [ $i -lt {n} ]; do echo '{{"type":"assistant","message":{{"content":[{{"type":"text","text":"{text}"}}]}}}}'; i=$((i+1)); done"#
            )
            + "\n"
            + &result("done", 1, 1);
        let bin = fake(dir.path(), &script);
        let mut r = start(&bin, spec(dir.path())).await;
        if wait_done {
            tokio::time::timeout(Duration::from_secs(10), r.session.done().wait()).await.expect("the agent ended");
        } else {
            // The reader is behind: the agent ends meanwhile, and more than
            // the drain passes.
            tokio::time::sleep(Duration::from_secs(4)).await;
        }
        let all = r.all().await;
        let msgs = all.iter().filter(|e| e.kind == EventKind::AgentMessage).count();
        let last = all.last().unwrap();
        assert!(
            msgs == n && last.kind == EventKind::TurnCompleted && last.text == "done",
            "{msgs} messages, last {last:?}"
        );
    }
}

fn hook(id: &str, tool: &str, input: &str, out: &Path) -> String {
    format!(
        r#"echo '{{"type":"control_request","request_id":"{id}","request":{{"subtype":"hook_callback","callback_id":"gate","input":{{"tool_name":"{tool}","tool_input":{input},"tool_use_id":"{id}"}}}}}}'"#
    ) + &format!("\nread r; echo \"$r\" >> {}\n", s(out))
}

fn lines_of(p: &Path) -> Vec<String> {
    std::fs::read_to_string(p).unwrap_or_default().trim().lines().map(String::from).collect()
}

/// `TestModes` (工单 #180 C): the preset chosen is what Aide's gate
/// enforces on its tool calls, and set_mode changes it from the next call
/// on; a mode it does not offer is refused.
#[tokio::test]
async fn presets_gate_the_calls() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("decisions");
    let x = s(&dir.path().join("x.txt"));
    let script = "#!/bin/sh\nread init\nread prompt\n".to_string()
        + &hook("a", "Bash", r#"{"command":"ls"}"#, &out)
        + &hook("b", "Write", &format!(r#"{{"file_path":"{x}"}}"#), &out)
        + &hook("c", "Read", &format!(r#"{{"file_path":"{x}"}}"#), &out)
        + "sleep 1\n"
        + &hook("d", "Bash", r#"{"command":"ls"}"#, &out)
        + &result("ok", 1, 1)
        + "sleep 1\n";
    let bin = fake(dir.path(), &script);
    for (mode, then, want) in [
        ("", "", ["allow", "allow", "allow", "allow"]),
        ("danger-full-access", "", ["allow", "allow", "allow", "allow"]),
        ("workspace-write", "", ["deny", "allow", "allow", "deny"]),
        ("read-only", "", ["deny", "deny", "allow", "deny"]),
        ("read-only", "danger-full-access", ["deny", "deny", "allow", "allow"]),
    ] {
        let _ = std::fs::remove_file(&out);
        let mut r = start(&bin, StartSpec { mode: mode.into(), ..spec(dir.path()) }).await;
        if !then.is_empty() {
            tokio::time::sleep(Duration::from_millis(300)).await; // after a–c, before d
            r.set_mode(then).await;
        }
        r.turn().await;
        let got: Vec<&str> =
            lines_of(&out).iter().map(|l| if l.contains(r#""deny""#) { "deny" } else { "allow" }).collect();
        assert_eq!(got, want, "mode {mode:?} then {then:?}");
        r.close().await;
    }
    let p = Provider::with_binary(&bin);
    assert!(p.start(StartSpec { mode: "yolo".into(), ..spec(dir.path()) }).await.is_err(), "a mode it does not offer");
}

/// A side chat forks the conversation it is given and can change nothing,
/// whatever mode it is told: the gate refuses all but reads, Claude Code is
/// not let past its own permissions, and what it asks for is refused. A
/// command of Claude Code's is only words.
#[tokio::test]
async fn side_chat_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (out, args_file) = (dir.path().join("out"), dir.path().join("args"));
    let script = format!("#!/bin/sh\necho \"$@\" > {}\nread init\nread prompt\n", s(&args_file))
        + &format!("echo \"$prompt\" > {}\n", s(&dir.path().join("prompt")))
        + &hook("a", "Bash", r#"{"command":"ls"}"#, &out)
        + &hook("b", "Write", r#"{"file_path":"x.txt"}"#, &out)
        + &hook("c", "mcp__aide__message_send", "{}", &out)
        + &hook("d", "Read", r#"{"file_path":"x.txt"}"#, &out)
        + r#"echo '{"type":"control_request","request_id":"p1","request":{"subtype":"can_use_tool","tool_name":"Write","input":{}}}'"#
        + &format!("\nread r; echo \"$r\" >> {}\n", s(&out))
        + &result("ok", 1, 1)
        + "sleep 1\n";
    let bin = fake(dir.path(), &script);
    let side = StartSpec {
        side: true,
        fork_ref: "main".into(),
        mode: "danger-full-access".into(),
        prompt: "/compact".into(),
        ..spec(dir.path())
    };
    let mut r = start(&bin, side).await;
    r.turn().await;
    let a = std::fs::read_to_string(&args_file).unwrap();
    assert!(
        a.contains("--permission-mode default") && a.contains("--resume main --fork-session") && !a.contains("skip"),
        "args: {a}"
    );
    let got: Vec<bool> = lines_of(&out).iter().map(|l| !l.contains(r#""deny""#)).collect();
    assert_eq!(got, [false, false, false, true, false], "allowed: {:?}", lines_of(&out));
    let prompt = std::fs::read_to_string(dir.path().join("prompt")).unwrap();
    assert!(prompt.contains("The owner asks: /compact"), "{prompt}");
    r.close().await;
}

/// `TestNativeModeSession` (工单 #200): a session in one of Claude Code's
/// own modes starts it in that mode; Aide's hook has no say on a call
/// within the ceiling, and refuses one past it; what Claude Code asks is
/// asked of the person, and the answer goes back; the mode Claude Code
/// says it changed to is the session's; a change of mode while it runs is
/// told to Claude Code, a preset as bypass.
#[tokio::test]
async fn native_mode_session() {
    let dir = tempfile::tempdir().unwrap();
    let (out, args_file) = (dir.path().join("out"), dir.path().join("args"));
    let ok = s(&dir.path().join("ok.txt"));
    let script = format!("#!/bin/sh\necho \"$@\" > {}\nread init\n", s(&args_file))
        + r#"mode=$(echo "$@" | sed -n 's/.*--permission-mode \([a-zA-Z]*\).*/\1/p')"#
        + "\n"
        + r#"echo '{"type":"system","subtype":"init","session_id":"s1","model":"m","permissionMode":"'$mode'"}'"#
        + "\nread prompt\n"
        + &replay("hi")
        + &hook("a", "Read", &format!(r#"{{"file_path":"{}"}}"#, s(&dir.path().join("x.txt"))), &out)
        + &hook("b", "Write", r#"{"file_path":"/elsewhere/x.txt"}"#, &out)
        + &format!(
            r#"echo '{{"type":"control_request","request_id":"p1","request":{{"subtype":"can_use_tool","tool_name":"Write","input":{{"file_path":"{ok}"}},"title":"Claude wants to write ok.txt","decision_reason":"\u001b[1mModify workspace file\u001b[0m"}}}}'"#
        )
        + "\n"
        + &format!("read r; echo \"$r\" >> {}\n", s(&out))
        + r#"echo '{"type":"system","subtype":"status","status":null,"permissionMode":"default"}'"#
        + "\n"
        + &result("ok", 1, 1)
        + &format!("while read r; do echo \"$r\" >> {}; done\n", s(&out));
    let bin = fake(dir.path(), &script);
    let mut r =
        start(&bin, StartSpec { mode: "acceptEdits".into(), ceiling: "workspace-write".into(), ..spec(dir.path()) })
            .await;
    let (mut modes, mut calls, mut q): (Vec<String>, Vec<_>, Option<Question>) = (vec![], vec![], None);
    loop {
        let e = r.next().await;
        match e.kind {
            EventKind::Ref => modes.push(e.mode.clone()),
            EventKind::ToolCall => calls.push(e.decision.clone().unwrap()),
            EventKind::Question => {
                let qq = e.question.clone().unwrap();
                let reply = Reply {
                    answers: vec![Answer {
                        item_id: "1".into(),
                        selected: vec![PERM_ALLOW.into()],
                        ..Default::default()
                    }],
                    ..Default::default()
                };
                r.session.answer(&qq.id, reply).await.unwrap();
                q = Some(qq);
            }
            EventKind::TurnCompleted => break,
            _ => {}
        }
    }
    let a = std::fs::read_to_string(&args_file).unwrap();
    assert!(
        a.contains("--permission-mode acceptEdits --allow-dangerously-skip-permissions")
            && !a.contains("--dangerously-skip-permissions --"),
        "args: {a}"
    );
    // init said acceptEdits, as chosen: nothing to change; then default.
    assert_eq!(modes, ["", "default"]);
    assert!(
        calls.len() == 2
            && calls[0].allow
            && !calls[1].allow
            && calls[1].reason.contains("outside the session workspace"),
        "decisions: {calls:?}"
    );
    let q = q.expect("a question");
    assert!(
        q.items[0].text == "Claude wants to write ok.txt\nModify workspace file"
            && q.items[0].options[0].label == PERM_ALLOW,
        "question: {q:?}"
    );
    // Now in a preset: Claude Code is told to bypass, Aide's gate deciding;
    // another preset: nothing to tell it.
    r.set_mode("read-only").await;
    r.set_mode("danger-full-access").await;
    r.set_mode("plan").await;
    let mut lines = Vec::new();
    for _ in 0..100 {
        lines = lines_of(&out);
        if lines.len() >= 5 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(lines.len(), 5, "written: {lines:?}");
    assert!(lines[0].contains(r#""response":{}"#), "hook within the ceiling took a side: {}", lines[0]);
    assert!(lines[1].contains(r#""permissionDecision":"deny""#), "hook past the ceiling: {}", lines[1]);
    assert!(
        lines[2].contains(r#""behavior":"allow""#)
            && lines[2].contains(r#""request_id":"p1""#)
            && lines[2].contains(&format!(r#""file_path":"{ok}""#)),
        "answer: {}",
        lines[2]
    );
    assert!(
        lines[3].contains(r#""subtype":"set_permission_mode""#) && lines[3].contains(r#""mode":"bypassPermissions""#),
        "to a preset: {}",
        lines[3]
    );
    assert!(lines[4].contains(r#""mode":"plan""#), "to plan: {}", lines[4]);
    r.close().await;
}

/// `TestPermissionDenied`: Deny, or text typed instead, refuses the call,
/// the text telling Claude what to do instead; a question left unanswered
/// (declined) refuses it too.
#[tokio::test]
async fn permission_denied() {
    for (reply, want) in [
        (
            Reply {
                answers: vec![Answer { item_id: "1".into(), selected: vec![PERM_DENY.into()], ..Default::default() }],
                ..Default::default()
            },
            r#""message":"The person did not allow this.""#,
        ),
        (
            Reply {
                answers: vec![Answer {
                    item_id: "1".into(),
                    text: "use git clean instead".into(),
                    ..Default::default()
                }],
                ..Default::default()
            },
            r#""message":"use git clean instead""#,
        ),
        (
            Reply { declined: true, message: "nobody answered".into(), ..Default::default() },
            r#""message":"nobody answered""#,
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("out");
        let script = "#!/bin/sh\nread init\nread prompt\n".to_string()
            + r#"echo '{"type":"control_request","request_id":"p1","request":{"subtype":"can_use_tool","tool_name":"ExitPlanMode","input":{"plan":"1. do it"}}}'"#
            + &format!("\nread r; echo \"$r\" >> {}\n", s(&out))
            + &result("ok", 1, 1)
            + "sleep 1\n";
        let bin = fake(dir.path(), &script);
        let mut r = start(&bin, StartSpec { mode: "plan".into(), ..spec(dir.path()) }).await;
        loop {
            let e = r.next().await;
            if let Some(q) = &e.question {
                assert!(q.items[0].header == "Plan" && q.items[0].text.contains("1. do it"), "plan question: {q:?}");
                r.session.answer(&q.id, reply.clone()).await.unwrap();
            }
            if e.kind == EventKind::TurnCompleted {
                break;
            }
        }
        r.close().await;
        let b = std::fs::read_to_string(&out).unwrap();
        assert!(b.contains(r#""behavior":"deny""#) && b.contains(want), "reply {reply:?}: {b}");
    }
}

/// `TestNativeModeCanUseToolGateAndSetModeControlResponse`: in a native
/// mode a call past the ceiling is refused without asking; an Allow given
/// after the mode tightened is checked again and refused; a refused
/// set_permission_mode keeps the mode, a confirmed one takes it.
#[tokio::test]
async fn native_mode_gate_and_set_mode_response() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("out");
    let o = s(&out);
    let id =
        |n: &str| format!(r#"req{n}=$(printf '%s' "$r{n}" | sed -n 's/.*"request_id":"\([^"]*\)".*/\1/p')"#) + "\n";
    let script = "#!/bin/sh\nread init\nread prompt\n".to_string()
        + r#"echo '{"type":"control_request","request_id":"p-bash","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"id"}}}'"#
        + &format!("\nread r1; echo \"$r1\" >> {o}\n")
        + &format!(
            r#"echo '{{"type":"control_request","request_id":"p-write","request":{{"subtype":"can_use_tool","tool_name":"Write","input":{{"file_path":"{}"}}}}}}'"#,
            s(&dir.path().join("a.txt"))
        )
        + &format!("\nread r2; echo \"$r2\" >> {o}\n")
        + &format!("read r3; echo \"$r3\" >> {o}\n")
        + &id("3")
        + &format!("read r4; echo \"$r4\" >> {o}\n")
        + &id("4")
        + r#"echo '{"type":"control_response","response":{"subtype":"error","request_id":"'$req4'","error":"unsupported"}}'"#
        + &format!("\nread r5; echo \"$r5\" >> {o}\n")
        + &id("5")
        + r#"echo '{"type":"control_response","response":{"subtype":"success","request_id":"'$req5'","response":{}}}'"#
        + "\n"
        + &result("ok", 1, 1)
        + "sleep 1\n";
    let bin = fake(dir.path(), &script);
    let mut r =
        start(&bin, StartSpec { mode: "acceptEdits".into(), ceiling: "workspace-write".into(), ..spec(dir.path()) })
            .await;
    let e = r.next().await;
    assert_eq!(e.kind, EventKind::Question, "the in-workspace Write asked (after Bash refused): {e:?}");
    let q = e.question.unwrap();
    // Tightened to read-only before Allow: still refused on the wire.
    r.set_mode("read-only").await;
    let allow = Reply {
        answers: vec![Answer { item_id: "1".into(), selected: vec![PERM_ALLOW.into()], ..Default::default() }],
        ..Default::default()
    };
    r.session.answer(&q.id, allow).await.unwrap();
    // To plan: the fake refuses the first time.
    r.set_mode("plan").await;
    for _ in 0..250 {
        if r.claude().pending_mode().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(r.claude().mode_now(), "read-only", "a refused set_permission_mode must keep read-only");
    // Again: confirmed, the mode is plan.
    r.set_mode("plan").await;
    r.turn().await;
    assert_eq!(r.claude().mode_now(), "plan", "a confirmed set_permission_mode takes plan");
    let text = std::fs::read_to_string(&out).unwrap();
    assert!(
        text.contains(r#""request_id":"p-bash""#) && text.contains(r#""behavior":"deny""#),
        "p-bash refused: {text}"
    );
    assert!(
        text.contains(r#""request_id":"p-write""#) && !text.contains(r#""behavior":"allow""#),
        "p-write checked again and refused: {text}"
    );
    r.close().await;
}

/// Reads titles until want have come.
async fn titles(r: &mut Run, want: usize) -> Vec<Event> {
    let mut got = Vec::new();
    while got.len() < want {
        let e = r.next().await;
        if e.kind == EventKind::Title {
            got.push(e);
        }
    }
    got
}

#[derive(serde::Deserialize, Default)]
#[serde(default)]
struct Req {
    r#type: String,
    request: Value,
}

/// `TestClaudeRenamesAreFollowed`: Claude Code's renames are the session's
/// title: not the title it says as it starts, before it answers
/// initialize, nor the echo of a rename Aide asked for; a title Aide holds
/// that is not its default goes to it before the first prompt.
#[tokio::test]
async fn renames_are_followed() {
    let dir = tempfile::tempdir().unwrap();
    let d = s(dir.path());
    let script = "#!/bin/sh\n".to_string()
        + r#"echo '{"type":"system","subtype":"session_title_changed","title":"它存着的旧名"}'"#
        + "\nread init\n"
        + r#"echo '{"type":"control_response","response":{"subtype":"success","request_id":"aide-init","response":{}}}'"#
        + &format!("\nread rename\necho \"$rename\" > {d}/start-rename\n")
        + r#"echo '{"type":"system","subtype":"session_title_changed","title":"起的名"}'"#
        + "\nread prompt\n"
        + r#"echo '{"type":"system","subtype":"session_title_changed","title":"它改的名"}'"#
        + "\n"
        + &result("ok", 1, 1)
        + &format!("read rename\necho \"$rename\" > {d}/rename\n")
        + r#"echo '{"type":"system","subtype":"session_title_changed","title":"所有者改的名"}'"#
        + "\n"
        + r#"echo '{"type":"system","subtype":"session_title_changed","title":"又改的名"}'"#
        + "\nsleep 2\n";
    let bin = fake(dir.path(), &script);
    let mut r = start(&bin, StartSpec { title: "起的名".into(), ..spec(dir.path()) }).await;
    let got = titles(&mut r, 1).await;
    assert!(got[0].text == "它改的名" && !got[0].generated, "first title {:?}", got[0]);
    r.session.as_titler().unwrap().set_title("所有者改的名").await.unwrap();
    let got = titles(&mut r, 1).await;
    assert!(got[0].text == "又改的名" && !got[0].generated, "title after the owner's {:?}", got[0]);
    for (file, want) in [("start-rename", "起的名"), ("rename", "所有者改的名")] {
        let b = std::fs::read_to_string(dir.path().join(file)).unwrap();
        let q: Req = serde_json::from_str(&b).unwrap_or_default();
        assert!(
            q.r#type == "control_request"
                && q.request["subtype"] == "rename_session"
                && q.request["title"] == want
                && q.request["source"] == "host",
            "{file}: {b}"
        );
    }
    r.close().await;
}

/// `TestClaudeMadeUpTitle`: a new session Aide titled by default asks
/// Claude Code for the title it makes up from the first prompt, after that
/// prompt; it comes as a generated title.
#[tokio::test]
async fn made_up_title() {
    let dir = tempfile::tempdir().unwrap();
    let script = "#!/bin/sh\nread init\n".to_string()
        + r#"echo '{"type":"control_response","response":{"subtype":"success","request_id":"aide-init","response":{}}}'"#
        + &format!("\nread prompt\nread ask\necho \"$ask\" > {}/ask\n", s(dir.path()))
        + r#"echo '{"type":"control_response","response":{"subtype":"success","request_id":"aide-title","response":{"title":"登录页按钮改蓝"}}}'"#
        + "\n"
        + &result("ok", 1, 1)
        + "sleep 2\n";
    let bin = fake(dir.path(), &script);
    let prompt = "把登录页的按钮颜色改成蓝色，并补上测试";
    let mut r =
        start(&bin, StartSpec { prompt: prompt.into(), title: prompt.into(), auto_title: true, ..spec(dir.path()) })
            .await;
    let got = titles(&mut r, 1).await;
    assert!(got[0].text == "登录页按钮改蓝" && got[0].generated, "title {:?}", got[0]);
    let b = std::fs::read_to_string(dir.path().join("ask")).unwrap();
    let q: Req = serde_json::from_str(&b).unwrap_or_default();
    assert!(
        q.request["subtype"] == "generate_session_title"
            && q.request["description"] == prompt
            && q.request["persist"] == true,
        "asked {b}"
    );
    r.close().await;
}

/// `TestClaudeAsksNoTitle`: a resumed session, or a prompt too short to
/// title from, asks for none.
#[tokio::test]
async fn asks_no_title() {
    for (name, prompt, resume) in [("resumed", "把登录页的按钮颜色改成蓝色，并补上测试", "abc"), ("short", "hi", "")]
    {
        let dir = tempfile::tempdir().unwrap();
        // Everything it is sent, until its input ends.
        let bin = fake(dir.path(), &format!("#!/bin/sh\ncat > {}/in\n", s(dir.path())));
        let r = start(
            &bin,
            StartSpec { prompt: prompt.into(), resume_ref: resume.into(), auto_title: true, ..spec(dir.path()) },
        )
        .await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        r.close().await;
        r.session.done().wait().await;
        let lines = lines_of(&dir.path().join("in"));
        assert!(
            lines.len() == 2 && !lines.iter().any(|l| l.contains("generate_session_title")),
            "{name}: sent {lines:?}"
        );
    }
}

const BG_REPLAY: &str = r#"{"type":"user","message":{"role":"user","content":"hi"},"isReplay":true}"#;
const BG_STARTED: &str = r#"{"type":"assistant","message":{"content":[{"type":"text","text":"started it"}]}}"#;
const BG_LISTED: &str = r#"{"type":"system","subtype":"background_tasks_changed","tasks":[{"task_id":"b1","task_type":"local_bash","description":"verify at 21:00"},{"task_id":"w1","task_type":"monitor","description":"watcher","ambient":true},{"task_id":"s1","task_type":"local_bash","description":"of a subagent","parent_task_id":"a1"}],"session_id":"x"}"#;
const BG_RESULT: &str =
    r#"{"type":"result","subtype":"success","result":"started it","usage":{"input_tokens":1,"output_tokens":1}}"#;
const BG_ENDED: &str = r#"{"type":"system","subtype":"task_notification","task_id":"b1","status":"completed","output_file":"/tmp/b1","summary":"Background command \"verify at 21:00\" completed (exit code 0)","session_id":"x"}"#;
const BG_NONE: &str = r#"{"type":"system","subtype":"background_tasks_changed","tasks":[],"session_id":"x"}"#;
const BG_FINISHED: &str = r#"{"type":"assistant","message":{"content":[{"type":"text","text":"opened the PR"}]}}"#;
const BG_RESULT2: &str =
    r#"{"type":"result","subtype":"success","result":"opened the PR","usage":{"input_tokens":1,"output_tokens":1}}"#;

fn echo(line: &str) -> String {
    format!("echo '{line}'\n")
}

async fn bg_script(p: Provider, dir: &Path, script: &str) -> Run {
    let bin = fake(dir, &format!("#!/bin/sh\nread init\nread prompt\n{script}sleep 5\n"));
    start_with(&Provider { binary: bin, ..p }, spec(dir)).await
}

/// `TestBackgroundWorkWakesTheSession` (工单 #276): work Claude Code leaves
/// running in the background keeps its process, and the turn it begins by
/// itself when the work ends is a turn: reported before its output, with
/// what ended.
#[tokio::test]
async fn background_work_wakes_the_session() {
    let dir = tempfile::tempdir().unwrap();
    let script = echo(BG_REPLAY)
        + &echo(BG_STARTED)
        + &echo(BG_LISTED)
        + &echo(BG_RESULT)
        + "sleep 1\n"
        + &echo(BG_ENDED)
        + &echo(BG_NONE)
        + &echo(BG_FINISHED)
        + &echo(BG_RESULT2);
    let mut r = bg_script(Provider::default(), dir.path(), &script).await;
    let session = r.session.clone();
    let b = || session.as_backgrounder().unwrap().background();
    let first = r.turn().await;
    assert_eq!(kinds(&first), [EventKind::AgentMessage, EventKind::Background, EventKind::TurnCompleted], "{first:?}");
    assert_eq!(first[1].tasks, ["verify at 21:00"], "a watcher and a subagent's own are not background work");
    assert!(b(), "background false while the command runs");
    let second = r.turn().await;
    assert_eq!(
        kinds(&second),
        [EventKind::Background, EventKind::Wake, EventKind::AgentMessage, EventKind::TurnCompleted],
        "{second:?}"
    );
    assert!(second[0].tasks.is_empty() && !r.session.as_backgrounder().unwrap().background());
    assert!(second[1].text.contains(r#""verify at 21:00" completed"#), "woken by {:?}", second[1].text);
    assert!(second[3].text == "opened the PR" && !second[3].is_error, "{:?}", second[3]);
    r.close().await;
}

/// `TestAideWakesTheSessionClaudeDidNot`: should Claude Code begin no turn
/// when its background work ended, Aide begins one, saying what ended;
/// with a CLI that does not list its background work, task_started and
/// task_notification stand in for it.
#[tokio::test]
async fn aide_wakes_the_session_claude_did_not() {
    let dir = tempfile::tempdir().unwrap();
    let started = r#"{"type":"system","subtype":"task_started","task_id":"b1","description":"verify at 21:00","task_type":"local_bash","is_backgrounded":true,"session_id":"x"}"#;
    let script = echo(BG_REPLAY) + &echo(BG_STARTED) + &echo(started) + &echo(BG_RESULT) + "sleep 1\n"
        + &echo(BG_ENDED)
        // It begins nothing until it reads a message.
        + "read wake\necho \"$wake\" > \"$(dirname \"$0\")/woken\"\n"
        + &echo(r#"{"type":"user","message":{"role":"user","content":"x"},"isReplay":true}"#)
        + &echo(BG_FINISHED) + &echo(BG_RESULT2);
    let p = Provider { wake_grace: Some(Duration::from_millis(300)), ..Default::default() };
    let mut r = bg_script(p, dir.path(), &script).await;
    let first = r.turn().await;
    assert_eq!(kinds(&first), [EventKind::AgentMessage, EventKind::Background, EventKind::TurnCompleted], "{first:?}");
    assert!(r.session.as_backgrounder().unwrap().background());
    let second = r.turn().await;
    assert_eq!(
        kinds(&second),
        [EventKind::Background, EventKind::Wake, EventKind::AgentMessage, EventKind::TurnCompleted],
        "{second:?}"
    );
    let woken = std::fs::read_to_string(dir.path().join("woken")).unwrap();
    assert!(
        woken.contains("[Aide] Work you left running in the background ended") && woken.contains("verify at 21:00"),
        "Aide's message: {woken}"
    );
    assert_eq!(second[3].text, "opened the PR");
    r.close().await;
}

fn desktop_fixture(index: &Path, account: &str, org: &str) -> PathBuf {
    let dir = index.join(account).join(org);
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join(format!("local_{account}{org}.json"));
    std::fs::write(&f, r#"{"sessionId":"local_x","cliSessionId":"x"}"#).unwrap();
    std::fs::File::options()
        .write(true)
        .open(&f)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(3600))
        .unwrap();
    dir
}

/// `TestStartListsSessionInDesktop`: a new session Aide starts is listed
/// in the desktop app once Claude Code reports it started under the id
/// Aide gave it; a resumed one is already listed, and a machine without
/// the desktop app is left alone.
#[tokio::test]
async fn start_lists_session_in_desktop() {
    const ID: &str = "6f1a3c1e-6c2a-4c55-9a51-1b2f3c4d5e6f";
    async fn run(home: &Path, spec: StartSpec) {
        let dir = tempfile::tempdir().unwrap();
        let script = "#!/bin/sh\nread init\nread prompt\n".to_string()
            + &format!(r#"echo '{{"type":"system","subtype":"init","session_id":"{ID}","model":"claude-haiku-5-5"}}'"#)
            + "\n"
            + &replay("hi")
            + r#"echo '{"type":"result","subtype":"success","result":"done"}'"#
            + "\nsleep 1\n";
        let bin = fake(dir.path(), &script);
        let p = Provider {
            binary: bin,
            user_dirs: Some(UserDirs { home: s(home), ..Default::default() }),
            log: Some(Arc::new(|_, _, _| {})),
            ..Default::default()
        };
        let mut r = start_with(&p, StartSpec { prompt: "hi".into(), env: environ(), ..spec }).await;
        r.turn().await;
        r.close().await;
    }
    let setup = || {
        let home = tempfile::tempdir().unwrap();
        let acct = desktop_fixture(
            &home.path().join("Library/Application Support/Claude/claude-code-sessions"),
            "acct",
            "org",
        );
        (home, tempfile::tempdir().unwrap(), acct)
    };
    // new
    let (home, work, acct) = setup();
    let spec = StartSpec {
        work_dir: s(work.path()),
        new_ref: ID.into(),
        project: "demo".into(),
        requester: "Muse".into(),
        title: "Fix it".into(),
        ..Default::default()
    };
    run(home.path(), spec).await;
    let b = std::fs::read_to_string(acct.join(format!("local_{ID}.json"))).expect("the record");
    let rec: aide_provider::claude::DesktopRecord = serde_json::from_str(&b).unwrap();
    let real = s(&aide_base::paths::real(work.path()).unwrap());
    assert!(
        rec.cli_session_id == ID
            && rec.session_id == format!("local_{ID}")
            && rec.cwd == real
            && rec.title == "demo · Muse via Aide · Fix it"
            && rec.created_at != 0,
        "record {b}"
    );
    // resumed
    let (home, work, acct) = setup();
    run(home.path(), StartSpec { work_dir: s(work.path()), resume_ref: ID.into(), ..Default::default() }).await;
    assert!(!acct.join(format!("local_{ID}.json")).exists(), "a resumed session listed again");
    // another id
    let (home, work, acct) = setup();
    run(
        home.path(),
        StartSpec {
            work_dir: s(work.path()),
            new_ref: "00000000-0000-4000-8000-000000000000".into(),
            ..Default::default()
        },
    )
    .await;
    assert_eq!(std::fs::read_dir(&acct).unwrap().count(), 1, "listed a session Claude Code did not start");
    // no desktop app
    let (home, work) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    run(home.path(), StartSpec { work_dir: s(work.path()), new_ref: ID.into(), ..Default::default() }).await;
    assert_eq!(std::fs::read_dir(home.path()).unwrap().count(), 0, "wrote in a home without the desktop app");
}

/// `TestVersionProbeIsNoVerdict` (工单 #176): its --version failing is no
/// verdict: one that exits on it as a program does is found, its version
/// unknown, and signed in as it says; a runtime missing still says why it
/// can't run.
#[tokio::test]
async fn version_probe_is_no_verdict() {
    let dir = tempfile::tempdir().unwrap();
    let bin = fake(
        dir.path(),
        "#!/bin/sh\ncase \"$1\" in --version) echo 'error: unknown option --version' >&2; exit 2;; auth) echo '{\"loggedIn\":true}';; esac\n",
    );
    let p = Provider { user_dirs: Some(UserDirs::default()), ..Provider::with_binary(&bin) };
    let info = p.discover(Check::default()).await;
    assert!(info.available && info.version.is_empty() && info.problem == Problem::None && info.logged_in, "{info:?}");
    fake(dir.path(), "#!/usr/bin/env aide-no-such-runtime\n");
    let info = p.discover(Check::default()).await;
    assert!(!info.available && info.problem == Problem::MissingRuntime, "a runtime missing: {info:?}");
}

/// Discover's modes, models and on-purpose mark, and what it offers
/// besides: Homed, the account reading, the updater's command.
#[tokio::test]
async fn discover_offers() {
    let dir = tempfile::tempdir().unwrap();
    let bin = fake(
        dir.path(),
        "#!/bin/sh\ncase \"$1\" in --version) echo '2.1.330 (Claude Code)';; auth) echo '{\"loggedIn\":true,\"email\":\"someone@example.com\"}';; esac\n",
    );
    let p = Provider { user_dirs: Some(UserDirs::default()), ..Provider::with_binary(&bin) };
    let info = p.discover(Check::default()).await;
    assert!(info.available && info.version == "2.1.330" && info.logged_in && !info.login_unconfirmed, "{info:?}");
    assert_eq!(info.signed_in_as, "someone@example.com");
    assert!(info.models_skipped && info.models.iter().map(|m| m.id.as_str()).eq(["fable", "opus", "sonnet", "haiku"]));
    assert_eq!((info.modes.len(), info.own.mode.as_str()), (9, "danger-full-access"));
    assert!(!p.discover(Check::default().on_purpose()).await.models_skipped);
    assert_eq!(p.as_homed().unwrap().home_var(), "CLAUDE_CONFIG_DIR");
    let acct = p.as_account_reader().unwrap().read_account(Check::default(), "/elsewhere", "", true).await;
    assert!(acct.signed_in && acct.told && acct.r#as == "someone@example.com" && acct.usage.is_none(), "{acct:?}");
    assert_eq!(p.as_updater().unwrap().update_command(), (bin.clone(), vec!["update".to_string()]));
    assert!(p.signed_in("/elsewhere").await);
    let login = p.login_command("/acct").unwrap();
    assert!(login.args == ["auth", "login"] && login.env.last().unwrap() == "CLAUDE_CONFIG_DIR=/acct", "{login:?}");
    let missing =
        Provider { user_dirs: Some(UserDirs::default()), ..Provider::with_binary(s(&dir.path().join("none"))) };
    let info = missing.discover(Check::default()).await;
    assert!(!info.available && info.problem == Problem::NotFound, "{info:?}");
    assert!(missing.login_command("").is_none() && missing.logout("").await.is_err());
}

/// Images go as base64 blocks after the text; interrupt asks Claude Code
/// to stop the turn.
#[tokio::test]
async fn images_and_interrupt() {
    let dir = tempfile::tempdir().unwrap();
    let img = dir.path().join("shot.png");
    std::fs::write(&img, b"PNG!").unwrap();
    let bin = fake(dir.path(), &format!("#!/bin/sh\ncat > {}/in\n", s(dir.path())));
    let r = start(
        &bin,
        StartSpec {
            images: vec![aide_provider::Image { path: s(&img), media_type: "image/png".into() }],
            ..spec(dir.path())
        },
    )
    .await;
    r.session.interrupt().await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    r.close().await;
    let lines = lines_of(&dir.path().join("in"));
    assert_eq!(lines.len(), 3, "{lines:?}");
    let user: Value = serde_json::from_str(&lines[1]).unwrap();
    assert_eq!(
        user["message"]["content"],
        serde_json::json!([{"type": "text", "text": "hi"},
            {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "UE5HIQ=="}}])
    );
    let int: Value = serde_json::from_str(&lines[2]).unwrap();
    assert!(int["request_id"] == "aide-int-1" && int["request"]["subtype"] == "interrupt", "{int}");
    let init: Value = serde_json::from_str(&lines[0]).unwrap();
    assert_eq!(
        init["request"],
        serde_json::json!({"subtype": "initialize", "hooks": {"PreToolUse": [{"matcher": null, "hookCallbackIds": ["gate"]}]}})
    );
}
