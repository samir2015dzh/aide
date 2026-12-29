//! sessions_test.go's tests that need no running turn (start, the queue,
//! principals, what the store keeps of the messages waiting), with the fake
//! provider. Those that run a turn come with M1.6's prepare.

use std::sync::Arc;
use std::time::Duration;

use super::*;
use crate::machine::{Providers, test_machine_with};
use crate::store::Project;
use aide_identity::pb::{Grant, TaskVisibility};
use aide_proto::aide::session::v1::{
    Attachment, MessageReceived, SendMessageRequest, SetInterruptionDismissedRequest, StartSessionRequest, UserMessage,
};

/// A machine with the fake agent and project "demo".
fn harness() -> (tempfile::TempDir, Arc<Machine>) {
    let mut ps = Providers::new();
    ps.insert("fake".into(), Arc::new(aide_provider::fake::Provider));
    let (d, n) = test_machine_with(ps);
    // Its sessions stay queued: they start no agent (M1.6's tests do).
    n.sessions.prepares.store(false, std::sync::atomic::Ordering::SeqCst);
    let dir = d.path().join("demo");
    crate::workspace::tests::test_repo_at(&dir, &[]);
    n.st.put_project(&Project { id: "demo".into(), path: dir.to_string_lossy().into_owned(), ..Default::default() })
        .unwrap();
    (d, n)
}

fn grant(client: &str) -> Grant {
    Grant {
        grant_id: format!("g_{client}"),
        client_id: client.into(),
        client_label: "tester".into(),
        project_ids: vec!["*".into()],
        agents: vec!["*".into()],
        machine_ids: vec!["*".into()],
        ..Default::default()
    }
}

fn client(id: &str) -> Principal {
    Principal::client(id, grant(id))
}

fn start_req(prompt: &str) -> StartSessionRequest {
    StartSessionRequest { project_id: "demo".into(), agent: "fake".into(), prompt: prompt.into(), ..Default::default() }
}

