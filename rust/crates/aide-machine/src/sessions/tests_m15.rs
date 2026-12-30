//! Those that run a turn are in tests_m16.rs.

use std::sync::Arc;
use std::time::Duration;

use super::*;
use crate::machine::{Providers, test_machine_with};
use crate::store::Project;
use aide_identity::pb::Grant;
use aide_proto::aide::machine::v1 as mv1;
use aide_proto::aide::session::v1::{
    AgentDraft, ErrorEvent, ListEventsRequest, MarkSessionSeenRequest, PreviewRollbackRequest, Question,
    RollbackSessionRequest, RolledBack, SessionStatus, StartSessionRequest, StreamEventsRequest, TurnCompleted,
    TurnStarted, UserMessage,
};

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

fn grant(client: &str, projects: &[&str]) -> Grant {
    Grant {
        grant_id: format!("g_{client}"),
        client_id: client.into(),
        client_label: "tester".into(),
        project_ids: projects.iter().map(|p| p.to_string()).collect(),
        agents: vec!["*".into()],
        machine_ids: vec!["*".into()],
        ..Default::default()
    }
}

fn client(id: &str) -> Principal {
    Principal::client(id, grant(id, &["*"]))
}

fn owner() -> Principal {
    Principal::owner()
}

async fn start(n: &Machine, p: &Principal, prompt: &str) -> String {
    let req = StartSessionRequest {
        project_id: "demo".into(),
        agent: "fake".into(),
        prompt: prompt.into(),
        ..Default::default()
    };
    n.sessions.start(p, &req).await.unwrap().session_id
}

/// The session as a turn that ended leaves it: idle, after turns turns,
/// with the worktree its start made (M3.4's real worktrees).
fn settle_idle(n: &Machine, id: &str, turns: u32) {
    if !n.sessions.ws_exists(id) {
        let repo = n.st.project("demo").unwrap().unwrap().path;
        let wt = n.sessions.ws_path(id);
        crate::workspace::tests::git_out(&repo, &["worktree", "add", "-q", "-b", &format!("aide/{id}"), &wt, "HEAD"]);
    }
    let l = n.sessions.live(id).unwrap();
    let mut st = l.mu.lock().unwrap();
    st.pending = Message::default();
    st.turn = turns;
    st.row.progress.turn_count = turns;
    n.sessions.set_status_locked(&mut st, IDLE);
}

fn status(n: &Machine, id: &str) -> EnumValue<SessionStatus> {
    n.sessions.live(id).unwrap().mu.lock().unwrap().row.status
}

fn code_key(e: &Error) -> (ErrorCode, String) {
    (e.code, aide_peer::reason::of(e))
}

#[test]
fn diff_page_ends_between_characters() {
    let d = "改动".repeat(10); // three bytes each
    for max in 1..d.len() {
        let page = stream::diff_page(&d, max);
        assert!(page.len() <= max && max - page.len() <= 2 && d.starts_with(page), "max {max}: {page:?}");
    }
    assert_eq!(stream::diff_page("abc", 2), "ab", "ASCII is cut where asked");
    assert_eq!(stream::diff_page("abc", 3), "abc");
}

#[test]
fn rollback_notices_say_where_the_session_stands() {
    assert_eq!(
        rollback::rollback_notice(1, 2, false),
        "[Aide] This session was rolled back to the end of turn 1: turn 2 was discarded, their conversation and their changes. \
The earlier conversation could not be carried over. The worktree is as turn 1 left it, committed once per turn; check `git log` and `git diff` to see what was done, \
then continue with the request below.\n\n"
    );
    let n = rollback::rollback_notice(0, 3, true);
    assert!(n.contains("turns 1 to 3 were discarded"), "{n}");
    assert!(
        n.contains(
            "committed once per turn, but for untracked files made since, which were kept (`git status` lists them);"
        ),
        "{n}"
    );
}

