//! M3.7's tests with M1.6's harness (a child of tests_m16, for it):
//! sessionlist_test.go (TestListPages, TestWatchSessions), what M1.6 left
//! to the session list (TestUpdatedAtTracksLiveSessions, pinned_test's
//! first page, TestSessionDraft's watch).

use std::collections::HashSet;
use std::time::SystemTime;

use aide_proto::aide::session::v1::{ListSessionsRequest, SessionCursor, WatchSessionsResponse};
use buffa::MessageField;
use buffa_types::google::protobuf::Timestamp;

use super::*;
use crate::services_m15::Sender;
use aide_session::sessionlist::newest_first;

fn ids(ss: &[Session]) -> Vec<String> {
    ss.iter().map(|s| s.session_id.clone()).collect()
}

/// A watch of p's sessions, its first (empty) message read; it ends as
/// the receiver is dropped.
async fn watch(h: &Harness, p: &Principal) -> tokio::sync::mpsc::Receiver<Result<WatchSessionsResponse>> {
    let (tx, mut rx) = Sender::channel();
    let s = h.n.sessions.clone();
    let p = p.clone();
    tokio::spawn(async move {
        let _ = s.watch(&p, false, &tx).await;
    });
    let first = rx.recv().await.unwrap().unwrap();
    assert!(first.sessions.is_empty() && first.deleted_session_ids.is_empty(), "first message {first:?}");
    rx
}

/// TestListPages: pages of a limit, newest first, the unsettled (here a
/// session whose turn failed) after the first page as well; together all
/// of List's.
#[tokio::test]
async fn list_pages() {
    let h = harness(Limits::default_limits());
    let failed = h.start("fail boom").await;
    h.wait(&failed, IDLE).await;
    let mut all_ids = Vec::new();
    for _ in 0..12 {
        all_ids.push(h.start("say hi").await);
    }
    for id in &all_ids {
        h.wait(id, IDLE).await;
    }
    for id in &all_ids[3..8] {
        h.s().archive(&h.p, id).await.unwrap();
    }
    let (mut all, _) = h.s().list(&h.p, &ListSessionsRequest::default()).unwrap();
    assert_eq!(all.len(), 13);

    const LIMIT: usize = 4;
    let mut got: Vec<Session> = Vec::new();
    let mut before: Option<SessionCursor> = None;
    for page in 0.. {
        let req = ListSessionsRequest {
            limit: LIMIT as u32,
            before: before.clone().map(MessageField::some).unwrap_or_default(),
            ..Default::default()
        };
        let (mut list, next) = h.s().list(&h.p, &req).unwrap();
        if page == 0 {
            assert!(
                list.len() == LIMIT + 1 && list[LIMIT].session_id == failed,
                "first page {:?}: wants {LIMIT} and then the failed session {failed}",
                ids(&list)
            );
            list.truncate(LIMIT);
        }
        got.extend(list.iter().cloned());
        let Some(next) = next else { break };
        assert!(list.len() == LIMIT && next.session_id == list[LIMIT - 1].session_id, "page {page}: {:?}", ids(&list));
        before = Some(next);
    }
    assert!(got.windows(2).all(|w| newest_first(&w[0], &w[1]).is_le()), "not newest first: {:?}", ids(&got));
    all.sort_by(newest_first);
    assert_eq!(ids(&got), ids(&all));
}

/// TestWatchSessions: an empty message first, then each session the
/// caller can read as it starts and changes; not another's.
#[tokio::test]
async fn watch_sessions() {
    let h = harness(Limits::default_limits());
    let mut mine = watch(&h, &h.p).await;
    let other_grant = aide_identity::pb::Grant {
        grant_id: "g_other".into(),
        client_id: "c_other".into(),
        project_ids: vec!["*".into()],
        ..Default::default()
    };
    let mut other = watch(&h, &Principal::client("c_other", other_grant)).await;
    assert_eq!(h.n.m3_7.watchers.len(), 2);

    // The agent's start waits until the watch has seen the session start
    // (the fake agent's turn is quicker than a watch's interval).
    let go_on = h.rec.hold();
    let id = h.start("say hi").await;
    let mut seen = HashSet::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !seen.contains(&IDLE) {
        if seen.contains(&QUEUED) || seen.contains(&PREPARING) {
            let _ = go_on.send(true);
        }
        let m = tokio::time::timeout_at(deadline, mine.recv()).await.expect("not idle").unwrap().unwrap();
        for s in &m.sessions {
            assert_eq!(s.session_id, id, "watched another");
            seen.insert(s.status.as_known().unwrap());
        }
    }
    assert!(
        seen.contains(&QUEUED) || seen.contains(&PREPARING) || seen.contains(&RUNNING),
        "start not watched: {seen:?}"
    );
    if let Ok(m) = tokio::time::timeout(3 * crate::sessionlist::WATCH_EVERY, other.recv()).await {
        panic!("another client watched {m:?}");
    }

    // Deleted: said so, to those who could read it.
    h.s().archive(&h.p, &id).await.unwrap();
    h.s().delete(&Principal::owner(), &id).await.unwrap();
    loop {
        let m = tokio::time::timeout_at(deadline, mine.recv()).await.expect("no deletion").unwrap().unwrap();
        if m.deleted_session_ids == [id.clone()] {
            break;
        }
    }
    // A watch whose call went away is dropped.
    drop(mine);
    drop(other);
    wait_for("the watches to end", || h.n.m3_7.watchers.len() == 0).await;
}

