//! codex_test.go, draft_test.go and usage_test.go's TestRateLimitsRead:
//! what a session makes of the app-server's lines, played back with cat.

use std::time::{Duration, UNIX_EPOCH};

use aide_proto::aide::session::v1::FailureKind;
use async_trait::async_trait;
use serde_json::Value;

use super::session::{Inner, not_progress};
use super::{Call, TurnError, usage_from, window_key, window_minutes};
use crate::{Error, Event, EventKind, Events, Proc, USAGE_FAILED, USAGE_NONE, Usage, UsageWindow};

/// A session reading lines from a file, as Go's tests start one on cat.
fn played(lines: &str) -> (tempfile::TempDir, std::sync::Arc<Inner>, Events) {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("out.jsonl");
    std::fs::write(&out, lines).unwrap();
    let (cat, mut args) = if cfg!(windows) { ("cmd", vec!["/c".into(), "type".into()]) } else { ("cat", vec![]) };
    args.push(out.to_string_lossy().into_owned());
    let proc = Proc::start(cat, &args, &dir.path().to_string_lossy(), None).unwrap();
    let (inner, events) = Inner::spawn(proc, None);
    (dir, inner, events)
}

async fn next(events: &mut Events) -> Event {
    match tokio::time::timeout(Duration::from_secs(10), events.recv()).await {
        Err(_) => panic!("timed out"),
        Ok(None) => panic!("events ended"),
        Ok(Some(e)) => e,
    }
}