#[test]
fn what_the_owner_has_seen() {
    let mut r = SessionRow { status: IDLE.into(), ..Default::default() };
    r.progress.turn_count = 2;
    let opened = MarkSessionSeenRequest { opened: true, ..Default::default() };
    let (seen, changed) = control::seen_now(&r, &opened);
    assert!(changed && seen.turns == 2);
    r.seen = seen;
    assert!(!control::seen_now(&r, &opened).1, "nothing new");
    // Read from a list: what finished well alone.
    r.progress.turn_count = 3;
    r.progress.last_failure = MessageField::some(Default::default());
    let read = MarkSessionSeenRequest { read: true, ..Default::default() };
    assert!(!control::seen_now(&r, &read).1);
    r.progress.last_failure = MessageField::none();
    assert_eq!(control::seen_now(&r, &read).0.turns, 3);
    // A pending question: told of, then the owner there.
    r.status = WAITING_INPUT.into();
    r.progress.pending_question = MessageField::some(Question { question_id: "q1".into(), ..Default::default() });
    let other = MarkSessionSeenRequest { question_id: "q0".into(), ..Default::default() };
    assert!(!control::seen_now(&r, &other).1, "a question not pending");
    let told = MarkSessionSeenRequest { question_id: "q1".into(), ..Default::default() };
    let (seen, _) = control::seen_now(&r, &told);
    assert_eq!((seen.question_id.as_str(), seen.question_present), ("q1", false));
    r.seen = seen;
    let there = MarkSessionSeenRequest { present: true, ..told.clone() };
    r.seen = control::seen_now(&r, &there).0;
    assert!(r.seen.question_present);
    assert!(control::seen_now(&r, &told).0.question_present, "the owner was there all the same");
}

#[tokio::test]
async fn interrupting_a_queued_turn_drops_it() {
    let (_d, n) = harness();
    let s = &n.sessions;
    let p = client("c_a");
    let id = start(&n, &p, "never runs").await;
    assert!(n.st.get(&unsent_key(&id)).unwrap().is_some());
    let e = s.interrupt_session(&client("c_b"), &id).unwrap_err();
    assert_eq!(e.code, ErrorCode::NotFound, "another client's: {e:?}");
    let sess = s.interrupt_session(&p, &id).unwrap();
    assert_eq!(sess.status, IDLE);
    assert_eq!(sess.progress.last_failure.kind, FailureKind::FAILURE_KIND_INTERRUPTED);
    s.sync(WriteOp::default()).await.unwrap();
    assert!(s.load_messages(&unsent_key(&id)).is_empty(), "what was queued is no longer kept");
    let evs = n.st.events(&id, 0, 100).unwrap();
    let err = evs.iter().find_map(|e| match &e.kind {
        Some(Kind::Error(x)) => Some(x.message.clone()),
        _ => None,
    });
    assert_eq!(err.as_deref(), Some("interrupted by c_a"), "{evs:?}");
    assert!(matches!(&evs.last().unwrap().kind, Some(Kind::Status(st)) if st.status == IDLE));
    assert!(s.live(&id).unwrap().mu.lock().unwrap().pending.text.is_empty());
}

