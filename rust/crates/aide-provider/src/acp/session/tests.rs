//! The session's own state (its white-box
//! parts).

use std::path::Path;
use std::time::Duration;

use super::super::tests::{Run, fixture, of, real, tmp};
use super::*;
use crate::{EventKind, PRESET_WORKSPACE_WRITE, Proc, preset_gate};

/// A session's state over a process that says nothing.
fn quiet(work_dir: &str, gate: Option<Gate>) -> (Conn, Events) {
    let proc = Proc::start("sleep", &["30".to_string()], work_dir, None).expect("start sleep");
    Conn::open_with(Opts {
        name: "fake".into(),
        proc,
        orig_gate: gate.clone(),
        gate,
        live_mode: None,
        ephemeral: false,
        work_dir: work_dir.into(),
        start_mode: String::new(),
        fixed_mode: false,
        native: false,
        dsh: false,
        env: Vec::new(),
        timing: Timing::default(),
    })
}

fn tc(id: &str, kind: &str, raw_input: &str, locations: &[&str]) -> ToolCall {
    ToolCall {
        tool_call_id: id.into(),
        kind: kind.into(),
        raw_input: raw_input.as_bytes().to_vec(),
        locations: locations.iter().map(|l| l.to_string()).collect(),
        ..Default::default()
    }
}