/// `TestTurnErrorFailure`: values from the app-server schema (codex
/// app-server generate-json-schema, TurnError.codexErrorInfo).
#[test]
fn turn_error_failure() {
    use FailureKind::*;
    for (raw, want, http) in [
        (
            r#"{"message":"Your input exceeds the context window","codexErrorInfo":"contextWindowExceeded"}"#,
            FAILURE_KIND_CONTEXT_OVERFLOW,
            0,
        ),
        (r#"{"message":"You've hit your usage limit","codexErrorInfo":"usageLimitExceeded"}"#, FAILURE_KIND_QUOTA, 0),
        (r#"{"message":"rate limited","codexErrorInfo":"rateLimitExceeded"}"#, FAILURE_KIND_RATE_LIMIT, 0),
        (r#"{"message":"x","codexErrorInfo":"unauthorized"}"#, FAILURE_KIND_AUTH, 0),
        (
            r#"{"message":"stream disconnected","codexErrorInfo":{"responseStreamDisconnected":{"httpStatusCode":null}}}"#,
            FAILURE_KIND_NETWORK,
            0,
        ),
        (
            r#"{"message":"failed","codexErrorInfo":{"httpConnectionFailed":{"httpStatusCode":401}}}"#,
            FAILURE_KIND_AUTH,
            401,
        ),
        (
            r#"{"message":"failed","codexErrorInfo":{"responseTooManyFailedAttempts":{"httpStatusCode":503}}}"#,
            FAILURE_KIND_PROVIDER_ERROR,
            503,
        ),
        // No code: the message decides.
        (r#"{"message":"unexpected status 429 Too Many Requests","codexErrorInfo":null}"#, FAILURE_KIND_RATE_LIMIT, 0),
        (r#"{"message":"something","codexErrorInfo":"other"}"#, FAILURE_KIND_UNKNOWN, 0),
        // A turn that cannot take input.
        (
            r#"{"message":"x","codexErrorInfo":{"activeTurnNotSteerable":{"turnKind":"review"}}}"#,
            FAILURE_KIND_INVALID_REQUEST,
            0,
        ),
    ] {
        let te = TurnError::from_value(&serde_json::from_str::<Value>(raw).unwrap());
        let f = te.failure();
        assert!(f.kind == want && f.http_status == http && !f.message.is_empty(), "{raw}: {f:?}, want {want:?}/{http}");
    }
}

/// `TestTurnUsageIsTheTurns`: thread/tokenUsage/updated carries the
/// thread's running total: each turn reports its own tokens, not the total,
/// also in a process that resumed a thread whose total already holds
/// earlier turns. How full the context is is the turn's last request's
/// input.
#[tokio::test]
async fn turn_usage_is_the_turns() {
    let upd = |i: u64, o: u64, li: u64, lo: u64| {
        format!(
            r#"{{"method":"thread/tokenUsage/updated","params":{{"threadId":"t","turnId":"u","tokenUsage":{{"total":{{"totalTokens":{},"inputTokens":{i},"cachedInputTokens":0,"outputTokens":{o},"reasoningOutputTokens":0}},"last":{{"totalTokens":{},"inputTokens":{li},"cachedInputTokens":0,"outputTokens":{lo},"reasoningOutputTokens":0}},"modelContextWindow":258400}}}}}}"#,
            i + o,
            li + lo
        ) + "\n"
    };
    let started = |id: &str| format!(r#"{{"method":"turn/started","params":{{"turn":{{"id":"{id}"}}}}}}"#) + "\n";
    let done = |id: &str| {
        format!(r#"{{"method":"turn/completed","params":{{"turn":{{"id":"{id}","status":"completed"}}}}}}"#) + "\n"
    };
    // The thread had 5000/500 before this process.
    let lines = started("u1")
        + &upd(5600, 560, 600, 60)
        + &upd(6300, 640, 700, 80)
        + &done("u1")
        + &upd(6300, 640, 700, 80) // outside a turn: none of it is a turn's
        + &started("u2")
        + &upd(7100, 730, 800, 90)
        + &done("u2")
        + &started("u3")
        + &done("u3");
    let (_dir, _s, mut events) = played(&lines);
    let u = |i, o, c| Usage { input_tokens: i, output_tokens: o, context_tokens: c, ..Default::default() };
    let want = [u(1300, 140, 700), u(800, 90, 800), Usage::default()];
    let mut i = 0;
    while i < want.len() {
        let e = next(&mut events).await;
        if e.kind != EventKind::TurnCompleted {
            continue;
        }
        assert_eq!(e.usage, want[i], "turn {}", i + 1);
        i += 1;
    }
}

/// `TestNotProgress`: what Codex 0.162 sends while it cannot reach the
/// provider (it retries forever) is not progress; deltas and items are.
#[test]
fn not_progress_of_status() {
    for (m, want) in [
        ("error", true),
        ("warning", true),
        ("account/updated", true),
        ("account/rateLimits/updated", true),
        ("mcpServer/startupStatus/updated", true),
        ("remoteControl/status/changed", true),
        ("thread/status/changed", true),
        ("item/started", false),
        ("item/completed", false),
        ("turn/completed", false),
        ("item/agentMessage/delta", false),
        ("", false),
    ] {
        assert_eq!(not_progress(m), want, "not_progress({m:?})");
    }
}

/// `TestReadDoesNotDeadlockOnDraftBurst`: a burst of drafts nobody reads
/// does not hold up the answer to a call behind it.
#[cfg(unix)] // its agent is a line of sh
#[tokio::test]
async fn read_does_not_deadlock_on_draft_burst() {
    let mut b = String::new();
    for _ in 0..400 {
        b += "{\"method\":\"item/agentMessage/delta\",\"params\":{\"delta\":\"a\"}}\n";
    }
    b += "{\"id\":1,\"result\":{\"ok\":true}}\n";
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("burst.jsonl");
    std::fs::write(&out, b).unwrap();
    // The answer's slot before anything is read, as Go's test sets it.
    let proc = Proc::start(
        "sh",
        &["-c".into(), format!("sleep 0.2; cat {}", out.display())],
        &dir.path().to_string_lossy(),
        None,
    )
    .unwrap();
    let (s, _events) = Inner::spawn(proc, None);
    let rx = s.expect_answer(1);
    match tokio::time::timeout(Duration::from_secs(5), rx).await {
        Err(_) => panic!("reader deadlocked on full events before delivering the answer"),
        Ok(r) => assert!(r.unwrap().is_ok()),
    }
    s.proc.stop(Duration::from_secs(1)).await;
}

/// `TestDraftsAddUpToMessage`: the reply streams as drafts
/// (item/agentMessage/delta, as the app-server sends it) that add up to the
/// agent message of item/completed.
#[tokio::test]
async fn drafts_add_up_to_message() {
    let lines = r#"{"method":"item/started","params":{"item":{"type":"agentMessage","id":"m1","text":""}}}
{"method":"item/agentMessage/delta","params":{"threadId":"t","turnId":"u","itemId":"m1","delta":"Hel"}}
{"method":"item/agentMessage/delta","params":{"threadId":"t","turnId":"u","itemId":"m1","delta":"lo"}}
{"method":"item/completed","params":{"item":{"type":"agentMessage","id":"m1","text":"Hello"}}}
"#;
    let (_dir, _s, mut events) = played(lines);
    let (mut drafts, mut msg) = (String::new(), String::new());
    while msg.is_empty() {
        let e = next(&mut events).await;
        match e.kind {
            EventKind::AgentDraft => drafts += &e.text,
            EventKind::AgentMessage => msg = e.text,
            _ => {}
        }
    }
    assert_eq!((drafts.as_str(), msg.as_str()), ("Hello", "Hello"));
}

/// `TestCompactionToldOnce`: Codex says it compacted the context with a
/// contextCompaction item and, beside it, the older thread/compacted, in
/// either order: each compaction is told once; an older Codex's
/// thread/compacted alone is told too (工单 #292).
#[tokio::test]
async fn compaction_told_once() {
    let lines = r#"{"method":"item/started","params":{"item":{"type":"contextCompaction","id":"c1"}}}
{"method":"item/completed","params":{"item":{"type":"contextCompaction","id":"c1"}}}
{"method":"thread/compacted","params":{"threadId":"t","turnId":"u"}}
{"method":"thread/compacted","params":{"threadId":"t","turnId":"u"}}
{"method":"item/completed","params":{"item":{"type":"contextCompaction","id":"c2"}}}
{"method":"thread/compacted","params":{"threadId":"t","turnId":"u"}}
{"method":"item/completed","params":{"item":{"type":"agentMessage","id":"m1","text":"done"}}}
"#;
    let (_dir, _s, mut events) = played(lines);
    let mut compacted = 0;
    loop {
        let e = next(&mut events).await;
        match e.kind {
            EventKind::Compacted => compacted += 1,
            EventKind::AgentMessage => break,
            _ => {}
        }
    }
    assert_eq!(compacted, 3, "compactions told");
}

/// A failed turn: the error notification's failure is the turn's, told
/// once as the turn ends; a retry is told as it happens, as an error.
#[tokio::test]
async fn turn_failure_and_retries() {
    let lines = r#"{"method":"turn/started","params":{"turn":{"id":"u1"}}}
{"method":"error","params":{"error":{"message":"Reconnecting... 1/5","additionalDetails":"stream disconnected","codexErrorInfo":{"responseStreamDisconnected":{"httpStatusCode":null}}},"willRetry":true}}
{"method":"error","params":{"error":{"message":"Selected model is at capacity. Please try a different model.","codexErrorInfo":"serverOverloaded","additionalDetails":null},"willRetry":false}}
{"method":"turn/completed","params":{"turn":{"id":"u1","status":"failed"}}}
"#;
    let (_dir, _s, mut events) = played(lines);
    let e = next(&mut events).await;
    assert_eq!((e.kind, e.text.as_str()), (EventKind::Error, "Reconnecting... 1/5 stream disconnected"));
    assert_eq!(e.failure.unwrap().kind, FailureKind::FAILURE_KIND_NETWORK);
    let e = next(&mut events).await;
    assert!(e.kind == EventKind::TurnCompleted && e.is_error, "{e:?}");
    assert_eq!(e.text, "Selected model is at capacity. Please try a different model.");
    assert_eq!(e.failure.unwrap().kind, FailureKind::FAILURE_KIND_RATE_LIMIT);
}

struct Answer(Option<Value>, Option<&'static str>);

#[async_trait]
impl Call for Answer {
    async fn call(&mut self, method: &str, params: Value) -> Result<Value, Error> {
        assert!(method == "account/rateLimits/read" && params.is_null(), "asked {method} {params}");
        if let Some(e) = self.1 {
            return Err(Error::new(e));
        }
        Ok(self.0.clone().unwrap_or(Value::Null))
    }
}

/// `TestRateLimitsRead` (工单 #143, after upstream 1c862bde): asked
/// account/rateLimits/read at its check (Codex 0.171, recorded), Codex says
/// its account's windows and plan; they read as 工单 #86's windows are
/// named (a week seven_day). An answer with no window, or a refusal, is no
/// reading.
#[tokio::test]
async fn rate_limits_read() {
    let b = include_str!("../../../../../internal/provider/codex/testdata/codex-0.171-rate-limits-read.json");
    let m: Value = serde_json::from_str(b).unwrap();
    let got = usage_from(&mut Answer(m.get("result").cloned(), None)).await;
    let want = vec![UsageWindow {
        key: "seven_day".into(),
        utilization: 61.0,
        resets_at: Some(UNIX_EPOCH + Duration::from_secs(1_795_678_770)),
        ..Default::default()
    }];
    assert!(got.plan == "pro" && got.unavailable.is_empty() && got.windows == want, "{got:?}");
    let both = usage_from(&mut Answer(
        Some(serde_json::from_str(r#"{"rateLimits":{"primary":{"usedPercent":7,"windowDurationMins":10080,"resetsAt":1795678770},"secondary":{"usedPercent":30,"windowDurationMins":300,"resetsAt":1795600000},"planType":"plus"}}"#).unwrap()),
        None,
    ))
    .await;
    let keys: Vec<&str> = both.windows.iter().map(|w| w.key.as_str()).collect();
    assert_eq!(keys, ["five_hour", "seven_day"], "the shortest first");
    let none = usage_from(&mut Answer(
        Some(serde_json::from_str(r#"{"rateLimits":{"primary":null,"secondary":null,"planType":"pro"}}"#).unwrap()),
        None,
    ))
    .await;
    assert!(none.unavailable == USAGE_NONE && none.windows.is_empty(), "no window: {none:?}");
    let refused = usage_from(&mut Answer(None, Some("not logged in"))).await;
    assert_eq!(refused.unavailable, USAGE_FAILED, "refused: {refused:?}");
    assert_eq!(refused.detail, "codex account/rateLimits/read: not logged in");
    let k = window_key(60);
    assert!(k == "window_60m" && window_minutes(&k) == 60, "another window: {k}");
}