#[tokio::test]
async fn archive_is_done_when_it_returns_and_unarchive_brings_it_back() {
    let (_d, n) = harness();
    let s = &n.sessions;
    let p = client("c_a");
    let id = start(&n, &p, "one").await;
    // At work: refused.
    let e = s.archive(&p, &id).await.unwrap_err();
    assert_eq!(code_key(&e), (ErrorCode::FailedPrecondition, "turn_in_progress".into()), "{e:?}");
    settle_idle(&n, &id, 1);
    let tmp = std::path::Path::new(&s.data_dir).join("sessions").join(&id).join("tmp");
    std::fs::create_dir_all(&tmp).unwrap();
    std::fs::write(tmp.join("scratch"), "x").unwrap();
    std::fs::create_dir_all(s.attachments_dir(&id)).unwrap();
    let sess = s.archive(&p, &id).await.unwrap();
    assert_eq!(sess.status, ARCHIVED);
    let r = n.st.session(&id).unwrap().unwrap();
    assert!(s.live(&id).is_none() && r.status == ARCHIVED, "after archive: stored {:?}", r.status);
    assert!(!tmp.exists(), "the agent's temporary files go");
    assert!(std::path::Path::new(&s.attachments_dir(&id)).is_dir(), "attachments stay");
    assert_eq!(s.counts().get("idle").copied().unwrap_or(0), 0);
    // Archived again: as it is.
    assert_eq!(s.archive(&p, &id).await.unwrap().status, ARCHIVED);
    let e = s.set_pinned(&owner(), &id, true).unwrap_err();
    assert_eq!(e.code, ErrorCode::FailedPrecondition);
    let e = s.set_mode(&owner(), &id, "plan").await.unwrap_err();
    assert_eq!(crate::text(&e), format!("session {id} is archived (read-only); unarchive it first"));

    let sess = s.unarchive(&p, &id).await.unwrap();
    assert_eq!(sess.status, IDLE);
    assert_eq!(status(&n, &id), IDLE);
    assert_eq!(s.counts().get("idle"), Some(&1));
    s.sync(WriteOp::default()).await.unwrap();
    let l = s.live(&id).unwrap();
    let (turn, seq, persisted) = {
        let st = l.mu.lock().unwrap();
        (st.turn, st.seq, st.persisted_seq)
    };
    assert_eq!(turn, 1, "its turns go on");
    assert_eq!(seq, persisted);
    let evs = n.st.events(&id, 0, 100).unwrap();
    let statuses: Vec<_> = evs
        .iter()
        .filter_map(|e| match &e.kind {
            Some(Kind::Status(st)) => Some((st.status, st.reason.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(statuses.last().unwrap(), &(IDLE.into(), "unarchived by c_a".to_string()));
    assert!(statuses.iter().any(|(st, why)| *st == ARCHIVED && why == "archived by c_a"), "{statuses:?}");
    // Numbered after the archive's.
    let seqs: Vec<_> = evs.iter().map(|e| e.seq).collect();
    assert!(seqs.windows(2).all(|w| w[0] < w[1]), "{seqs:?}");
}

#[tokio::test]
async fn delete_is_the_owners_and_for_good() {
    let (_d, n) = harness();
    let s = &n.sessions;
    let id = start(&n, &client("c_a"), "one").await;
    let e = s.delete(&client("c_a"), &id).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::PermissionDenied);
    // A queued turn is interrupted first.
    s.delete(&owner(), &id).await.unwrap();
    assert!(s.live(&id).is_none());
    assert!(n.st.session(&id).unwrap().is_none());
    assert!(n.st.events(&id, 0, 10).unwrap().is_empty());
    assert!(!std::path::Path::new(&s.data_dir).join("sessions").join(&id).exists());
    let e = s.get(&owner(), &id).unwrap_err();
    assert_eq!(e.code, ErrorCode::NotFound);
}

#[tokio::test]
async fn rename_session() {
    let (_d, n) = harness();
    let s = &n.sessions;
    let id = start(&n, &client("c_a"), "one").await;
    settle_idle(&n, &id, 1);
    s.sync(WriteOp::default()).await.unwrap();
    let was = s.get(&owner(), &id).unwrap();
    let e = s.rename(&client("c_a"), &id, "mine").await.unwrap_err();
    assert_eq!(e.code, ErrorCode::PermissionDenied);
    let e = s.rename(&owner(), &id, "  \n ").await.unwrap_err();
    assert_eq!(e.code, ErrorCode::InvalidArgument);
    let sess = s.rename(&owner(), &id, "  修好登录页 ").await.unwrap();
    assert_eq!(sess.title, "修好登录页");
    let got = s.get(&owner(), &id).unwrap();
    assert_eq!(got.title, "修好登录页");
    assert_eq!(got.updated_at, was.updated_at, "not activity");
    assert_eq!(s.load_session_meta(&id).title_by, crate::titles::TITLE_SET);
    s.archive(&owner(), &id).await.unwrap();
    s.rename(&owner(), &id, "归档后改名").await.unwrap();
    assert_eq!(n.st.session(&id).unwrap().unwrap().title, "归档后改名");
}

#[tokio::test]
async fn mark_seen_and_pinned_are_the_owners() {
    let (_d, n) = harness();
    let s = &n.sessions;
    let id = start(&n, &client("c_a"), "one").await;
    settle_idle(&n, &id, 1);
    s.sync(WriteOp::default()).await.unwrap();
    let was = s.get(&owner(), &id).unwrap();
    let req = MarkSessionSeenRequest { session_id: id.clone(), opened: true, ..Default::default() };
    let e = s.mark_seen(&client("c_a"), &req).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::PermissionDenied);
    let sess = s.mark_seen(&owner(), &req).await.unwrap();
    assert_eq!(sess.seen.turns, 1);
    assert_eq!(sess.updated_at, was.updated_at, "not activity");
    s.sync(WriteOp::default()).await.unwrap();
    assert_eq!(n.st.session(&id).unwrap().unwrap().seen.turns, 1);
    assert_eq!(s.question_seen(&id), (String::new(), s.live(&id).unwrap().mu.lock().unwrap().row.seen.clone()));

    let e = s.set_pinned(&client("c_a"), &id, true).unwrap_err();
    assert_eq!(e.code, ErrorCode::PermissionDenied);
    let sess = s.set_pinned(&owner(), &id, true).unwrap();
    assert!(sess.pinned);
    assert_eq!(sess.updated_at, was.updated_at);
    assert!(s.get(&owner(), &id).unwrap().pinned);
    assert!(s.load_session_meta(&id).pinned);
    assert!(!s.set_pinned(&owner(), &id, false).unwrap().pinned);
    assert!(!s.load_session_meta(&id).pinned);

    // Archived: what the owner sees of it is not written.
    s.archive(&owner(), &id).await.unwrap();
    let sess = s.mark_seen(&owner(), &req).await.unwrap();
    assert_eq!(sess.seen.turns, 1);
}

#[tokio::test]
async fn list_events_pages() {
    let (_d, n) = harness();
    let s = &n.sessions;
    let p = client("c_a");
    let id = start(&n, &p, "one").await;
    let l = s.live(&id).unwrap();
    for i in 0..5 {
        s.emit(&l, event(Kind::Error(Box::new(ErrorEvent { message: format!("e{i}"), ..Default::default() }))));
    }
    let all = s.list_events(&p, &ListEventsRequest { session_id: id.clone(), ..Default::default() }).await.unwrap();
    let n_all = all.events.len();
    assert!(n_all >= 6 && !all.has_more_before && !all.has_more_after, "{all:?}");
    let page =
        s.list_events(&p, &ListEventsRequest { session_id: id.clone(), limit: 2, ..Default::default() }).await.unwrap();
    assert_eq!(page.events.len(), 2);
    assert!(page.has_more_before && !page.has_more_after);
    assert_eq!(page.events[1].seq, all.events[n_all - 1].seq, "the latest by default");
    let after = s
        .list_events(&p, &ListEventsRequest { session_id: id.clone(), after_seq: 1, limit: 2, ..Default::default() })
        .await
        .unwrap();
    assert_eq!(after.events.iter().map(|e| e.seq).collect::<Vec<_>>(), vec![2, 3]);
    assert!(after.has_more_before && after.has_more_after);
    let e = s
        .list_events(
            &p,
            &ListEventsRequest { session_id: id.clone(), after_seq: 1, before_seq: 3, ..Default::default() },
        )
        .await
        .unwrap_err();
    assert_eq!(crate::text(&e), "give after_seq or before_seq, not both");
    let e = s
        .list_events(&p, &ListEventsRequest { session_id: id.clone(), limit: 1001, ..Default::default() })
        .await
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::InvalidArgument);
    let e = s
        .list_events(&client("c_b"), &ListEventsRequest { session_id: id.clone(), ..Default::default() })
        .await
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::NotFound, "another client's");
}

