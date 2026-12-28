//! The fake's script language (the Go fake is tested through the suites
//! that use it; these pin what they rely on).

use std::time::Duration;

use super::*;
use crate::{Answer, Events, Gate, Provider as _};

fn new_ref() -> String {
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    format!("fake-test-{}", N.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
}

async fn start(spec: StartSpec) -> (Arc<dyn Session>, Events) {
    let st = Provider.start(spec).await.unwrap();
    (st.session, st.events)
}

fn spec(prompt: &str) -> StartSpec {
    StartSpec { prompt: prompt.into(), new_ref: new_ref(), ..Default::default() }
}

/// Events up to the turn's TurnCompleted.
async fn turn(ev: &mut Events) -> Vec<Event> {
    let mut out = Vec::new();
    loop {
        let e = tokio::time::timeout(Duration::from_secs(10), ev.recv()).await.expect("a turn").expect("events");
        let end = e.kind == EventKind::TurnCompleted;
        out.push(e);
        if end {
            return out;
        }
    }
}

fn last(evs: &[Event]) -> &Event {
    evs.last().unwrap()
}

#[test]
fn parse_duration_as_go() {
    assert_eq!(parse_duration("30ms"), Duration::from_millis(30));
    assert_eq!(parse_duration("1.5s"), Duration::from_millis(1500));
    assert_eq!(parse_duration("1m30s"), Duration::from_secs(90));
    assert_eq!(parse_duration("2h"), Duration::from_secs(7200));
    assert_eq!(parse_duration("0"), Duration::ZERO);
    assert_eq!(parse_duration("soon"), Duration::ZERO);
    assert_eq!(parse_duration("5"), Duration::ZERO);
}

#[tokio::test]
async fn say_tokens_and_ref() {
    let mut sp = spec("say hello\\nworld\ntokens 100 20 3000 200000\nrename My title\nmade-up-title Other");
    sp.new_ref = "r-1".into();
    let (s, mut ev) = start(sp).await;
    let evs = turn(&mut ev).await;
    assert_eq!(evs[0].kind, EventKind::Ref);
    assert_eq!(evs[0].r#ref, "r-1");
    assert_eq!(evs[1].text, "hello\nworld");
    assert!(evs[2].kind == EventKind::Title && !evs[2].generated && evs[2].text == "My title");
    assert!(evs[3].kind == EventKind::Title && evs[3].generated);
    let r = last(&evs);
    assert_eq!(r.text, "hello\nworld");
    assert_eq!(
        (r.usage.input_tokens, r.usage.output_tokens, r.usage.context_tokens, r.usage.context_window),
        (100, 20, 3000, 200000)
    );
    assert!(s.last_activity().is_some());
    s.send(Input { text: "say again".into(), ..Default::default() }).await.unwrap();
    let evs = turn(&mut ev).await;
    assert_eq!(last(&evs).usage.input_tokens, 10, "usage starts again each turn");
    s.close().await.unwrap();
    s.done().wait().await;
    assert!(
        tokio::time::timeout(Duration::from_secs(5), async { while ev.recv().await.is_some() {} }).await.is_ok(),
        "events close"
    );
    assert!(s.send(Input::default()).await.is_err());
}

#[tokio::test]
async fn gate_and_write() {
    let dir = tempfile::tempdir().unwrap();
    let mut sp = spec("write a/b.txt one\\ntwo\nshell rm -rf /\nsay done");
    sp.work_dir = dir.path().to_str().unwrap().into();
    sp.gate =
        Some(Gate::new(|a| if a.kind == ToolKind::Shell { Decision::deny("no shell") } else { Decision::allow() }));
    let (_s, mut ev) = start(sp).await;
    let evs = turn(&mut ev).await;
    assert_eq!(std::fs::read_to_string(dir.path().join("a/b.txt")).unwrap(), "one\ntwo\n");
    let results: Vec<&Event> = evs.iter().filter(|e| e.kind == EventKind::ToolResult).collect();
    assert_eq!(results[0].summary, "ok");
    assert!(results[1].is_error);
    let call = evs.iter().find(|e| e.kind == EventKind::ToolCall && e.tool_kind == ToolKind::Shell).unwrap();
    assert_eq!(call.decision.as_ref().unwrap().reason, "no shell");
}

#[tokio::test]
async fn failures() {
    let (_s, mut ev) = start(spec("quota 2h")).await;
    let r = turn(&mut ev).await.pop().unwrap();
    let f = r.failure.unwrap();
    assert!(r.is_error && f.kind == FailureKind::FAILURE_KIND_QUOTA && f.retry_after == Duration::from_secs(7200));
    let (_s, mut ev) = start(spec("overflow")).await;
    assert_eq!(turn(&mut ev).await.pop().unwrap().failure.unwrap().kind, FailureKind::FAILURE_KIND_CONTEXT_OVERFLOW);

    let (s, mut ev) = start(spec("say before\ncrash")).await;
    s.done().wait().await;
    assert_eq!(s.err().unwrap().to_string(), "exit status 1: fake crash");
    let mut kinds = Vec::new();
    while let Some(e) = ev.recv().await {
        kinds.push(e.kind);
    }
    assert!(!kinds.contains(&EventKind::TurnCompleted));

    let (s, _ev) = start(spec("oom")).await;
    s.done().wait().await;
    assert_eq!(classify(&s.err().unwrap().to_string()), FailureKind::FAILURE_KIND_MEMORY_LIMIT);

    let r#ref = new_ref();
    for want_fail in [true, true, false] {
        let mut sp = spec("fail-times 2 flaky\nsay ok");
        sp.resume_ref = r#ref.clone();
        let (_s, mut ev) = start(sp).await;
        let r = turn(&mut ev).await.pop().unwrap();
        assert_eq!(r.is_error, want_fail, "{r:?}");
    }

    let mut sp = spec("resume-start-reject");
    sp.resume_ref = "gone".into();
    let e = Provider.start(sp).await.err().unwrap();
    assert_eq!(e.failure().unwrap().kind, FailureKind::FAILURE_KIND_RESUME_REJECTED);
    assert_eq!(e.to_string(), "no rollout found for thread id gone");
}

#[tokio::test]
async fn steer_and_interrupt() {
    let (s, mut ev) = start(spec("tool-sleep 200ms\nsay first")).await;
    loop {
        if ev.recv().await.unwrap().kind == EventKind::ToolCall {
            break;
        }
    }
    s.steer(Input { text: "say steered".into(), ..Default::default() }).await.unwrap();
    let evs = turn(&mut ev).await;
    assert_eq!(last(&evs).text, "steered");
    assert!(s.steer(Input { text: "late".into(), ..Default::default() }).await.is_err(), "between turns");

    s.send(Input { text: "refuse-steer\nsleep 5s".into(), ..Default::default() }).await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(s.steer(Input::default()).await.unwrap_err().to_string(), "this turn takes no input");
    s.interrupt().await.unwrap();
    let r = turn(&mut ev).await.pop().unwrap();
    assert!(r.is_error && r.text == "interrupted");
}

#[tokio::test]
async fn questions_and_background() {
    let (s, mut ev) = start(spec("ask-multi Pick|Which?|A, B;C\nbackground 50ms build")).await;
    let q = loop {
        let e = ev.recv().await.unwrap();
        if e.kind == EventKind::Question {
            break e.question.unwrap();
        }
    };
    assert_eq!(q.items[0].options.len(), 2);
    assert!(q.items[0].multi_select);
    assert!(s.answer("nope", Reply::default()).await.is_err());
    let reply = Reply {
        answers: vec![Answer { selected: vec!["A, B".into()], text: "and more".into(), ..Default::default() }],
        ..Default::default()
    };
    s.answer(&q.id, reply).await.unwrap();
    let evs = turn(&mut ev).await;
    assert!(evs.iter().any(|e| e.text == r#"picked: {"selected":["A, B"],"text":"and more"}"#), "{evs:?}");
    assert!(s.as_backgrounder().unwrap().background());
    let woke = turn(&mut ev).await;
    assert!(woke.iter().any(|e| e.kind == EventKind::Wake && e.text == "build completed"));
    assert_eq!(last(&woke).text, "woke: build");
    assert!(!s.as_backgrounder().unwrap().background());
}

#[tokio::test]
async fn reports_what_it_was_given() {
    let mut sp = spec("env AIDE_X\nresumed\ninstructions\nimages\nfiles\nnotice\ntools\noutput 2000000");
    sp.env = vec!["AIDE_X=1".into(), "AIDE_X=2".into()];
    sp.instructions = "be brief".into();
    sp.images = vec![crate::Image { path: "/tmp/a/shot.png".into(), ..Default::default() }];
    sp.files = vec![crate::File { name: "notes.txt".into(), ..Default::default() }];
    let (_s, mut ev) = start(sp).await;
    let evs = turn(&mut ev).await;
    let msgs: Vec<&str> = evs.iter().filter(|e| e.kind == EventKind::AgentMessage).map(|e| e.text.as_str()).collect();
    assert_eq!(
        msgs,
        ["AIDE_X=2", "resumed: ", "be brief", "images: shot.png", "files: notes.txt", "notice: no", "tools: "]
    );
    let out = evs.iter().find(|e| e.kind == EventKind::ToolResult).unwrap();
    assert!(out.truncated && out.summary.ends_with("END\n"));
}

#[tokio::test]
async fn standby_waits_for_send() {
    let mut sp = spec("say never");
    sp.standby = true;
    let (s, mut ev) = start(sp).await;
    assert_eq!(ev.recv().await.unwrap().kind, EventKind::Ref);
    assert!(tokio::time::timeout(Duration::from_millis(100), ev.recv()).await.is_err());
    s.send(Input { text: "say now".into(), ..Default::default() }).await.unwrap();
    assert_eq!(last(&turn(&mut ev).await).text, "now");
}