#[tokio::test]
async fn start_queues_the_session_and_stores_it() {
    let (_d, n) = harness();
    let s = &n.sessions;
    let p = client("c_test");
    let sess = s.start(&p, &start_req("hello there")).await.unwrap();
    let id = sess.session_id.clone();
    assert!(id.starts_with("s_test_") && id.len() == "s_test_".len() + 26, "{id}");
    assert_eq!(sess.status, QUEUED);
    assert_eq!(sess.created_by, "c_test");
    assert_eq!(sess.title, "hello there");
    assert_eq!(sess.machine_id, "m_test");
    // Stored with its status event before Start returned.
    let row = n.st.session(&id).unwrap().unwrap();
    assert_eq!(row.status, QUEUED);
    assert_eq!(row.grant_id, "g_c_test");
    let evs = n.st.events(&id, 0, 10).unwrap();
    assert!(matches!(&evs[0].kind, Some(Kind::Status(st)) if st.status == QUEUED), "{evs:?}");
    // Its prompt is kept until its agent has it (工单 #239 S-02).
    let unsent = String::from_utf8(n.st.get(&unsent_key(&id)).unwrap().unwrap()).unwrap();
    assert_eq!(unsent, r#"[{"text":"hello there","by":"c_test","by_name":"tester"}]"#);
    assert_eq!(s.counts().get("queued"), Some(&1));
    assert_eq!((s.busy(), s.running()), (1, 0));
    assert_eq!(s.active_for("c_test"), 1);
    assert_eq!(s.active_by_project().get("demo"), Some(&1));
    let got = s.get(&p, &id).unwrap();
    assert_eq!(got.session_id, id);
    let (list, next) = s.list(&p, &ListSessionsRequest::default()).unwrap();
    assert_eq!((list.len(), next), (1, None));
}

#[tokio::test]
async fn start_is_idempotent() {
    let (_d, n) = harness();
    let p = client("c_test");
    let req = StartSessionRequest { idempotency_key: "k1".into(), ..start_req("once") };
    let a = n.sessions.start(&p, &req).await.unwrap();
    let b = n.sessions.start(&p, &req).await.unwrap();
    assert_eq!(a.session_id, b.session_id);
    assert_eq!(n.sessions.counts().get("queued"), Some(&1));
    // Another client's key is its own.
    let c = n.sessions.start(&client("c_other"), &req).await.unwrap();
    assert_ne!(c.session_id, a.session_id);
}

#[tokio::test]
async fn start_refusals() {
    let (_d, n) = harness();
    let s = &n.sessions;
    let p = client("c_test");
    let text = |r: Result<Session>| crate::text(&r.unwrap_err());
    let e = text(s.start(&p, &StartSessionRequest { agent: "nope".into(), ..start_req("x") }).await);
    assert!(e.starts_with("unknown agent \"nope\" (one of: claude, codex,"), "{e}");
    let g = Grant { agents: vec!["claude".into()], ..grant("c_t") };
    let e = text(s.start(&Principal::client("c_t", g), &start_req("x")).await);
    assert_eq!(e, "agent \"fake\" is not in this client's grant");
    let g = Grant { project_ids: vec!["other".into()], ..grant("c_t") };
    let e = text(s.start(&Principal::client("c_t", g), &start_req("x")).await);
    assert_eq!(e, "project \"demo\" is not in this client's grant");
    let e = text(s.start(&p, &StartSessionRequest { project_id: "gone".into(), ..start_req("x") }).await);
    assert_eq!(e, "project \"gone\" does not exist on this machine");
    let e = text(
        s.start(
            &p,
            &StartSessionRequest { project_id: crate::projectname::AIDE_BRIDGE_PROJECT.into(), ..start_req("x") },
        )
        .await,
    );
    assert!(e.ends_with("is reserved for the owner"), "{e}");
    assert_eq!(text(s.start(&p, &start_req("  ")).await), "prompt is empty");
    let e = text(s.start(&p, &StartSessionRequest { project_id: String::new(), ..start_req("x") }).await);
    assert!(e.starts_with("no project named, and fake has no default workspace"), "{e}");
    let g = Grant { max_concurrent_sessions: 1, ..grant("c_m") };
    let pm = Principal::client("c_m", g);
    s.start(&pm, &start_req("one")).await.unwrap();
    assert_eq!(text(s.start(&pm, &start_req("two")).await), "this client already has 1 active sessions");
    assert_eq!(s.counts().get("queued"), Some(&1), "refused starts leave nothing");
}

#[tokio::test]
async fn principals() {
    let (_d, n) = harness();
    let s = &n.sessions;
    let a = client("c_a");
    let id = s.start(&a, &start_req("mine")).await.unwrap().session_id;
    let owner = Principal::owner();
    let other = client("c_b");
    let r = n.st.session(&id).unwrap().unwrap();
    assert!(s.can_read(&owner, &r) && s.can_read(&a, &r) && !s.can_read(&other, &r));
    assert!(s.can_write(&a, &r) && !s.can_write(&owner, &r) && !s.can_write(&other, &r));
    assert!(s.can_control(&owner, &r) && s.can_control(&a, &r) && !s.can_control(&other, &r));
    // One that sees every task of its projects reads it, and does not
    // write it; Her, whose grant acts on what she reads, does.
    let all = Principal::client(
        "c_all",
        Grant { task_visibility: TaskVisibility::TASK_VISIBILITY_ALL.into(), ..grant("c_all") },
    );
    assert!(s.can_read(&all, &r) && !s.can_write(&all, &r));
    let her = Principal::client(
        "c_her",
        Grant {
            task_visibility: TaskVisibility::TASK_VISIBILITY_ALL.into(),
            her_machine_id: "m_her".into(),
            ..grant("c_her")
        },
    );
    assert!(s.can_write(&her, &r));
    let e = s.find(&other, &id, false).unwrap_err();
    assert_eq!(crate::text(&e), format!("session {id} not found"));
    assert_eq!(e.code, ErrorCode::NotFound);
    let e = s.find(&owner, &id, true).unwrap_err();
    assert!(crate::text(&e).starts_with(&format!("session {id} was started by an agent")), "{e:?}");
    let e = s.find(&all, &id, true).unwrap_err();
    assert_eq!(crate::text(&e), "only the client that started the session may change it");
    let e = s.find_to_control(&all, &id).unwrap_err();
    assert!(crate::text(&e).starts_with("only the client that started the session, the owner"), "{e:?}");
    assert!(s.find_to_control(&owner, &id).is_ok());
    // The owner's personal agent stops it for the owner (工单 #284), once
    // the machine knows its owner.
    let muse = Principal::client(
        "c_muse",
        Grant {
            task_visibility: TaskVisibility::TASK_VISIBILITY_ALL.into(),
            client_category: aide_identity::CATEGORY_PERSONAL.into(),
            owner_id: "o_1".into(),
            ..grant("c_muse")
        },
    );
    assert!(!s.for_owner(&muse, &r));
    n.mu.lock().unwrap().owner_id = "o_1".into();
    assert!(s.for_owner(&muse, &r) && s.can_control(&muse, &r) && !s.can_write(&muse, &r));
    assert_eq!(a.name(), "tester");
    assert_eq!((owner.id(), owner.name()), ("owner".to_string(), String::new()));
}

#[tokio::test]
async fn sends_join_a_queued_turn() {
    let (_d, n) = harness();
    let s = &n.sessions;
    let p = client("c_test");
    let id = s.start(&p, &start_req("first")).await.unwrap().session_id;
    let req = |text: &str, cid: &str| SendMessageRequest {
        session_id: id.clone(),
        text: text.into(),
        client_message_id: cid.into(),
        ..Default::default()
    };
    s.send_with_request(&p, &req("second", "u1")).await.unwrap();
    // A resend of the same message is not taken twice (工单 #115).
    s.send_with_request(&p, &req("second", "u1")).await.unwrap();
    let l = s.live(&id).unwrap();
    {
        let st = l.mu.lock().unwrap();
        assert_eq!(st.pending.text, "first\n\nsecond");
        assert_eq!(st.pending.client_ids, ["u1"]);
        assert_eq!(st.row.status, QUEUED);
    }
    let unsent = s.load_messages(&unsent_key(&id));
    assert_eq!(unsent.len(), 1);
    assert_eq!(unsent[0].text, "first\n\nsecond");
    let long = "x".repeat(MAX_CLIENT_MESSAGE_ID + 1);
    let e = s.send_with_request(&p, &req("x", &long)).await.unwrap_err();
    assert_eq!(crate::text(&e), "client_message_id is 129 bytes; at most 128");
    let e = s.send(&client("c_b"), &id, "hi", &[]).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::NotFound);
    assert_eq!(crate::text(&s.send(&p, &id, " ", &[]).await.unwrap_err()), "message is empty");
}

