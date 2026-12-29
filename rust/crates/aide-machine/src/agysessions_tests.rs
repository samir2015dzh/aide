//! agy_integration_test.go's TestAntigravityArchiveStatsAndSearch, and
//! the paging and paths of agysessions.go.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use aide_agy::agyapp::agyfixture::{self, step};
use aide_proto::aide::session::v1::__buffa::oneof::session_event::Kind;
use buffa_types::google::protobuf::Timestamp;

use super::*;
use crate::machine::Config;
use crate::store::{SessionRow, put_session};

const APP_ONLY: &str = "aaaaaaaa-1111-4111-8111-111111111111";
const MANAGED_REF: &str = "bbbbbbbb-2222-4222-8222-222222222222";
const WORKTREE_APP: &str = "cccccccc-3333-4333-8333-333333333333";

fn ts(t: SystemTime) -> Timestamp {
    let (seconds, nanos) = agyfixture::unix_parts(t);
    Timestamp { seconds, nanos: nanos as i32, ..Default::default() }
}

fn ev(seq: u64, at: SystemTime, kind: Kind) -> sv1::SessionEvent {
    sv1::SessionEvent { seq, ts: MessageField::some(ts(at)), kind: Some(kind), ..Default::default() }
}

/// A machine whose login shell has GEMINI_HOME=gemini_home.
fn machine(dir: &Path, gemini_home: &Path) -> Arc<Machine> {
    let n = Machine::open_for_test(Config {
        data_dir: dir.to_path_buf(),
        log: Some(Arc::new(|_, _, _| {})),
        ..Default::default()
    })
    .unwrap()
    .shared();
    TEST_ENV
        .lock()
        .unwrap()
        .push((n.sessions.data_dir.clone(), vec![format!("GEMINI_HOME={}", gemini_home.display())]));
    n
}

fn row(id: &str, provider_ref: &str, t0: SystemTime) -> SessionRow {
    SessionRow {
        id: id.into(),
        project_id: "demo".into(),
        agent: "antigravity".into(),
        model: "gemini-4-carbon".into(),
        status: sv1::SessionStatus::SESSION_STATUS_IDLE.into(),
        created_by: "owner".into(),
        provider_ref: provider_ref.into(),
        created_at: t0,
        updated_at: t0,
        ..Default::default()
    }
}