/// What a stream sent, until it ended.
async fn drain(mut rx: tokio::sync::mpsc::Receiver<Result<SessionEvent>>) -> Vec<Result<SessionEvent>> {
    let mut out = Vec::new();
    while let Some(e) = rx.recv().await {
        out.push(e);
    }
    out
}

#[tokio::test]
async fn streams_replay_then_follow_until_the_end() {
    let (_d, n) = harness();
    let s = n.sessions.clone();
    let p = client("c_a");
    let id = start(&n, &p, "one").await;
    s.sync(WriteOp::default()).await.unwrap();
    // Without follow: what is stored.
    let (tx, rx) = crate::services_m15::Sender::channel();
    let req = StreamEventsRequest { session_id: id.clone(), ..Default::default() };
    s.stream(&p, &req, &tx).await.unwrap();
    drop(tx);
    let stored = drain(rx).await;
    assert!(!stored.is_empty() && stored.iter().all(|e| e.is_ok()));

    // Following, with drafts.
    let l = s.live(&id).unwrap();
    s.deliver(
        &l,
        event(Kind::AgentDraft(Box::new(AgentDraft { text: "hal".into(), whole: true, ..Default::default() }))),
    );
    let (tx, rx) = crate::services_m15::Sender::channel();
    let req = StreamEventsRequest { session_id: id.clone(), follow: true, partial: true, ..Default::default() };
    let task = {
        let (s, p) = (s.clone(), p.clone());
        tokio::spawn(async move { s.stream(&p, &req, &tx).await })
    };
    for _ in 0..100 {
        if !l.mu.lock().unwrap().subs.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(s.following(&id, "c_a") && !s.following(&id, "c_b"));
    s.deliver(&l, event(Kind::AgentDraft(Box::new(AgentDraft { text: "f".into(), ..Default::default() }))));
    settle_idle(&n, &id, 1);
    s.status_changed(&l, IDLE, "done");
    s.archive(&p, &id).await.unwrap();
    task.await.unwrap().unwrap();
    let got: Vec<SessionEvent> = drain(rx).await.into_iter().map(|e| e.unwrap()).collect();
    let (replayed, rest) = got.split_at(stored.len());
    assert_eq!(
        replayed.iter().map(|e| e.seq).collect::<Vec<_>>(),
        stored.iter().map(|e| e.as_ref().unwrap().seq).collect::<Vec<_>>()
    );
    let drafts: Vec<_> = rest
        .iter()
        .filter_map(|e| match &e.kind {
            Some(Kind::AgentDraft(d)) => Some((d.text.clone(), d.whole)),
            _ => None,
        })
        .collect();
    assert_eq!(drafts, vec![("hal".to_string(), true), ("f".to_string(), false)], "the draft so far, then its pieces");
    assert!(matches!(&rest.last().unwrap().kind, Some(Kind::Status(st)) if st.status == ARCHIVED), "{rest:?}");
    assert!(!s.following(&id, "c_a"));
}

#[tokio::test]
async fn a_stream_that_falls_behind_is_let_go() {
    let (_d, n) = harness();
    let s = n.sessions.clone();
    let p = client("c_a");
    let id = start(&n, &p, "one").await;
    s.sync(WriteOp::default()).await.unwrap();
    let l = s.live(&id).unwrap();
    let (tx, mut rx) = crate::services_m15::Sender::channel();
    let req = StreamEventsRequest { session_id: id.clone(), follow: true, ..Default::default() };
    let task = {
        let (s, p) = (s.clone(), p.clone());
        tokio::spawn(async move { s.stream(&p, &req, &tx).await })
    };
    for _ in 0..100 {
        if !l.mu.lock().unwrap().subs.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    // The stream's reader reads nothing meanwhile.
    for i in 0..400 {
        let mut e = event(Kind::Error(Box::new(ErrorEvent { message: format!("e{i}"), ..Default::default() })));
        e.seq = 1000 + i;
        s.deliver(&l, e);
    }
    assert!(l.mu.lock().unwrap().subs.is_empty());
    let mut got = 0;
    while let Some(e) = rx.recv().await {
        assert!(e.is_ok());
        got += 1;
    }
    assert!(got >= 256, "{got}");
    let e = task.await.unwrap().unwrap_err();
    assert_eq!(e.code, ErrorCode::ResourceExhausted);
    assert!(crate::text(&e).starts_with("event stream fell behind; resume with after_seq=1"), "{e:?}");
}

#[tokio::test]
async fn dispatch_claims_queued_sessions_in_order_while_slots_are_free() {
    let (_d, n) = harness();
    let s = &n.sessions;
    let a = start(&n, &client("c_a"), "first").await;
    let b = start(&n, &client("c_a"), "second").await;
    let c = start(&n, &client("c_a"), "third").await;
    // Nothing starts an agent before M1.6.
    s.dispatch();
    assert_eq!(status(&n, &a), QUEUED);
    let claimed = Arc::new(Mutex::new(Vec::new()));
    let seen = claimed.clone();
    *s.preparing_hook.lock().unwrap() = Some(Arc::new(move |id: &str| seen.lock().unwrap().push(id.to_string())));
    // Another at work: no limit here (Limits.max_concurrent 0).
    settle_idle(&n, &c, 0);
    {
        let l = s.live(&c).unwrap();
        let mut st = l.mu.lock().unwrap();
        s.set_status_locked(&mut st, RUNNING);
    }
    s.dispatch();
    assert_eq!(*claimed.lock().unwrap(), vec![a.clone(), b.clone()], "oldest first");
    assert_eq!((status(&n, &a), status(&n, &b)), (PREPARING.into(), PREPARING.into()));
    s.sync(WriteOp::default()).await.unwrap();
    let evs = n.st.events(&a, 0, 10).unwrap();
    assert!(matches!(&evs.last().unwrap().kind, Some(Kind::Status(st)) if st.status == PREPARING));
    // An interrupt of a start being prepared is left to its prepare.
    s.interrupt(&s.live(&a).unwrap(), "interrupted by c_a");
    let l = s.live(&a).unwrap();
    let st = l.mu.lock().unwrap();
    assert_eq!(st.row.status, PREPARING);
    assert_eq!(st.stop.as_ref().unwrap().message, "interrupted by c_a");
}

#[tokio::test]
async fn queued_while_memory_is_low() {
    let (_d, n) = harness();
    let s = &n.sessions;
    let low = Arc::new(AtomicBool::new(true));
    let is_low = low.clone();
    *s.memory_low.lock().unwrap() = Some(Arc::new(move || {
        if is_low.load(Ordering::SeqCst) {
            (true, "300 MB of 16384 MB free (needs 1638 MB)".to_string())
        } else {
            (false, String::new())
        }
    }));
    *s.preparing_hook.lock().unwrap() = Some(Arc::new(|_: &str| {}));
    let id = start(&n, &client("c_a"), "hello").await;
    s.dispatch();
    s.dispatch();
    let sess = s.get(&client("c_a"), &id).unwrap();
    assert_eq!(sess.status, QUEUED);
    assert_eq!(sess.progress.phase, dispatch::PHASE_QUEUED_LOW_MEMORY);
    s.sync(WriteOp::default()).await.unwrap();
    let said = n
        .st
        .events(&id, 0, 100)
        .unwrap()
        .iter()
        .filter(|e| matches!(&e.kind, Some(Kind::Status(st)) if st.reason.starts_with("waiting for memory: 300 MB")))
        .count();
    assert_eq!(said, 1, "said why once");
    assert!(s.dispatch_mu.lock().unwrap().is_some(), "it looks again");
    low.store(false, Ordering::SeqCst);
    *s.dispatch_mu.lock().unwrap() = None;
    s.dispatch();
    assert_eq!(status(&n, &id), PREPARING);
    assert!(!s.live(&id).unwrap().mu.lock().unwrap().held_memory);
}

#[tokio::test]
async fn rollback_refusals_and_what_it_reads_of_the_turns() {
    let (_d, n) = harness();
    let s = &n.sessions;
    let p = client("c_a");
    let id = start(&n, &p, "one").await;
    let both = RollbackSessionRequest { session_id: id.clone(), turn: 1, message_seq: 3, ..Default::default() };
    let e = s.rollback(&p, &both).await.unwrap_err();
    assert_eq!(crate::text(&e), "give a turn or a message to roll back to, not both");
    let delete = RollbackSessionRequest { session_id: id.clone(), delete_new_files: true, ..Default::default() };
    assert_eq!(s.rollback(&p, &delete).await.unwrap_err().code, ErrorCode::PermissionDenied);
    assert_eq!(s.rollback(&owner(), &delete).await.unwrap_err().code, ErrorCode::InvalidArgument);
    // In place: no snapshots.
    s.live(&id).unwrap().mu.lock().unwrap().row.workspace = Workspace::WORKSPACE_IN_PLACE.into();
    let e = s.rollback(&p, &RollbackSessionRequest { session_id: id.clone(), ..Default::default() }).await.unwrap_err();
    assert!(crate::text(&e).contains("works in place"), "{e:?}");
    {
        let l = s.live(&id).unwrap();
        l.mu.lock().unwrap().row.workspace = Workspace::WORKSPACE_WORKTREE.into();
    }
    let e = s.rollback(&p, &RollbackSessionRequest { session_id: id.clone(), ..Default::default() }).await.unwrap_err();
    assert_eq!(code_key(&e), (ErrorCode::FailedPrecondition, "turn_in_progress".into()), "{e:?}");
    settle_idle(&n, &id, 0);
    let e = s.rollback(&p, &RollbackSessionRequest { session_id: id.clone(), ..Default::default() }).await.unwrap_err();
    assert_eq!(crate::text(&e), format!("session {id} has no turns to roll back"));

    // Two turns, each begun by a message; a third message joins the second.
    let l = s.live(&id).unwrap();
    let emit = |k: Kind| s.emit(&l, event(k));
    let msg = |t: &str| Kind::UserMessage(Box::new(UserMessage { text: t.into(), ..Default::default() }));
    emit(Kind::TurnStarted(Box::new(TurnStarted { turn: 1, ..Default::default() })));
    emit(msg("one"));
    emit(Kind::TurnCompleted(Box::new(TurnCompleted { turn: 1, result: "first".into(), ..Default::default() })));
    emit(Kind::TurnStarted(Box::new(TurnStarted { turn: 2, ..Default::default() })));
    emit(msg("two"));
    emit(msg("joined"));
    emit(Kind::TurnCompleted(Box::new(TurnCompleted { turn: 2, result: "second".into(), ..Default::default() })));
    settle_idle(&n, &id, 2);
    s.sync(WriteOp::default()).await.unwrap();
    let seq_of = |t: &str| {
        n.st.events(&id, 0, 100)
            .unwrap()
            .into_iter()
            .rev()
            .find(|e| matches!(&e.kind, Some(Kind::UserMessage(m)) if m.text == t))
            .unwrap()
            .seq
    };
    let (first, second, joined) = (seq_of("one"), seq_of("two"), seq_of("joined"));
    assert_eq!(s.turn_begun_by(&id, first).unwrap(), 1);
    assert_eq!(s.turn_begun_by(&id, second).unwrap(), 2);
    let e = s.turn_begun_by(&id, joined).unwrap_err();
    assert_eq!(code_key(&e), (ErrorCode::FailedPrecondition, "target_missing".into()));
    assert_eq!(crate::text(&e), format!("event {joined} of session {id} did not begin a turn"));
    let e = s.turn_begun_by(&id, first + 1).unwrap_err();
    assert!(crate::text(&e).ends_with("is not a message to it"), "{e:?}");
    assert_eq!(s.turn_end(&id, 1).unwrap().result, "first");
    assert_eq!(s.turn_end(&id, 2).unwrap().result, "second");
    assert!(s.turn_end(&id, 3).is_none());
    assert_eq!(s.turn_snapshot(&id, "base", 2).unwrap(), "base", "no turn left a snapshot");
    let e = s
        .rollback(&p, &RollbackSessionRequest { session_id: id.clone(), turn: 2, ..Default::default() })
        .await
        .unwrap_err();
    assert_eq!(crate::text(&e), format!("session {id} has 2 turns: roll back to a turn from 0 to 1"));
    // Its worktree can't be read (it has none): nothing is rolled back, and
    // the session is let go.
    let r = s
        .rollback(&p, &RollbackSessionRequest { session_id: id.clone(), message_seq: second, ..Default::default() })
        .await;
    assert!(r.is_err(), "{r:?}");
    assert!(l.mu.lock().unwrap().rollback.is_none());
    assert_eq!(status(&n, &id), IDLE);
    let preview = PreviewRollbackRequest { session_id: id.clone(), turn: 1, ..Default::default() };
    assert!(s.preview_rollback(&p, &preview).await.is_err());
    // A turn a rollback discarded is no target.
    s.emit(&l, event(Kind::RolledBack(Box::new(RolledBack { turn: 1, last_turn: 2, ..Default::default() }))));
    s.sync(WriteOp::default()).await.unwrap();
    let e = s.turn_begun_by(&id, second).unwrap_err();
    assert_eq!(crate::text(&e), format!("event {second} of session {id} began turn 2, which a rollback discarded"));
    assert_eq!(s.turn_begun_by(&id, first).unwrap(), 1);
}

/// The owner's own list of its machine's projects, which an open window
/// reads every second, asks git nothing; the call agents make says each
/// project's base branch.
#[tokio::test]
async fn the_owners_list_asks_git_nothing() {
    use aide_session::LocalMachine as _;
    let (_d, n) = harness();
    let demo = n.st.project("demo").unwrap().unwrap();
    n.st.put_project(&Project { default_base_ref: "HEAD".into(), ..demo }).unwrap();
    let mut told = n.rpc_list_projects(owner(), Default::default()).await.unwrap();
    assert_ne!(told.projects[0].base, "", "the call says the base");
    told.projects[0].base.clear();
    assert_eq!(n.local().list_projects().await.unwrap(), told);
}

#[tokio::test]
async fn the_services_dispatch() {
    let (_d, n) = harness();
    // The machine's custom agents: the owner's alone.
    assert!(n.rpc_list_custom_agents(owner(), Default::default()).await.unwrap().agents.is_empty());
    let e = n.rpc_list_custom_agents(client("c_a"), Default::default()).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::PermissionDenied);
    // Projects: the owner's, a client's grant's.
    let all = n.rpc_list_projects(owner(), Default::default()).await.unwrap();
    assert_eq!(all.projects.iter().map(|p| p.project_id.as_str()).collect::<Vec<_>>(), vec!["demo"]);
    assert_eq!(all.projects[0].base, "", "in place: no base");
    let other = Principal::client("c_o", grant("c_o", &["other"]));
    assert!(n.rpc_list_projects(other, Default::default()).await.unwrap().projects.is_empty());
    let json = String::from_utf8(serde_json::to_vec(&n.projects(&owner(), false).await.unwrap()).unwrap()).unwrap();
    assert!(json.contains(r#""projectId":"demo""#), "{json}");
    // Admin calls are the owner's.
    let e = n.rpc_update_machine(client("c_a"), Default::default()).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::PermissionDenied);
    let e = n.rpc_push_revocations(client("c_a"), Default::default()).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::PermissionDenied);
    // Unsigned: settings only, for this machine.
    use aide_identity::pb::__buffa::oneof::admin_command::Command;
    let cmd =
        aide_identity::pb::AdminCommand { command: Some(Command::SetHer(Default::default())), ..Default::default() };
    let req = mv1::ApplyAdminCommandRequest { settings: MessageField::some(cmd), ..Default::default() };
    let e = n.rpc_apply_admin_command(owner(), req).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::PermissionDenied);
    assert!(crate::text(&e).starts_with("only settings"), "{e:?}");
    let cmd = aide_identity::pb::AdminCommand {
        command: Some(Command::SetAgentKickoffPack(Default::default())),
        owner_id: "o_else".into(),
        ..Default::default()
    };
    let e = n.apply_settings(&cmd).await.unwrap_err();
    assert_eq!(crate::text(&e), "settings for another owner or machine");
    // The kickoff pack's admin command.
    let cmd = aide_identity::pb::AdminCommand {
        command: Some(Command::SetAgentKickoffPack(Box::new(aide_identity::pb::SetAgentKickoffPack {
            agent: "fake".into(),
            enabled: true,
            ..Default::default()
        }))),
        ..Default::default()
    };
    assert_eq!(n.apply_admin(&cmd, "owner").await.unwrap(), "fake kickoff pack enabled");
    // Without an owner, no signed command verifies.
    let e = n.apply_admin_command(None).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::PermissionDenied);
}