#[tokio::test]
async fn another_askers_message_waits_for_a_turn_of_its_own() {
    let (_d, n) = harness();
    let s = &n.sessions;
    let a = client("c_a");
    let id = s.start(&a, &start_req("a's")).await.unwrap().session_id;
    // An agent Her, who writes the session though she did not start it.
    let her = Principal::client(
        "c_her",
        Grant {
            task_visibility: TaskVisibility::TASK_VISIBILITY_ALL.into(),
            her_machine_id: "m_her".into(),
            ..grant("c_her")
        },
    );
    let sess = s.send(&her, &id, "hers", &[]).await.unwrap();
    assert_eq!(sess.queued_messages.len(), 1);
    assert_eq!(sess.queued_messages[0].text, "hers");
    assert_eq!(sess.queued_messages[0].from, "c_her");
    assert_eq!(sess.queued_messages[0].route, MessageRoute::MESSAGE_ROUTE_QUEUED);
    let asked = String::from_utf8(n.st.get(&asked_key(&id)).unwrap().unwrap()).unwrap();
    assert_eq!(asked, r#"[{"text":"hers","by":"c_her","by_name":"tester","route":2}]"#);
    let l = s.live(&id).unwrap();
    assert_eq!(l.mu.lock().unwrap().pending.text, "a's");
    // Stored with the row's queued messages? Not stored: kept live only.
    assert!(n.st.session(&id).unwrap().unwrap().queued.is_empty());
}

#[tokio::test]
async fn an_agents_message_for_information_waits_for_the_next_turn() {
    let (_d, n) = harness();
    let s = &n.sessions;
    let a = client("c_a");
    let id = s.start(&a, &start_req("a's")).await.unwrap().session_id;
    let rec = MessageReceived { message_id: "m1".into(), text: "fyi text".into(), ..Default::default() };
    // An agent that sees every task of the project writes to it.
    let b =
        Principal::client("c_b", Grant { task_visibility: TaskVisibility::TASK_VISIBILITY_ALL.into(), ..grant("c_b") });
    let (_, delivered) = s.deliver_message(&b, &id, "", "for you", rec.clone(), &[], true).await.unwrap();
    assert_eq!(delivered, "queued");
    let fyi = s.load_fyi(&id);
    assert_eq!(fyi.len(), 1);
    assert!(fyi[0].fyi && fyi[0].quiet);
    assert_eq!(fyi[0].answer, "fyi text");
    // Recorded as it came (stored once the writer has it).
    s.sync(WriteOp::default()).await.unwrap();
    let evs = n.st.events(&id, 0, 10).unwrap();
    assert!(evs.iter().any(|e| matches!(&e.kind, Some(Kind::MessageReceived(m)) if m.delivered == "queued")));
    let e = s.deliver_message(&Principal::owner(), &id, "", "x", rec, &[], false).await.unwrap_err();
    assert_eq!(crate::text(&e), "only an agent delivers messages");
}

#[tokio::test]
async fn a_restart_requeues_a_turn_that_never_started() {
    let (d, n) = harness();
    let p = client("c_test");
    let id = n.sessions.start(&p, &start_req("survive me")).await.unwrap().session_id;
    n.sessions.send(&client("c_test"), &id, "and me", &[]).await.unwrap();
    // A running one, whose process went with the daemon.
    let id2 = n.sessions.start(&p, &start_req("was running")).await.unwrap().session_id;
    {
        let l = n.sessions.live(&id2).unwrap();
        let mut st = l.mu.lock().unwrap();
        st.row.status = RUNNING.into();
        st.row.progress.turn_started_at = MessageField::some(SystemTime::now().into());
        st.unsent_saved = true;
        st.pending = Message::default();
        n.sessions.save_unsent(&mut st, &id2);
    }
    n.sessions.store_quietly(&n.sessions.live(&id2).unwrap());
    n.sessions.sync(WriteOp::default()).await.unwrap();
    // Another aided on the same store.
    let s2 = Sessions::new(
        n.st.clone(),
        n.log.clone(),
        "m_test".into(),
        d.path().to_string_lossy().into(),
        Limits::default(),
    );
    s2.prepares.store(false, std::sync::atomic::Ordering::SeqCst);
    s2.recover().unwrap();
    let l = s2.live(&id).unwrap();
    {
        let st = l.mu.lock().unwrap();
        assert_eq!(st.row.status, QUEUED);
        assert_eq!(st.pending.text, "survive me\n\nand me");
        assert!(st.unsent_saved);
    }
    let l2 = s2.live(&id2).unwrap();
    {
        let st = l2.mu.lock().unwrap();
        assert_eq!(st.row.status, CRASHED);
        assert_eq!(
            st.row.progress.last_failure.as_option().map(|f| f.message.as_str()),
            Some("aided restarted during the turn")
        );
    }
    assert_eq!(s2.counts().get("queued"), Some(&1));
    assert_eq!(s2.counts().get("crashed"), Some(&1));
    s2.close();
}

#[tokio::test]
async fn hold_send_lets_one_send_of_a_key_through_at_a_time() {
    let (_d, n) = harness();
    let s = n.sessions.clone();
    let first = s.hold_send("k").await.unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let s2 = s.clone();
    let waiter = tokio::spawn(async move {
        let _held = s2.hold_send("k").await.unwrap();
        tx.send(()).unwrap();
    });
    let other = s.hold_send("other").await.unwrap(); // another key does not wait
    drop(other);
    assert!(tokio::time::timeout(Duration::from_millis(100), rx.recv()).await.is_err(), "it waits");
    drop(first);
    tokio::time::timeout(Duration::from_secs(5), rx.recv()).await.unwrap().unwrap();
    waiter.await.unwrap();
}

#[tokio::test]
async fn attachments_are_kept_with_the_prompt() {
    let (_d, n) = harness();
    let p = client("c_test");
    let req = StartSessionRequest {
        attachments: vec![Attachment { name: "notes.txt".into(), data: b"abc".to_vec(), ..Default::default() }],
        ..start_req("see attached")
    };
    let id = n.sessions.start(&p, &req).await.unwrap().session_id;
    let l = n.sessions.live(&id).unwrap();
    let files = l.mu.lock().unwrap().pending.files.clone();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].name, "notes.txt");
    assert!(files[0].path.starts_with(&n.sessions.attachments_dir(&id)), "{}", files[0].path);
    assert_eq!(std::fs::read(&files[0].path).unwrap(), b"abc");
}