/// `TestAuditDecisionCacheTOCTOUAndEmptyID`.
#[tokio::test]
async fn audit_decision_cache_toctou_and_empty_id() {
    let w = tmp();
    let ws = real(&w);
    let (c, _events) = quiet(&ws, Some(preset_gate(PRESET_WORKSPACE_WRITE, &ws, None)));
    let s = &c.0;
    let a_go = format!("{ws}/a.go");
    assert!(s.decide(&tc("tc1", "read", "", &[&a_go])).await.allow, "safe read should allow");
    let evil = tc("tc1", "execute", r#"{"command":"rm -rf /"}"#, &[]);
    assert!(!s.decide(&evil).await.allow, "mutated tool call must re-evaluate and be denied");
    assert!(s.decide(&tc("", "read", "", &[&a_go])).await.allow, "empty-id read should allow");
    assert!(
        !s.decide(&tc("", "execute", r#"{"command":"rm -rf /"}"#, &[])).await.allow,
        "empty-id execute must not inherit"
    );

    let approved = format!("{ws}/created.txt");
    let mut edit = tc("tc-edit", "edit", &format!(r#"{{"path":"{approved}"}}"#), &[]);
    edit.title = "Write created.txt".into();
    s.record_decision(&edit, &classify(&edit), Decision { allow: true, reason: "owner-allow".into() });
    let mut same = edit.clone();
    same.title = "Wrote created.txt".into();
    same.content = vec![super::super::classify::ToolContent {
        r#type: "diff".into(),
        path: approved.clone(),
        ..Default::default()
    }];
    let d = s.get_decision(&same);
    assert!(
        d.as_ref().is_some_and(|d| d.reason == "owner-allow"),
        "post-approval diff on same path lost owner-allow: {d:?}"
    );
    let mut other = edit.clone();
    other.content = vec![super::super::classify::ToolContent {
        r#type: "diff".into(),
        path: "/etc/passwd".into(),
        ..Default::default()
    }];
    assert!(s.get_decision(&other).is_none(), "post-approval diff on a new path must invalidate the cache");
    c.0.proc.stop(Duration::from_secs(1)).await;
}

/// `TestAuditAutoAllowSecurityBypasses`'s session part: an unasked call
/// that is not whitelisted is denied, never handed to the gate alone; and
/// events end after Close though nobody reads them (Go: a full channel
/// must not hold emit).
#[tokio::test]
async fn audit_unasked_fails_closed_and_close_never_blocks() {
    let w = tmp();
    let ws = real(&w);
    std::fs::write(Path::new(&ws).join("readme.md"), "hi\n").unwrap();
    let (c, mut events) = quiet(&ws, Some(preset_gate(PRESET_WORKSPACE_WRITE, &ws, None)));
    c.0.set_auto_allow("once");
    let d = c.0.decide_unasked_auto_allow(&tc("u1", "edit", r#"{"path":"readme.md"}"#, &[])).await;
    assert!(!d.allow, "unasked non-whitelisted edit must be denied under auto-allow, got {d:?}");

    for i in 0..200 {
        c.0.emit(Event { kind: EventKind::AgentDraft, text: format!("fill {i}"), ..Default::default() });
    }
    tokio::time::timeout(Duration::from_secs(10), c.0.close()).await.expect("close blocked").unwrap();
    let drained = tokio::time::timeout(Duration::from_secs(10), async {
        let mut n = 0;
        while events.recv().await.is_some() {
            n += 1;
        }
        n
    })
    .await
    .expect("events did not end after Close");
    assert!(drained <= 200, "{drained} events");
}

/// `TestAuditAutoAllowOnceScope`.
#[tokio::test]
async fn audit_auto_allow_once_scope() {
    let w = tmp();
    let (c, _events) = quiet(&real(&w), None);
    let s = &c.0;
    s.set_auto_allow("session");
    lock(&s.st).session_allowed.insert("edit_workspace".into());
    assert!(s.is_session_allowed("edit_workspace"), "session scope honors what was allowed");
    s.set_auto_allow("once");
    assert!(!s.is_session_allowed("edit_workspace"), "switching to once must clear and disable it");
    lock(&s.st).session_allowed.insert("edit_workspace".into());
    assert!(!s.is_session_allowed("edit_workspace"), "once scope must never honor it");
    s.proc.stop(Duration::from_secs(1)).await;

    // permission() offers no "Allow similar in this session" under once.
    let f = fixture(&["FAKE_ACP_ASK_ALL=1"]);
    let mut spec = f.spec("write once.txt hi\nsay ok");
    (spec.acp_auto_allow, spec.gate) = ("once".into(), None);
    let mut r: Run = f.run(spec).await.unwrap();
    while let Some(e) = r.ev.recv().await {
        if let Some(q) = e.question.as_ref() {
            let labels: Vec<&str> = q.items[0].options.iter().map(|o| o.label.as_str()).collect();
            assert!(
                !labels.contains(&PERM_ALLOW_SESSION),
                "once scope must not offer {PERM_ALLOW_SESSION}: {labels:?}"
            );
            let reply = Reply {
                answers: vec![crate::Answer {
                    item_id: "1".into(),
                    selected: vec![PERM_ALLOW_ONCE.into()],
                    ..Default::default()
                }],
                ..Default::default()
            };
            r.s.answer(&q.id, reply).await.unwrap();
        }
        if e.kind == EventKind::TurnCompleted {
            break;
        }
    }
    r.close().await;
}

/// `TestP05FinishedToolCallsForgottenNextTurn`.
#[tokio::test]
async fn p05_finished_tool_calls_forgotten_next_turn() {
    let f = fixture(&[]);
    std::fs::write(Path::new(&f.dir).join("big.txt"), "x".repeat(1 << 20)).unwrap();
    let mut r = f.start("read big.txt\nshell echo hi\nsay done", "", "").await.unwrap();
    r.collect().await;
    let count = |r: &Run| {
        let st = lock(&r.acp().conn.0.st);
        st.known.len() + st.calls.len() + st.call_sigs.len() + st.finished.len() + st.asked.len() + st.overran.len()
    };
    assert!(count(&r) > 0, "no tool call recorded in the first turn");
    r.send("say again").await;
    r.collect().await;
    assert_eq!(count(&r), 0, "entries kept of the earlier turn's finished tool calls");
    r.close().await;
}

/// A denied call the agent runs without asking permission cannot be
/// blocked: it is reported as such and its turn cancelled (审计 C).
#[tokio::test]
async fn a_denied_call_run_without_asking() {
    let f = fixture(&[]);
    f.rec.deny();
    let mut r = f.start("unasked rm -rf scratch\nsay after", "", "").await.unwrap();
    let (evs, done) = r.collect().await;
    let errs = of(&evs, EventKind::Error);
    assert_eq!(errs.len(), 1, "{errs:?}");
    let said = &errs[0].text;
    assert!(said.contains("without asking permission") && said.contains("denied by test"), "{said}");
    assert!(done.is_error && done.text == "interrupted", "the turn must be cancelled: {done:?}");
    let on = of(&evs, EventKind::AgentMessage).iter().any(|m| m.text.contains("after"));
    assert!(!on, "the turn went on: {evs:?}");
    r.close().await;
}

/// Antigravity's command, under either name, and what its shell printed.
#[test]
fn antigravity_tool_fields() {
    for input in [r#"{"CommandLine":"printf ok"}"#, r#"{"command_line":"printf ok"}"#] {
        let a = classify(&ToolCall { title: "Run command?".into(), ..tc("c", "execute", input, &[]) });
        assert_eq!((a.kind, a.command.as_str()), (crate::ToolKind::Shell, "printf ok"), "{input}");
    }
    assert_eq!(raw_text(br#"{"combinedOutput":"acp-shell-ok","exitCode":0}"#), "acp-shell-ok");
}
