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

// ---- projectmerge_test.go, projectmerge298_test.go ----

use aide_identity::pb::__buffa::oneof::admin_command::Command;
use aide_identity::pb::{AddProject, AdminCommand, AgentDefaults, MergeProjects, Workspace};
use aide_proto::aide::machine::v1::{Automation, ListAutomationsResponse, Project as ListedProject};

async fn admin(h: &Harness, c: Command) -> Result<String> {
    h.n.exec_admin(&AdminCommand { command: Some(c), ..Default::default() }).await
}

async fn merge(h: &Harness, keep: &str, drop: &[&str]) -> Result<String> {
    let c = MergeProjects {
        keep_project_id: keep.into(),
        drop_project_ids: drop.iter().map(|d| d.to_string()).collect(),
        ..Default::default()
    };
    admin(h, Command::MergeProjects(Box::new(c))).await
}

async fn listed_projects(n: &Machine) -> HashMap<String, ListedProject> {
    let res = n.projects(&Principal::owner(), false).await.unwrap();
    res.projects.into_iter().map(|p| (p.project_id.clone(), p)).collect()
}

/// `mergeHarness`: projects acme and acme-2 of one folder, acme-2 the
/// older.
fn merge_harness(extra: Vec<(&str, Arc<dyn aide_provider::Provider>)>) -> (Harness, tempfile::TempDir) {
    let h = harness_with(Limits::default_limits(), extra);
    let dir = tempfile::tempdir().unwrap();
    crate::workspace::tests::test_repo_at(dir.path(), &[]);
    let path = dir.path().to_string_lossy().into_owned();
    for (id, path) in [("acme", format!("{path}/")), ("acme-2", path.clone())] {
        h.n.st
            .put_project(&Project { id: id.into(), path, default_base_ref: "HEAD".into(), ..Default::default() })
            .unwrap();
    }
    h.n.st
        .with_db(|db| db.execute("UPDATE projects SET created_at=created_at+10 WHERE project_id='acme'", []))
        .unwrap();
    (h, dir)
}

/// TestAddProjectSameFolder (工单 #297): a folder that is a project
/// already, added again under another id and written another way, is not a
/// second project: the one it is takes the new agent, and one open to all
/// agents makes it so.
#[tokio::test]
async fn add_project_same_folder() {
    let h = harness(Limits::default_limits());
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_string_lossy().into_owned();
    let add = async |id: &str, path: String, agents: &[&str]| {
        let c = AddProject {
            project_id: id.into(),
            path,
            workspace: Workspace::WORKSPACE_IN_PLACE.into(),
            agents: agents.iter().map(|a| a.to_string()).collect(),
            ..Default::default()
        };
        admin(&h, Command::AddProject(Box::new(c))).await.unwrap()
    };
    add("work", path.clone(), &["claude"]).await;
    let msg = add("work-2", format!("{path}/"), &["codex"]).await;
    assert!(msg.contains("project work"), "added again: {msg:?}");
    let ps = listed_projects(&h.n).await;
    assert!(
        !ps.contains_key("work-2") && ps["work"].agents == ["claude", "codex"] && ps["work"].duplicate_of.is_empty()
    );
    add("work-3", path.clone(), &[]).await;
    let ps = listed_projects(&h.n).await;
    assert!(!ps.contains_key("work-3") && ps["work"].agents.is_empty(), "open to all: {:?}", ps["work"]);
    // Its own id again: as before, its settings as given.
    add("work", path, &["claude"]).await;
    assert_eq!(listed_projects(&h.n).await["work"].agents, ["claude"]);
}