#[tokio::test]
async fn antigravity_archive_stats_and_search() {
    let tmp = tempfile::tempdir().unwrap();
    let gemini = tmp.path().join("gemini");
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let agy_dir = agyapp::folder_for(&[format!("GEMINI_HOME={}", gemini.display())]);
    let agy = Path::new(&agy_dir);
    let t0 = SystemTime::now() - Duration::from_secs(600);
    let sec = |n| Duration::from_secs(n);
    let _a = agyfixture::db(
        agy,
        APP_ONLY,
        "file:///tmp/standalone-proj",
        &[
            (14, step(19, 2, "optimize uniqueArchiveTokenTarget", t0)),
            (15, step(20, 1, "refactored uniqueArchiveTokenTarget cleanly", t0 + sec(10))),
        ],
    );
    let _m = agyfixture::db(
        agy,
        MANAGED_REF,
        "file:///tmp/managed-proj",
        &[(14, step(19, 2, "managed duplicate", t0)), (15, step(20, 1, "managed reply", t0 + sec(5)))],
    );
    let n = machine(&data, &gemini);
    let owner = Principal::owner();

    // An archive entry in Aide's worktrees.
    let wt = aide_base::paths::join(&[&n.sessions.data_dir, "worktrees", "s_wt_dummy"]);
    let _w = agyfixture::db(
        agy,
        WORKTREE_APP,
        &format!("file:///{}", wt.trim_start_matches('/')),
        &[(14, step(19, 2, "worktree duplicate", t0)), (15, step(20, 1, "worktree reply", t0 + sec(5)))],
    );

    // An Aide-managed Antigravity session whose turn ran (Go's fakeacp
    // "tokens 4000 300 3200 400"), and another row holding MANAGED_REF.
    n.st.with_db(|db| put_session(db, &row("s_agy_1", "", t0))).unwrap();
    n.st.with_db(|db| put_session(db, &row("s_dedup_ref", MANAGED_REF, t0))).unwrap();
    let usage = sv1::Usage {
        input_tokens: 4000,
        output_tokens: 300,
        cache_read_tokens: 3200,
        cache_write_tokens: 400,
        ..Default::default()
    };
    for e in [
        ev(1, t0, Kind::TurnStarted(Box::new(sv1::TurnStarted { turn: 1, ..Default::default() }))),
        ev(
            2,
            t0,
            Kind::UserMessage(Box::new(sv1::UserMessage {
                text: "say uniqueManagedTokenTarget".into(),
                ..Default::default()
            })),
        ),
        ev(
            3,
            t0 + sec(1),
            Kind::AgentMessage(Box::new(sv1::AgentMessage {
                text: "uniqueManagedTokenTarget".into(),
                ..Default::default()
            })),
        ),
        ev(
            4,
            t0 + sec(2),
            Kind::TurnCompleted(Box::new(sv1::TurnCompleted {
                turn: 1,
                usage: MessageField::some(usage),
                ..Default::default()
            })),
        ),
    ] {
        n.st.append_event("s_agy_1", &e).unwrap();
    }

    let listed = n.rpc_list_antigravity_sessions(owner.clone(), Default::default()).await.unwrap();
    assert!(listed.sessions.len() == 1 && listed.sessions[0].session_id == APP_ONLY, "{:?}", listed.sessions);
    assert_eq!(listed.folder, agy_dir);

    let read = n
        .rpc_read_antigravity_session(
            owner.clone(),
            mv1::ReadAntigravitySessionRequest { session_id: APP_ONLY.into(), ..Default::default() },
        )
        .await
        .unwrap();
    assert!(read.stats.is_set() && read.session.as_option().unwrap().session_id == APP_ONLY, "{read:?}");
    assert_eq!(read.events.len(), 2);

    let stats = n
        .rpc_get_session_stats(
            owner.clone(),
            sv1::GetSessionStatsRequest { session_id: "s_agy_1".into(), ..Default::default() },
        )
        .await
        .unwrap();
    assert!(
        stats.turns.len() == 1
            && stats.cache_read_tokens == 3200
            && stats.cache_write_tokens == 400
            && stats.reference_cost_usd > 0.0,
        "{stats:?}"
    );
    assert!(n.estimate_turn_cost("antigravity", "gemini-4-carbon", 10_000, 1_000).is_some_and(|c| c > 0.0));

    // Both the app's conversation and Aide's session, not those left out.
    let req = mv1::SearchAntigravitySessionsRequest {
        query: "TokenTarget".into(),
        scope: "all".into(),
        ..Default::default()
    };
    let hits = n.rpc_search_antigravity_sessions(owner.clone(), req).await.unwrap().hits;
    let got_app = hits.iter().any(|h| h.session_id == APP_ONLY && h.is_app_session);
    let got_managed = hits.iter().any(|h| h.session_id == "s_agy_1" && !h.is_app_session);
    assert!(got_app && got_managed, "{hits:?}");
    assert!(!hits.iter().any(|h| h.session_id == MANAGED_REF || h.session_id == WORKTREE_APP), "{hits:?}");
    // Newest first: the app's reply came 10 s after the turn began, Aide's at 1 s.
    assert_eq!(hits[0].session_id, APP_ONLY);

    // Owner only; the pages' rules.
    let client = Principal::client("c_x", Default::default());
    let e = n.rpc_list_antigravity_sessions(client.clone(), Default::default()).await.unwrap_err();
    assert_eq!(e.to_string(), crate::cerr(ErrorCode::PermissionDenied, "owner only").to_string());
    assert!(n.rpc_search_antigravity_sessions(client, Default::default()).await.is_err());
    let read = |req: mv1::ReadAntigravitySessionRequest| {
        let n = n.clone();
        let owner = owner.clone();
        async move { n.rpc_read_antigravity_session(owner, req).await.unwrap_err().to_string() }
    };
    let both = mv1::ReadAntigravitySessionRequest {
        session_id: APP_ONLY.into(),
        after_seq: 1,
        before_seq: 2,
        ..Default::default()
    };
    assert!(read(both).await.contains("give after_seq or before_seq, not both"));
    let big = mv1::ReadAntigravitySessionRequest { session_id: APP_ONLY.into(), limit: 1001, ..Default::default() };
    assert!(read(big).await.contains("at most 1000 events per page"));
    let gone = mv1::ReadAntigravitySessionRequest { session_id: "nope".into(), ..Default::default() };
    assert!(read(gone).await.contains("the Antigravity app has no conversation \"nope\" here"));
    let page = n
        .rpc_read_antigravity_session(
            owner.clone(),
            mv1::ReadAntigravitySessionRequest {
                session_id: APP_ONLY.into(),
                limit: 1,
                view: sv1::EventView::EVENT_VIEW_BASIC.into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(page.events.len() == 1 && page.events[0].seq == 2 && page.has_more_before && !page.has_more_after);

    // No archive here at all.
    let empty = tmp.path().join("empty");
    let n2 = machine(&tmp.path().join("data2"), &empty);
    assert!(n2.rpc_list_antigravity_sessions(owner.clone(), Default::default()).await.unwrap().sessions.is_empty());
    let gone = mv1::ReadAntigravitySessionRequest { session_id: APP_ONLY.into(), ..Default::default() };
    let e = n2.rpc_read_antigravity_session(owner, gone).await.unwrap_err().to_string();
    assert!(e.contains("the Antigravity app keeps no conversations on this machine"), "{e}");
    n.close();
    n2.close();
}

#[test]
fn event_pages() {
    let evs: Vec<sv1::SessionEvent> = (1..=10).map(|seq| sv1::SessionEvent { seq, ..Default::default() }).collect();
    let seqs = |(p, b, a): (Vec<sv1::SessionEvent>, bool, bool)| (p.iter().map(|e| e.seq).collect::<Vec<_>>(), b, a);
    assert_eq!(seqs(event_page(&evs, 0, 0, 3)), (vec![8, 9, 10], true, false));
    assert_eq!(seqs(event_page(&evs, 2, 0, 3)), (vec![3, 4, 5], true, true));
    assert_eq!(seqs(event_page(&evs, 0, 3, 5)), (vec![1, 2], false, true));
    assert_eq!(seqs(event_page(&evs, 9, 0, 5)), (vec![10], true, false));
    assert_eq!(seqs(event_page(&evs, 10, 0, 5)), (vec![], true, false));
    assert_eq!(seqs(event_page(&evs, 0, 0, 50)), ((1..=10).collect(), false, false));
    assert_eq!(seqs(event_page(&[], 0, 0, 50)), (vec![], false, false));
}

#[test]
fn paths_inside() {
    assert!(is_path_inside("/a/b/c", "/a/b"));
    assert!(is_path_inside("/a/b/", "/a/b"));
    assert!(is_path_inside("/a/b/../b/c", "/a/b/"));
    assert!(!is_path_inside("/a/bc", "/a/b"));
    assert!(!is_path_inside("", "/a"));
    assert!(!is_path_inside("/a", " "));
    assert!(same_clean_path("/a/./b/", "/a/b"));
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path().to_string_lossy().into_owned();
    let file = tmp.path().join("f");
    std::fs::write(&file, "").unwrap();
    let got = existing_agy_folders(vec![
        d.clone(),
        String::new(),
        format!("{d}/"),
        file.to_string_lossy().into_owned(),
        format!("{d}/missing"),
    ]);
    assert_eq!(got, vec![d]);
}