/// TestUpdatedAtTracksLiveSessions: a live session's updated_at moves with
/// it, and List's since sees it.
#[tokio::test]
async fn updated_at_tracks_live_sessions() {
    let h = harness(Limits::default_limits());
    let before = SystemTime::now() - Duration::from_secs(1);
    let id = h.start("say one").await;
    let sess = h.wait(&id, IDLE).await;
    let at = |t: Option<&Timestamp>| SystemTime::try_from(t.unwrap().clone()).unwrap();
    let u = at(sess.updated_at.as_option());
    assert!(u >= before && u >= at(sess.created_at.as_option()), "updated_at {u:?}");
    let list = |since: SystemTime| {
        let req = ListSessionsRequest { since: MessageField::some(Timestamp::from(since)), ..Default::default() };
        h.s().list(&h.p, &req).unwrap().0.len()
    };
    assert_eq!(list(before), 1, "a session updated just now is not listed");
    assert_eq!(list(SystemTime::now() + Duration::from_secs(3600)), 0, "updated in the future");
}

/// TestSetSessionPinned295's first page: pinned sessions come on the
/// first page of one, with it.
#[tokio::test]
async fn pinned_on_the_first_page() {
    let mut h = harness(Limits::default_limits());
    let owner = Principal::owner();
    h.p = owner.clone();
    let old = h.start("say old").await;
    h.wait(&old, IDLE).await;
    // A second apart: the list shows whole seconds.
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let newer = h.start("say newer").await;
    h.wait(&newer, IDLE).await;
    h.s().set_pinned(&owner, &newer, true).unwrap();
    h.s().set_pinned(&owner, &old, true).unwrap();
    let (page, _) = h.s().list_page(&owner, &ListSessionsRequest { limit: 1, ..Default::default() }).unwrap();
    let got = ids(&page);
    assert!(got.contains(&old) && got.contains(&newer), "first page {got:?}, want both pinned");
}

/// TestSessionDraft's watch: a device that follows the list hears of the
/// owner's draft; an agent's watch does not see it.
#[tokio::test]
async fn draft_is_watched() {
    let mut h = harness(Limits::default_limits());
    let owner = Principal::owner();
    let agent = std::mem::replace(&mut h.p, owner.clone());
    let id = h.start("say hi").await;
    h.wait(&id, IDLE).await;
    let mut w = watch(&h, &owner).await;
    let mut wa = watch(&h, &agent).await;
    let req = aide_proto::aide::session::v1::SetSessionDraftRequest {
        session_id: id.clone(),
        text: "写到一半的".into(),
        ..Default::default()
    };
    h.s().set_draft(&owner, &req).unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let m = tokio::time::timeout_at(deadline, w.recv()).await.expect("the watch did not tell of the draft");
        let m = m.unwrap().unwrap();
        if let Some(s) = m.sessions.iter().find(|s| s.session_id == id && s.draft.is_set()) {
            assert_eq!(s.draft.text, "写到一半的");
            break;
        }
    }
    // The agent hears of it (it can read the session) without the draft.
    if let Ok(m) = tokio::time::timeout(5 * crate::sessionlist::WATCH_EVERY, wa.recv()).await {
        let m = m.unwrap().unwrap();
        assert!(m.sessions.iter().all(|s| s.draft.is_unset()), "an agent watched the owner's draft: {m:?}");
    }
}