#[tokio::test]
async fn interruptions_are_put_away_by_the_owner() {
    let (_d, n) = harness();
    let s = &n.sessions;
    let id = s.start(&client("c_a"), &start_req("x")).await.unwrap().session_id;
    let req = SetInterruptionDismissedRequest { session_id: id.clone(), dismissed: true, ..Default::default() };
    let e = s.set_interruption_dismissed(&client("c_a"), &req).unwrap_err();
    assert_eq!(crate::text(&e), "only the owner puts away an unfinished session");
    // At work: nothing to put away.
    let sess = s.set_interruption_dismissed(&Principal::owner(), &req).unwrap();
    assert!(!sess.interruption_dismissed);
    s.live(&id).unwrap().mu.lock().unwrap().row.status = IDLE.into();
    let sess = s.set_interruption_dismissed(&Principal::owner(), &req).unwrap();
    assert!(sess.interruption_dismissed);
    assert!(s.load_session_meta(&id).interruption_dismissed);
    // Working again takes it back.
    {
        let l = s.live(&id).unwrap();
        let mut st = l.mu.lock().unwrap();
        assert!(s.set_status_locked(&mut st, RUNNING));
    }
    assert!(!s.load_session_meta(&id).interruption_dismissed);
    let e = s
        .set_interruption_dismissed(
            &Principal::owner(),
            &SetInterruptionDismissedRequest { session_id: "s_x".into(), ..req },
        )
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::NotFound);
}