/// TestMergeProjects (工单 #297): two projects of one folder are listed as
/// duplicates of the older; merged, one is left with the agents of both,
/// and the sessions, automations and agent defaults of the other are its.
#[tokio::test]
async fn merge_projects() {
    let (h, _dir) = merge_harness(vec![("codex", Arc::new(aide_provider::fake::Provider))]);
    let mut acme = h.n.st.project("acme").unwrap().unwrap();
    acme.agents = vec!["codex".into()];
    h.n.st.put_project(&acme).unwrap();
    let mut acme2 = h.n.st.project("acme-2").unwrap().unwrap();
    acme2.agents = vec!["codex".into(), "claude".into()];
    h.n.st.put_project(&acme2).unwrap();
    let other = tempfile::tempdir().unwrap();
    crate::workspace::tests::test_repo_at(other.path(), &[]);
    h.n.st
        .put_project(&Project {
            id: "other".into(),
            path: other.path().to_string_lossy().into_owned(),
            default_base_ref: "HEAD".into(),
            ..Default::default()
        })
        .unwrap();
    let ps = listed_projects(&h.n).await;
    assert_eq!(ps["acme"].duplicate_of, "acme-2");
    assert!(
        ps["acme-2"].duplicate_of.is_empty()
            && ps["other"].duplicate_of.is_empty()
            && ps["demo"].duplicate_of.is_empty()
    );

    let start = async |project: &str| {
        let req = StartSessionRequest {
            project_id: project.into(),
            agent: "codex".into(),
            prompt: "say one".into(),
            ..Default::default()
        };
        let id = h.s().start(&h.p, &req).await.unwrap().session_id;
        h.wait(&id, IDLE).await;
        id
    };
    let a = start("acme").await;
    let b = start("acme-2").await;
    let d = AgentDefaults { agent: "codex".into(), project: "acme".into(), ..Default::default() };
    admin(&h, Command::SetAgentDefaults(Box::new(d))).await.unwrap();
    // An automation of acme (M3.5 saves them; here as it stores them).
    let au = Automation {
        automation_id: "au_1".into(),
        name: "早报".into(),
        project_id: "acme".into(),
        ..Default::default()
    };
    h.n.st.set_proto("automations", &ListAutomationsResponse { automations: vec![au], ..Default::default() }).unwrap();

    for bad in [&["acme-2", "other"][..], &["acme-2", "acme-2"], &["acme-2"], &["nosuch", "acme"]] {
        assert!(merge(&h, bad[0], &bad[1..]).await.is_err(), "merged {bad:?}");
    }
    assert_eq!(merge(&h, "acme-2", &["nosuch"]).await.unwrap_err().code, ErrorCode::NotFound);
    let msg = merge(&h, "acme-2", &["acme"]).await.unwrap();
    assert!(msg.contains("merged into acme-2"), "{msg:?}");

    let ps = listed_projects(&h.n).await;
    assert!(!ps.contains_key("acme"));
    assert_eq!(ps["acme-2"].agents, ["codex", "claude"]);
    assert!(ps["acme-2"].duplicate_of.is_empty());
    for id in [&a, &b] {
        assert_eq!(h.s().get(&h.p, id).unwrap().project_id, "acme-2");
        assert_eq!(h.n.st.session(id).unwrap().unwrap().project_id, "acme-2");
    }
    assert_eq!(h.n.default_project("codex"), "acme-2");
    let mut l = ListAutomationsResponse::default();
    h.n.st.get_proto("automations", &mut l).unwrap();
    assert_eq!(l.automations[0].project_id, "acme-2");
    // A session of the merged-away project goes on, in the one kept.
    h.send(&a, "say two").await;
    h.wait(&a, IDLE).await;
    assert_eq!(h.n.st.session(&a).unwrap().unwrap().project_id, "acme-2");
}

/// TestStartInMergedProject (工单 #298): once merged, a project's id still
/// starts sessions, in the project kept, which the client's grant must
/// allow; the kept project lists the id merged into it.
#[tokio::test]
async fn start_in_merged_project() {
    let (h, _dir) = merge_harness(Vec::new());
    merge(&h, "acme-2", &["acme"]).await.unwrap();
    assert_eq!(listed_projects(&h.n).await["acme-2"].merged_project_ids, ["acme"]);
    let req = StartSessionRequest {
        project_id: "acme".into(),
        agent: "fake".into(),
        prompt: "say one".into(),
        ..Default::default()
    };
    let s = h.s().start(&h.p, &req).await.unwrap();
    assert_eq!(s.project_id, "acme-2");
    h.wait(&s.session_id, IDLE).await;
    let g = aide_identity::pb::Grant {
        grant_id: "g_old".into(),
        client_id: "c_old".into(),
        machine_ids: vec!["*".into()],
        project_ids: vec!["acme".into()],
        agents: vec!["*".into()],
        ..Default::default()
    };
    let e = h.s().start(&Principal::client("c_old", g), &req).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::PermissionDenied, "a grant of the merged project alone");
}

/// TestStartOnItsWayWhenMerged (工单 #299): a start that read its
/// project's id just before a merge finds the project kept.
#[tokio::test]
async fn start_on_its_way_when_merged() {
    let (h, _dir) = merge_harness(Vec::new());
    merge(&h, "acme-2", &["acme"]).await.unwrap();
    assert_eq!(h.s().session_project("acme", "").unwrap().map(|p| p.id), Some("acme-2".into()));
    assert!(h.s().session_project("nope", "").unwrap().is_none());
}

/// TestMergeWhileTurnsRun (工单 #298): a merge while turns run in both
/// projects loses no turn; every session is the kept project's, and so is
/// the work counted.
#[tokio::test]
async fn merge_while_turns_run() {
    let (h, _dir) = merge_harness(Vec::new());
    let mut ids = Vec::new();
    for i in 0..6 {
        let req = StartSessionRequest {
            project_id: ["acme", "acme-2"][i % 2].into(),
            agent: "fake".into(),
            prompt: "sleep 150ms\nsay one".into(),
            ..Default::default()
        };
        ids.push(h.s().start(&h.p, &req).await.unwrap().session_id);
    }
    let more = async {
        for id in &ids[..2] {
            h.wait(id, IDLE).await;
            h.send(id, "sleep 50ms\nsay two").await;
        }
    };
    let (m, ()) = tokio::join!(merge(&h, "acme-2", &["acme"]), more);
    m.unwrap();
    let mut turns = 0;
    for id in &ids {
        let s = h.wait(id, IDLE).await;
        turns += s.progress.turn_count;
        assert_eq!(h.n.st.session(id).unwrap().unwrap().project_id, "acme-2");
    }
    assert_eq!(turns, 8);
    h.s().sync(crate::writer::WriteOp::default()).await.unwrap();
    assert_eq!(crate::work::tests::work_keys(&h.n.st), ["c_test/fake/acme-2"]);
    // Since yesterday, for turns over midnight.
    let day = (jiff::Timestamp::now() - jiff::SignedDuration::from_hours(24)).strftime("%Y-%m-%d").to_string();
    let got = crate::work::tests::count_work(&h.n.st, "UTC", &day, 2, false);
    assert_eq!((got.turns, got.sessions), (8, 6), "{got:?}");
}