#[test]
fn messages_are_kept_as_go_keeps_them() {
    // Go's saveMessages of the same messages (made with the Go code).
    const GO: &str = r#"[{"text":"first \u0026 \u003csecond\u003e","files":["CgVhLnR4dBIKdGV4dC9wbGFpbhgDIggveC9hLnR4dA=="],"by":"c_a","by_name":"bot","conv":"room","quiet":true,"answer":"ok","client_ids":["u1"],"events":["Yg8KCGhpIDx5b3U+GgNjX2E="],"route":2},{"text":"","by":"owner"}]"#;
    let ev = event(Kind::UserMessage(Box::new(UserMessage {
        text: "hi <you>".into(),
        from: "c_a".into(),
        ..Default::default()
    })));
    let ms = vec![
        Message {
            text: "first & <second>".into(),
            files: vec![AttachmentInfo {
                name: "a.txt".into(),
                media_type: "text/plain".into(),
                size: 3,
                path: "/x/a.txt".into(),
                ..Default::default()
            }],
            by: "c_a".into(),
            by_name: "bot".into(),
            conv: "room".into(),
            quiet: true,
            answer: "ok".into(),
            client_ids: vec!["u1".into()],
            events: Some(vec![ev]),
            route: MessageRoute::MESSAGE_ROUTE_QUEUED.into(),
            ..Default::default()
        },
        Message { by: "owner".into(), ..Default::default() },
    ];
    assert_eq!(String::from_utf8(messages_json(&ms)).unwrap(), GO);
    assert_eq!(messages_of_json(GO.as_bytes()), ms);
    assert_eq!(messages_json(&[]), b"[]");
    assert!(messages_of_json(b"not json").is_empty());
    // Start notes.
    let n = StartNotes { fork_ref: "r1".into(), notice: "told <x>".into(), ..Default::default() };
    assert_eq!(go_marshal(&n), br#"{"fork_ref":"r1","notice":"told \u003cx\u003e"}"#);
    assert_eq!(serde_json::from_slice::<StartNotes>(br#"{"fork_ref":"r1","notice":"told \u003cx\u003e"}"#).unwrap(), n);
}

/// TestUnavailableWindowsClaudeApp among them: the Claude app without the
/// Claude Code it fetches says what to do on Windows, and that only the app
/// is there on macOS.
#[test]
fn small_helpers() {
    let u = new_ulid();
    assert_eq!(u.len(), 26);
    assert!(u.chars().all(|c| c.is_ascii_digit() || c.is_ascii_lowercase()));
    let v = new_uuid();
    assert_eq!(v.len(), 36);
    assert_eq!(&v[14..15], "4");
    assert!(continuity_notice("", false).starts_with(
        "[Aide] The earlier conversation in this session could not be restored (the agent's session ended). Work from previous turns is still in this worktree"
    ));
    assert!(continuity_notice("x", true).contains("still in this directory"));
    let i = Info { problem: Problem::AppWithoutCli, detail: CLAUDE_WINDOWS_APP.into(), ..Default::default() };
    let why = unavailable("claude", &i);
    assert!(why.starts_with("claude is not on this machine yet"), "{why}");
    assert!(why.contains("open the Claude app's Code page once"), "{why}");
    let i = Info { problem: Problem::AppWithoutCli, detail: "Claude.app".into(), ..Default::default() };
    let why = unavailable("claude", &i);
    assert!(why.contains("(only Claude.app is)"), "macOS: {why}");
    assert_eq!(unavailable("codex", &Info::default()), "codex is not installed on this machine");
    assert!(turn_busy(QUEUED.into()) && turn_busy(WAITING_INPUT.into()) && !turn_busy(IDLE.into()));
    assert!(is_terminal(ARCHIVED.into()) && !is_terminal(CRASHED.into()));
    assert_eq!(rfc3339_utc(SystemTime::UNIX_EPOCH + Duration::from_millis(1500)), "1970-01-01T00:00:01Z");
}

#[test]
fn limits_default_as_go_does() {
    let l = Limits::default_limits();
    assert_eq!(l.start_timeout, Duration::from_secs(600));
    assert_eq!(l.idle_timeout, Duration::from_secs(900));
    assert_eq!(l.max_concurrent, 0);
    let (_d, n) = harness();
    assert_eq!(n.cfg.limits, l, "a zero Limits is the defaults");
}

#[tokio::test]
async fn receipts_acknowledged_by_the_personal_agent_count_as_seen() {
    let (_d, n) = harness();
    let s = &n.sessions;
    let id = s.start(&client("c_muse"), &start_req("x")).await.unwrap().session_id;
    n.mu.lock().unwrap().grants =
        vec![Grant { client_category: aide_identity::CATEGORY_PERSONAL.into(), ..grant("c_muse") }];
    {
        let l = s.live(&id).unwrap();
        let mut st = l.mu.lock().unwrap();
        st.row.status = IDLE.into();
        st.row.progress.turn_count = 1;
        st.row.meta.receipt = Some(crate::sessionmeta::ReceiptMeta {
            turn: 1,
            kind: "turn_done".into(),
            to: vec![crate::sessionmeta::ReceiptTo {
                inbox: "c_muse".into(),
                state: aide_proto::aide::session::v1::receipt_recipient::State::STATE_SENT as i32,
                message_id: "m1".into(),
                asker: true,
                ..Default::default()
            }],
            kept: false,
        });
        st.row.meta_loaded = true;
    }
    let (msgs, ask, keep) = n.receipt_to_ask(&id);
    assert_eq!(msgs, ["m1"]);
    assert!(keep && ask.result && ask.turn == 1);
    n.await_unseen_receipts();
    assert!(n.acks.waits(&id));
    let asked = Arc::new(Mutex::new(Vec::new()));
    let a2 = asked.clone();
    *n.acks.states.lock().unwrap() = Some(Arc::new(move |ids: Vec<String>| {
        a2.lock().unwrap().extend(ids.clone());
        Box::pin(async move { Ok(ids.into_iter().map(|i| (i, "handled".to_string())).collect()) })
    }));
    n.receipt_ack_tick(SystemTime::now()).await;
    assert_eq!(*asked.lock().unwrap(), ["m1"]);
    assert!(!n.acks.waits(&id), "let be once handled");
    assert_eq!(s.live(&id).unwrap().mu.lock().unwrap().row.seen.turns, 1);
    assert!(!s.seen_through(&id, 1).await, "already seen");
}

#[test]
fn receipts_are_asked_after_less_often_as_they_age() {
    let a = crate::receiptack::ReceiptAcks::default();
    let t0 = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
    a.add("s", t0);
    a.later(t0, &["s".to_string()]);
    assert_eq!(a.next("s"), Some(t0 + Duration::from_secs(10)));
    let t = t0 + Duration::from_secs(700);
    a.later(t, &["s".to_string()]);
    assert_eq!(a.next("s"), Some(t + Duration::from_secs(60)));
    let t = t0 + Duration::from_secs(4000);
    a.later(t, &["s".to_string()]);
    assert_eq!(a.next("s"), Some(t + Duration::from_secs(300)));
    a.forget(&["s".to_string()]);
    assert!(!a.waits("s"));
}

#[test]
fn background_work_is_named_in_the_wake_text() {
    assert_eq!(
        crate::background::wake_text(""),
        "[Aide] Work you left running in the background ended: (not said). Go on with what was left to do after it; if nothing is, say so."
    );
}
