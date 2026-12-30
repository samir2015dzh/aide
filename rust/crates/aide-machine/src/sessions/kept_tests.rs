use aide_identity::pb::__buffa::oneof::admin_command::Command;
use aide_identity::pb::{AdminCommand, AgentDefaults, Grant, TaskVisibility};
use aide_proto::aide::session::v1::{
    Answer, AnswerQuestionRequest, GetSessionInsightsRequest, ListEventsRequest, ListSessionsRequest, SessionInsights,
};

use super::*;
use crate::insights::insights_key;
use crate::sessions::tests_m16::m35::WAITING;

/// `archiveReason`: the reason of the session's last archived status.
fn archive_reason(h: &Harness, id: &str) -> String {
    h.events(id)
        .iter()
        .rev()
        .find_map(|e| match &e.kind {
            Some(Kind::Status(s)) if s.status == ARCHIVED => Some(s.reason.clone()),
            _ => None,
        })
        .unwrap_or_default()
}

/// TestArchiveKeepsUnsavedWorktree: a worktree holding changes the last
/// turn's snapshot lacks is kept when the session is archived, and the
/// session says so; unarchiving goes on in it, and the next turn's snapshot
/// takes the changes.
#[tokio::test]
async fn archive_keeps_unsaved_worktree() {
    let h = harness(Limits::default_limits());
    let id = h.start("write a.txt one\nsay one").await;
    h.wait(&id, IDLE).await;
    let wt = h.s().ws_path(&id);
    std::fs::write(Path::new(&wt).join("a.txt"), "edited by hand\n").unwrap();
    std::fs::write(Path::new(&wt).join("new.txt"), "new\n").unwrap();
    let sess = h.s().archive(&h.p, &id).await.unwrap();
    assert!(sess.status == ARCHIVED && sess.workspace_kept, "archive returned {sess:?}");
    assert!(h.s().ws_exists(&id), "the worktree with unsaved changes was removed");
    assert!(h.s().get(&h.p, &id).unwrap().workspace_kept, "get after the archive");
    let why = archive_reason(&h, &id);
    assert!(why.contains("worktree kept: 2 paths"), "archived status says {why:?}");

    let sess = h.s().unarchive(&h.p, &id).await.unwrap();
    assert!(!sess.workspace_kept, "an unarchived session still says its worktree is kept");
    file_is(&wt, "a.txt", "edited by hand\n");
    file_is(&wt, "new.txt", "new\n");
    h.send(&id, "write b.txt two\nsay two").await;
    h.wait(&id, IDLE).await;
    let req = GetDiffRequest { session_id: id.clone(), ..Default::default() };
    let diff = h.s().diff(&h.p, &req).await.unwrap().diff;
    assert!(
        diff.contains("new.txt") && diff.contains("edited by hand"),
        "the kept changes are not in the next turn's snapshot: {diff}"
    );
    // Committed now: archiving frees the worktree.
    let sess = h.s().archive(&h.p, &id).await.unwrap();
    assert!(!sess.workspace_kept && !h.s().ws_exists(&id), "second archive: {sess:?}");
}

/// TestArchiveFreesSavedWorktree: a worktree whose files all are in the
/// last turn's snapshot goes when the session is archived; ignored files
/// are not the snapshot's, and unarchiving checks the branch out again.
#[tokio::test]
async fn archive_frees_saved_worktree() {
    let h = harness(Limits::default_limits());
    let id = h.start("write a.txt one\nsay one").await;
    h.wait(&id, IDLE).await;
    std::fs::write(Path::new(&h.project_path("demo")).join(".git/info/exclude"), "scratch.log\n").unwrap();
    let wt = h.s().ws_path(&id);
    std::fs::write(Path::new(&wt).join("scratch.log"), "log\n").unwrap();
    let sess = h.s().archive(&h.p, &id).await.unwrap();
    assert!(!sess.workspace_kept && !h.s().ws_exists(&id), "a saved worktree: {sess:?}");
    let why = archive_reason(&h, &id);
    assert!(!why.is_empty() && !why.contains("kept"), "archived status says {why:?}");
    h.s().unarchive(&h.p, &id).await.unwrap();
    file_is(&wt, "a.txt", "one\n");
}

/// TestArchiveKeepsWorktreeOffItsBranch: HEAD moved off the session branch
/// to a commit of its own: that commit is not the last snapshot, so the
/// worktree is kept.
#[tokio::test]
async fn archive_keeps_worktree_off_its_branch() {
    let h = harness(Limits::default_limits());
    let id = h.start("write a.txt one\nsay one").await;
    h.wait(&id, IDLE).await;
    let wt = h.s().ws_path(&id);
    std::fs::write(Path::new(&wt).join("a.txt"), "detached\n").unwrap();
    git_in(&wt, &["checkout", "-q", "--detach"]);
    git_in(&wt, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-am", "by hand"]);
    let sess = h.s().archive(&h.p, &id).await.unwrap();
    assert!(sess.workspace_kept && h.s().ws_exists(&id), "archive: {sess:?}");
    let why = archive_reason(&h, &id);
    assert!(why.contains("a.txt"), "archived status says {why:?}");
}

/// TestDeleteRemovesKeptWorktree: deleting a session is for good: a
/// worktree archiving kept goes too.
#[tokio::test]
async fn delete_removes_kept_worktree() {
    let h = harness(Limits::default_limits());
    let id = h.start("say one").await;
    h.wait(&id, IDLE).await;
    std::fs::write(Path::new(&h.s().ws_path(&id)).join("new.txt"), "new\n").unwrap();
    assert!(h.s().archive(&h.p, &id).await.unwrap().workspace_kept);
    h.s().delete(&Principal::owner(), &id).await.unwrap();
    assert!(!h.s().ws_exists(&id), "the kept worktree outlived its deleted session");
}

/// TestArchiveIsDoneWhenItReturns: archived, the session is not live and
/// its row says so; after unarchiving, a turn that changes nothing keeps
/// the last snapshot and the whole diff.
#[tokio::test]
async fn archive_is_done_when_it_returns() {
    let h = harness(Limits::default_limits());
    let id = h.start("write previous.txt preserved\nsay one").await;
    h.wait(&id, IDLE).await;
    let commit = h.last_turn(&id).commit;
    h.s().archive(&h.p, &id).await.unwrap();
    assert!(h.s().live(&id).is_none(), "still live after the archive");
    assert_eq!(h.n.st.session(&id).unwrap().unwrap().status, ARCHIVED, "stored");
    h.s().unarchive(&h.p, &id).await.unwrap();
    h.send(&id, "say two").await;
    h.wait(&id, IDLE).await;
    let got = h.last_turn(&id);
    assert!(
        !commit.is_empty() && got.commit == commit && got.diff_stat.files_changed == 0,
        "a reply after unarchive lost the previous snapshot: {got:?}"
    );
    let req = GetDiffRequest { session_id: id.clone(), ..Default::default() };
    let diff = h.s().diff(&h.p, &req).await.unwrap().diff;
    assert!(diff.contains("previous.txt"), "whole diff after unarchive: {diff}");
}

/// TestArchiveRemovesTempDir: the agent's temporary files go as the session
/// is archived, its attachments stay; the folder is there again for the
/// next turn after unarchiving.
#[tokio::test]
async fn archive_removes_temp_dir() {
    let h = harness(Limits::default_limits());
    let id = h.start("say one").await;
    h.wait(&id, IDLE).await;
    let tmp = Path::new(&h.s().data_dir).join("sessions").join(&id).join("tmp");
    std::fs::write(tmp.join("scratch"), "x").unwrap();
    h.s().archive(&h.p, &id).await.unwrap();
    assert!(!tmp.exists(), "temp dir after archive");
    assert!(Path::new(&h.s().attachments_dir(&id)).is_dir(), "attachments after archive");
    h.s().unarchive(&h.p, &id).await.unwrap();
    h.send(&id, "say two").await;
    h.wait(&id, IDLE).await;
    assert!(tmp.is_dir(), "temp dir after unarchive and a turn");
}

/// `homedArchivingApp`: the fake agent with an app of its own that keeps
/// its conversations' archiving, and taking accounts (工单 #191), its folder
/// told in FAKE_HOME.
#[derive(Default)]
struct HomedApp {
    home: aide_provider::Home,
    /// Each conversation archived, and the environment it was with.
    app: StdMutex<HashMap<String, Vec<String>>>,
}

#[async_trait::async_trait]
impl aide_provider::Provider for HomedApp {
    fn name(&self) -> String {
        "fake".into()
    }
    async fn discover(&self, check: aide_provider::Check) -> aide_provider::Info {
        aide_provider::fake::Provider.discover(check).await
    }
    async fn start(
        &self,
        spec: aide_provider::StartSpec,
    ) -> std::result::Result<aide_provider::Started, aide_provider::Error> {
        aide_provider::fake::Provider.start(spec).await
    }
    fn as_archiver(&self) -> Option<&dyn aide_provider::Archiver> {
        Some(self)
    }
    fn as_homed(&self) -> Option<&dyn aide_provider::Homed> {
        Some(self)
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

#[async_trait::async_trait]
impl aide_provider::Archiver for HomedApp {
    async fn archive(
        &self,
        r: &str,
        archived: bool,
        env: Option<Vec<String>>,
    ) -> std::result::Result<(), aide_provider::Error> {
        if archived {
            self.app.lock().unwrap().insert(r.into(), env.unwrap_or_default());
        }
        Ok(())
    }
}

impl aide_provider::Homed for HomedApp {
    fn home_var(&self) -> String {
        "FAKE_HOME".into()
    }
    fn set_home(&self, dir: &str) {
        self.home.set_home(dir);
    }
    fn home_dir(&self) -> String {
        self.home.home_dir()
    }
}

/// TestArchiveInTheSessionsAccount (工单 #191): a session is archived in
/// its agent's apps in the account it started with, as it resumes, not the
/// one active now: one from before any account (the system default) while
/// another is active, and one of an account after going back to the system
/// default.
#[cfg(unix)]
#[tokio::test]
async fn archive_in_the_sessions_account() {
    let app = Arc::new(HomedApp::default());
    let h = harness_with(Limits::default_limits(), vec![("fake", app.clone() as Arc<dyn aide_provider::Provider>)]);
    let owner = Principal::owner();
    let archived_with = async |id: &str| {
        let r = h.n.st.session(id).unwrap().unwrap().provider_ref;
        h.s().archive(&owner, id).await.unwrap();
        app.app.lock().unwrap().get(&r).cloned().unwrap_or_else(|| panic!("{id} not archived in the app"))
    };
    let started = async || {
        let id = h.start("hello").await;
        h.wait(&id, IDLE).await;
        wait_for("the provider ref", || !h.n.st.session(&id).unwrap().unwrap().provider_ref.is_empty()).await;
        id
    };
    let before = started().await;
    let work = h.add_account("fake", "work").await;
    h.select_account("fake", &work.id).await;
    let during = started().await;
    let env = archived_with(&before).await;
    assert!(env.is_empty(), "a session of the system default, archived while another account is active: {env:?}");
    h.select_account("fake", "").await;
    let env = archived_with(&during).await;
    assert_eq!(env, [format!("FAKE_HOME={}", work.dir)], "a session of an account, archived on the system default");
}

/// TestDeleteArchivedSessionLeavesNothing (工单 #199): deleting an archived
/// conversation leaves nothing of it in the machine's database, and its
/// attachments go; the one left unarchived beside it keeps everything.
#[tokio::test]
async fn delete_archived_session_leaves_nothing() {
    let h = harness(Limits::default_limits());
    let owner = Principal::owner();
    let req = StartSessionRequest {
        project_id: "demo".into(),
        agent: "fake".into(),
        prompt: "say one".into(),
        idempotency_key: "k-199".into(),
        attachments: vec![Attachment {
            name: "notes.txt".into(),
            data: b"a test conversation".to_vec(),
            ..Default::default()
        }],
        ..Default::default()
    };
    let gone = h.s().start(&h.p, &req).await.unwrap().session_id;
    h.wait(&gone, IDLE).await;
    h.send(&gone, "say two").await;
    h.wait(&gone, IDLE).await;
    let kept = h.start("say kept").await;
    h.wait(&kept, IDLE).await;
    h.s().archive(&owner, &gone).await.unwrap();
    let attachments = h.s().attachments_dir(&gone);
    assert!(Path::new(&attachments).is_dir(), "the attachments aren't saved");
    let rows_of = |id: &str| -> BTreeMap<&str, i64> {
        ["sessions", "session_events", "turns", "idempotency", "tool_outputs", "sent_messages"]
            .into_iter()
            .map(|t| {
                let q = format!("SELECT count(*) FROM {t} WHERE session_id=?");
                (t, h.n.st.read(|db| db.query_row(&q, [id], |r| r.get(0))).unwrap())
            })
            .collect()
    };
    let before = rows_of(&gone);
    assert!(
        before["sessions"] == 1 && before["session_events"] != 0 && before["turns"] >= 2 && before["idempotency"] == 1,
        "stored before the delete: {before:?}"
    );
    let kept_before = rows_of(&kept);

    h.s().delete(&owner, &gone).await.unwrap();
    for (table, n) in rows_of(&gone) {
        assert_eq!(n, 0, "rows of {gone} left in {table}");
    }
    assert!(!Path::new(&attachments).parent().unwrap().exists(), "its attachments stay");
    let (list, _) = h.s().list(&owner, &ListSessionsRequest::default()).unwrap();
    assert_eq!(list.iter().map(|s| &s.session_id).collect::<Vec<_>>(), [&kept], "listed after the delete");
    assert_eq!(rows_of(&kept), kept_before, "the unarchived one changed");
    assert_eq!(h.s().get(&owner, &kept).unwrap().status, IDLE);
}

/// Today's work, by the hour.
fn work_today(h: &Harness) -> crate::work::tests::Totals {
    let now = jiff::Timestamp::now().to_string();
    crate::work::tests::count_work(&h.n.st, "UTC", &now[..10], 1, true)
}

/// How many sessions were at work today, and their turns.
fn today(h: &Harness) -> (u32, u32) {
    let t = work_today(h);
    (t.sessions, t.turns)
}

/// TestWorkCounted: sessions as they run are counted (each once, those done
/// now), and a turn in progress is at work.
#[tokio::test]
async fn work_counted() {
    let h = harness(Limits::default_limits());
    let a = h.start("say one").await;
    h.wait(&a, IDLE).await;
    let b = h.start("sleep 2s\nsay done").await;
    wait_for("both sessions counted", || today(&h).0 == 2).await;
    let got = work_today(&h);
    assert!(
        got.sessions == 2
            && got.done == 1
            && got.turns == 1
            && !got.by_bucket.is_empty()
            && got.by_client.get("c_test") == Some(&1),
        "one done, one at work: {got:?}"
    );
    h.wait(&b, IDLE).await;
    let got = work_today(&h);
    assert_eq!((got.sessions, got.done, got.turns), (2, 2, 2), "both done: {got:?}");
}

/// TestRebuildWork: counting again from the stored events gives what was
/// counted live, under a new store.
#[tokio::test]
async fn rebuild_work() {
    let h = harness(Limits::default_limits());
    for p in ["say one", "say two\nsay three"] {
        let id = h.start(p).await;
        h.wait(&id, IDLE).await;
    }
    let live = work_today(&h);
    // Rebuilt as the store opens, before anything writes: so here too.
    h.stop.cancel();
    h.s().sync(crate::writer::WriteOp::default()).await.unwrap();
    let store = || h.n.st.with_writer(|w| Ok(w.work.store.clone())).unwrap();
    let was = store();
    h.n.st.rebuild_work().unwrap();
    let rebuilt = work_today(&h);
    assert_eq!(live.turns, 2);
    assert_eq!(rebuilt, live);
    assert_ne!(was, store(), "the same store after a rebuild");
}

/// TestDeleteSession: the owner deletes a session, one at work too: its
/// record, events and worktree go, its branch stays, watchers hear of it,
/// and its work stays counted.
#[tokio::test]
async fn delete_session() {
    let h = harness(Limits::default_limits());
    let owner = Principal::owner();
    let done = h.start("say one").await;
    h.wait(&done, IDLE).await;
    let busy = h.start("sleep 30s").await;
    h.wait(&busy, RUNNING).await;

    let e = h.s().delete(&h.p, &done).await.expect_err("an agent deletes");
    assert_eq!(e.code, ErrorCode::PermissionDenied);
    // busy's turn start is counted once the writer stores it.
    wait_for("both sessions counted", || today(&h).0 == 2).await;
    let (_, turns_before) = today(&h);
    let (tx, mut rx) = crate::services_m15::Sender::channel();
    let s = h.n.sessions.clone();
    tokio::spawn(async move {
        let _ = s.watch(&Principal::owner(), false, &tx).await;
    });
    rx.recv().await.unwrap().unwrap();

    let branch = h.n.st.session(&done).unwrap().unwrap().branch;
    for id in [&done, &busy] {
        h.s().delete(&owner, id).await.unwrap();
        assert!(h.n.st.session(id).unwrap().is_none(), "{id} is still stored");
        assert_eq!(h.s().get(&owner, id).unwrap_err().code, ErrorCode::NotFound);
        assert!(h.events(id).is_empty(), "{id} keeps events");
        assert!(!h.s().ws_exists(id), "{id} keeps its worktree");
    }
    git_in(&h.project_path("demo"), &["rev-parse", "--verify", &branch]);
    assert!(h.s().list(&owner, &ListSessionsRequest::default()).unwrap().0.is_empty(), "listed after the delete");
    // Their work stays counted: busy's turn, cut short by the delete, too.
    assert_eq!(today(&h), (2, turns_before + 1), "work after the delete");
    let mut gone = std::collections::HashSet::new();
    while !(gone.contains(&done) && gone.contains(&busy)) {
        let m = tokio::time::timeout(Duration::from_secs(30), rx.recv()).await;
        let m = m.unwrap_or_else(|_| panic!("watched deleted: {gone:?}")).unwrap().unwrap();
        gone.extend(m.deleted_session_ids);
    }
    let e = h.s().delete(&owner, &done).await.expect_err("deleted again");
    assert_eq!(e.code, ErrorCode::NotFound);
}

/// TestListEventsHasWhatGetShows: the events a page reads are no older than
/// what the session says is its last.
#[tokio::test]
async fn list_events_has_what_get_shows() {
    let h = harness(Limits::default_limits());
    let id = h.start("say hi").await;
    h.wait(&id, IDLE).await;
    let l = h.s().live(&id).unwrap();
    let req = ListEventsRequest { session_id: id.clone(), limit: 1, ..Default::default() };
    for _ in 0..200 {
        let m = aide_proto::aide::session::v1::AgentMessage { text: "x".into(), ..Default::default() };
        h.s().emit(&l, event(Kind::AgentMessage(Box::new(m))));
        let want = l.mu.lock().unwrap().row.progress.last_event_seq;
        let res = h.s().list_events(&h.p, &req).await.unwrap();
        assert_eq!(res.events[0].seq, want, "the latest event and what the session says");
    }
}

/// TestNoSessionCapByDefault: no session waits for another's end unless the
/// machine is told to.
#[tokio::test]
async fn no_session_cap_by_default() {
    let h = harness(Limits::default_limits());
    let mut ids = Vec::new();
    for _ in 0..6 {
        ids.push(h.start("sleep 300ms\nsay done").await);
    }
    for id in &ids {
        assert_ne!(
            h.s().get(&h.p, id).unwrap().status,
            SessionStatus::SESSION_STATUS_QUEUED,
            "session {id} waits queued"
        );
    }
    for id in &ids {
        h.wait(id, IDLE).await;
    }
}

/// TestOwnerStartsSession: the owner starts a session, goes on with it and
/// interrupts it as an agent does its own; each drives only its own, and
/// only of an agent's does the owner hear.
#[tokio::test]
async fn owner_starts_session() {
    let mut h = harness(Limits::default_limits());
    let agent = h.p.clone();
    // A phone that wants to hear of sessions started: with no relay here,
    // what is for it waits.
    h.n.m3_5.notices.lock().unwrap().targets = vec![crate::notify::PushTarget {
        key_id: "k_phone".into(),
        key: vec![7; 32],
        kinds: ["session_started".to_string()].into_iter().collect(),
    }];
    let heard = |h: &Harness, id: &str| h.n.m3_5.notices.lock().unwrap().waiting.contains_key(id);
    let theirs = h.start("say theirs").await;
    h.wait(&theirs, IDLE).await;
    wait_for("the notice of the agent's session", || heard(&h, &theirs)).await;

    h.p = Principal::owner();
    let req = StartSessionRequest {
        project_id: "demo".into(),
        agent: "fake".into(),
        prompt: "say mine".into(),
        idempotency_key: "k1".into(),
        ..Default::default()
    };
    let sess = h.s().start(&h.p, &req).await.unwrap();
    let id = sess.session_id;
    assert_eq!(sess.created_by, "owner");
    assert_eq!(h.s().start(&h.p, &req).await.unwrap().session_id, id, "the same key again");
    h.wait(&id, IDLE).await;
    assert_eq!(h.last_turn(&id).result, "mine", "first turn");
    assert!(!heard(&h, &id), "the owner hears of the session they started");
    assert_eq!(h.rec.spec(-1).requester, "");

    // Followed up, and interrupted.
    h.send(&id, "say more").await;
    h.wait(&id, IDLE).await;
    assert_eq!(h.last_turn(&id).result, "more", "follow-up turn");
    h.send(&id, "sleep 30s").await;
    h.wait(&id, RUNNING).await;
    h.s().interrupt_session(&h.p, &id).unwrap();
    h.wait(&id, IDLE).await;

    // Each drives only its own.
    let e = h.s().send(&h.p, &theirs, "say hijack", &[]).await.expect_err("the owner sends to an agent's session");
    assert!(
        e.code == ErrorCode::PermissionDenied && crate::text(&e).contains("started by an agent"),
        "the owner sends to an agent's session: {e:?}"
    );
    let e = h.s().send(&agent, &id, "say hijack", &[]).await.expect_err("an agent sends to the owner's session");
    assert_eq!(e.code, ErrorCode::NotFound, "an agent sends to the owner's session: {e:?}");
    let all = Principal::client(
        "c_all",
        Grant {
            grant_id: "g_all".into(),
            machine_ids: vec!["*".into()],
            project_ids: vec!["*".into()],
            agents: vec!["*".into()],
            task_visibility: TaskVisibility::TASK_VISIBILITY_ALL.into(),
            ..Default::default()
        },
    );
    h.s().get(&all, &id).expect("an agent that sees every session");
    let e = h.s().send(&all, &id, "say hijack", &[]).await.expect_err("an agent that sees it sends");
    assert_eq!(e.code, ErrorCode::PermissionDenied, "{e:?}");

    // The machine's checks still hold.
    for (project, agent, prompt, mode) in [
        ("nope", "fake", "say x", ""),
        ("demo", "nope", "say x", ""),
        ("demo", "fake", " ", ""),
        ("demo", "fake", "say x", "plan"),
    ] {
        let bad = StartSessionRequest {
            project_id: project.into(),
            agent: agent.into(),
            prompt: prompt.into(),
            mode: mode.into(),
            ..Default::default()
        };
        assert!(h.s().start(&h.p, &bad).await.is_err(), "started {bad:?}");
    }
}

/// TestMarkSessionSeen (docs/session-states.md §2, §7): a finished turn is
/// new until a device of the owner opens it; a question, told of by a
/// desktop, then with the owner there. Marking is not activity, and what
/// the owner saw stays once the question is answered.
#[tokio::test]
async fn mark_session_seen() {
    let h = harness(Limits::default_limits());
    let owner = Principal::owner();
    let id = h.start("say one").await;
    let was = h.wait(&id, IDLE).await;
    assert_eq!((was.seen.turns, was.progress.turn_count), (0, 1), "a finished turn nobody opened");
    let opened = MarkSessionSeenRequest { session_id: id.clone(), opened: true, ..Default::default() };
    let e = h.s().mark_seen(&h.p, &opened).await.expect_err("an agent marks");
    assert_eq!(e.code, ErrorCode::PermissionDenied);
    let s = h.s().mark_seen(&owner, &opened).await.unwrap();
    assert_eq!(s.seen.turns, 1, "opened");
    assert_eq!(s.updated_at, was.updated_at, "its place in lists stays");
    assert_eq!(h.n.st.session(&id).unwrap().unwrap().seen.turns, 1, "stored");

    // A question: told of by a desktop, the owner away; then there.
    let q = h.start("ask Color|Which color?|Red,Blue\nsay done").await;
    let qid = h.wait(&q, WAITING).await.progress.pending_question.question_id.clone();
    let (pending, seen) = h.s().question_seen(&q);
    assert!(pending == qid && seen.question_id.is_empty(), "before: {pending:?} {seen:?}");
    let mark = async |question: &str, present: bool| {
        let req = MarkSessionSeenRequest {
            session_id: q.clone(),
            question_id: question.into(),
            present,
            ..Default::default()
        };
        h.s().mark_seen(&owner, &req).await.unwrap()
    };
    mark("other", false).await;
    assert!(h.s().question_seen(&q).1.question_id.is_empty(), "a question not pending was marked");
    mark(&qid, false).await;
    let seen = h.s().question_seen(&q).1;
    assert!(seen.question_id == qid && !seen.question_present, "told of, owner away: {seen:?}");
    mark(&qid, true).await;
    assert!(h.n.st.session(&q).unwrap().unwrap().seen.question_present, "owner there");
    // Told again with the owner away: the owner was there all the same.
    assert!(mark(&qid, false).await.seen.question_present, "presence forgotten");
    h.send_now(&q, "Blue").await;
    let s = h.wait(&q, IDLE).await;
    assert!(
        s.seen.turns == 0 && s.progress.turn_count == 1 && s.seen.question_id == qid,
        "answered and finished: {:?}",
        s.seen
    );
}

/// TestSessionTitles: a session keeps the title its client gives; without
/// one it is titled by the first line of its prompt. The title is stored.
#[tokio::test]
async fn session_titles() {
    let h = harness(Limits::default_limits());
    for (title, prompt, want) in [
        ("  “修复 Safari 登录”。\nignored", "say one", "修复 Safari 登录"),
        ("", "\n  say 修复登录页  \nsay done", "say 修复登录页"),
    ] {
        let req = StartSessionRequest {
            project_id: "demo".into(),
            agent: "fake".into(),
            prompt: prompt.into(),
            title: title.into(),
            ..Default::default()
        };
        let s = h.s().start(&h.p, &req).await.unwrap();
        assert_eq!(s.title, want);
        h.wait(&s.session_id, IDLE).await;
        assert_eq!(h.n.st.session(&s.session_id).unwrap().unwrap().title, want, "stored");
    }
}

/// TestAgentNamesItsSession (工单 #292): a title the agent made up replaces
/// only Aide's default one, from the first prompt; a rename replaces any,
/// the owner's too. The owner's rename stops it making one up, and what it
/// named the session is audited as the agent's doing.
#[tokio::test]
async fn agent_names_its_session() {
    let h = harness(Limits::default_limits());
    h.audit_on();
    let owner = Principal::owner();
    let title = |id: &str| h.s().get(&owner, id).unwrap().title;
    let turn = async |id: &str, text: &str| {
        h.send(id, text).await;
        h.wait(id, IDLE).await;
    };

    let by_default = h.start("made-up-title 登录页按钮改蓝\nsay ok").await;
    h.wait(&by_default, IDLE).await;
    assert_eq!(title(&by_default), "登录页按钮改蓝", "made up over the default title");
    assert!(h.rec.spec(-1).auto_title, "a session titled by default is not the agent's to title");
    turn(&by_default, "made-up-title 又想了一个\nsay ok").await;
    assert_eq!(title(&by_default), "登录页按钮改蓝", "made up again");
    turn(&by_default, "rename 它改的名\nsay ok").await;
    assert_eq!(title(&by_default), "它改的名", "renamed");

    let req = StartSessionRequest {
        project_id: "demo".into(),
        agent: "fake".into(),
        title: "我起的名".into(),
        prompt: "made-up-title 不该用\nsay ok".into(),
        ..Default::default()
    };
    let named = h.s().start(&h.p, &req).await.unwrap().session_id;
    h.wait(&named, IDLE).await;
    assert_eq!(title(&named), "我起的名", "made up over a given title");
    assert!(!h.rec.spec(-1).auto_title, "a given title is the agent's to title");
    turn(&named, "rename 它改的\nsay ok").await;
    assert_eq!(title(&named), "它改的", "renamed over a given title");

    let renamed = h.start("say one").await;
    h.wait(&renamed, IDLE).await;
    h.s().rename(&owner, &renamed, "所有者的名").await.unwrap();
    turn(&renamed, "made-up-title 不该用\nsay ok").await;
    assert_eq!(title(&renamed), "所有者的名", "made up over the owner's");
    assert_eq!(h.s().load_session_meta(&renamed).title_by, crate::titles::TITLE_SET, "renamed by the owner");

    let by_agent: Vec<_> = h
        .audit_of("session.rename")
        .into_iter()
        .filter(|r| r["detail"].as_str().is_some_and(|d| !d.is_empty()))
        .collect();
    assert!(by_agent.iter().all(|r| r["subject"] == "fake"), "audited as another's: {by_agent:?}");
    assert_eq!(by_agent.len(), 3, "renames by the agent audited: {by_agent:?}");
}

fn insights_req(id: &str) -> GetSessionInsightsRequest {
    GetSessionInsightsRequest { session_id: id.into(), ..Default::default() }
}

/// TestSessionInsights: the machine reviews a real session: the review is
/// kept until a new event comes, made when the session is archived, read
/// only by who may read the session, and goes with it.
#[tokio::test]
async fn session_insights() {
    let h = harness(retry_limits(Duration::from_millis(20)));
    let id = h.start("write a.txt one\nsay one").await;
    h.wait(&id, IDLE).await;
    h.send(&id, &format!("say working\nfail-times 1 {CAPACITY}\nsay two")).await;
    h.wait(&id, IDLE).await;
    h.send(&id, "fail boom").await;
    h.wait(&id, IDLE).await;
    h.send(&id, "ask Env|Deploy where?|staging,prod\nsay three").await;
    h.wait(&id, WAITING).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    let answer = AnswerQuestionRequest {
        session_id: id.clone(),
        answers: vec![Answer { selected: vec!["prod".into()], ..Default::default() }],
        ..Default::default()
    };
    h.s().answer_question(&h.p, &answer).await.unwrap();
    h.wait(&id, IDLE).await;

    let in_ = h.s().insights(&h.p, &insights_req(&id)).await.unwrap();
    assert!(
        in_.turns.len() == 4
            && in_.failed_turns == 1
            && in_.auto_retries == 1
            && in_.retried_turns == 1
            && in_.turns[1].auto_retries == 1
            && in_.turns[2].failure == FailureKind::FAILURE_KIND_UNKNOWN
            && in_.questions.len() == 1
            && in_.questions[0].wait_ms >= 50
            && in_.turns[3].question_wait_ms == in_.questions[0].wait_ms
            && in_.diff_stat.files_changed == 1
            && in_.usage.input_tokens == 30
            && in_.failures.len() == 2
            && in_.suggested_prompt.contains("Deploy where? → prod"),
        "insights:\n{in_:?}\n{}",
        h.dump(&id)
    );
    // Kept: asked again, the same review.
    let again = h.s().insights(&h.p, &insights_req(&id)).await.unwrap();
    assert_eq!(again.generated_at, in_.generated_at, "kept review");
    // Another client that may not read the session can't read its review.
    let g = Grant {
        grant_id: "g_other".into(),
        machine_ids: vec!["*".into()],
        project_ids: vec!["*".into()],
        agents: vec!["*".into()],
        ..Default::default()
    };
    let e = h.s().insights(&Principal::client("c_other", g), &insights_req(&id)).await.expect_err("another client");
    assert_eq!(e.code, ErrorCode::NotFound);
    // Archiving makes a new one (events came) and keeps it.
    h.s().archive(&h.p, &id).await.unwrap();
    let mut kept = SessionInsights::default();
    wait_for("the review kept at archive", || {
        let last = h.events(&id).last().map_or(0, |e| e.seq);
        h.n.st.get_proto(&insights_key(&id), &mut kept).unwrap() && kept.last_event_seq == last
    })
    .await;
    assert_eq!(h.s().insights(&h.p, &insights_req(&id)).await.unwrap(), kept, "archived review");
    // Deleted with the session.
    h.s().delete(&Principal::owner(), &id).await.unwrap();
    assert!(h.n.st.get(&insights_key(&id)).unwrap().is_none(), "review outlived its session");
}

/// TestProgressContextTokens: the session's usage adds up its turns'
/// tokens; how full the context is, is the latest turn's that said it, not
/// a sum (the context meter's); so is how large it is (工单 #287).
#[tokio::test]
async fn progress_context_tokens() {
    let h = harness(Limits::default_limits());
    let id = h.start("tokens 100 50 4000\nsay one").await;
    h.wait(&id, IDLE).await;
    let usage = async |text: &str| {
        h.send(&id, text).await;
        let s = h.wait(&id, IDLE).await;
        let u = &s.progress.usage;
        (u.input_tokens, u.output_tokens, u.context_tokens, u.context_window)
    };
    assert_eq!(usage("tokens 30 10\nsay two").await, (130, 60, 4000, 0), "after a turn that says no context");
    assert_eq!(usage("tokens 20 5 6000 1048576\nsay three").await, (150, 65, 6000, 1048576));
    assert_eq!(usage("tokens 10 5\nsay four").await, (160, 70, 6000, 1048576), "after a turn that says no window");
    let turns: Vec<u64> = h.events(&id).iter().filter_map(turn_of).map(|t| t.usage.context_tokens).collect();
    assert_eq!(turns, [4000, 0, 6000, 0], "turns' context");
    let in_ = h.s().insights(&h.p, &insights_req(&id)).await.unwrap();
    assert!(in_.usage.context_tokens == 6000 && in_.turns[0].usage.context_tokens == 4000, "insights {in_:?}");
}

/// `ownModes`: an agent offering modes, its own default among them, both as
/// the test sets them.
struct OwnModes {
    rec: Recorder,
    modes: StdMutex<(Vec<&'static str>, &'static str)>,
}

#[async_trait::async_trait]
impl aide_provider::Provider for OwnModes {
    fn name(&self) -> String {
        "fake".into()
    }
    async fn discover(&self, c: aide_provider::Check) -> aide_provider::Info {
        let mut i = self.rec.discover(c).await;
        let m = self.modes.lock().unwrap();
        i.modes.extend(m.0.iter().map(|m| aide_provider::Mode { id: m.to_string(), name: m.to_string() }));
        i.own.mode = m.1.into();
        i
    }
    async fn start(
        &self,
        spec: aide_provider::StartSpec,
    ) -> std::result::Result<aide_provider::Started, aide_provider::Error> {
        self.rec.start(spec).await
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// TestStartNamesTheDefaultMode (工单 #280): a session started naming no
/// mode starts with the agent's own default, named to the agent and shown
/// as the session's mode, beside what the client asked for; one named is
/// what it asked for and runs. A mode none named resolves to that the agent
/// does not offer (the machine's default gone stale, or no default at all)
/// is refused before the agent starts.
#[tokio::test]
async fn start_names_the_default_mode() {
    let modes = (vec!["read-only", "workspace-write", "danger-full-access"], "danger-full-access");
    let a = Arc::new(OwnModes { rec: Recorder::default(), modes: StdMutex::new(modes) });
    let h = harness_with(Limits::default_limits(), vec![("deepseek", a.clone() as Arc<dyn aide_provider::Provider>)]);
    let start = async |model: &str, mode: &str| {
        let req = StartSessionRequest {
            project_id: "demo".into(),
            agent: "deepseek".into(),
            prompt: "say one".into(),
            model: model.into(),
            mode: mode.into(),
            ..Default::default()
        };
        let s = h.s().start(&h.p, &req).await?;
        h.wait(&s.session_id, IDLE).await;
        h.s().get(&h.p, &s.session_id)
    };
    let set_default = async |mode: &str| {
        let d = AgentDefaults { agent: "deepseek".into(), mode: mode.into(), ..Default::default() };
        let c = AdminCommand { command: Some(Command::SetAgentDefaults(Box::new(d))), ..Default::default() };
        h.n.exec_admin(&c).await.unwrap();
    };
    let last_mode = || a.rec.spec(-1).mode;

    let s = start("", "").await.unwrap();
    assert_eq!(last_mode(), "danger-full-access", "mode passed to the agent");
    assert_eq!(
        (&*s.mode, &*s.requested_model, &*s.requested_effort, &*s.requested_mode),
        ("danger-full-access", "", "", ""),
        "none named"
    );
    let s = start("m1", "read-only").await.unwrap();
    assert_eq!(last_mode(), "read-only");
    assert_eq!(
        (&*s.mode, &*s.requested_mode, &*s.requested_model, &*s.model),
        ("read-only", "read-only", "m1", "m1"),
        "named"
    );

    // The machine's default, set while the agent offered it, then gone.
    set_default("read-only").await;
    let s = start("", "").await.unwrap();
    assert_eq!((&*last_mode(), &*s.mode, &*s.requested_mode), ("read-only", "read-only", ""), "the machine's default");
    let refused = async |want: &str| {
        crate::wait_checked(h.n.check_agents(true, Duration::ZERO)).await; // checked again
        let before = a.rec.count();
        let e = start("", "").await.expect_err(want);
        assert!(e.code == ErrorCode::FailedPrecondition && crate::text(&e).contains(want), "got {e:?}, want {want}");
        assert_eq!(a.rec.count(), before, "the agent started anyway");
    };
    *a.modes.lock().unwrap() = (vec!["workspace-write", "danger-full-access"], "workspace-write");
    refused("no mode named, and deepseek's default mode on this machine, \"read-only\", is not one it offers (one of: workspace-write, danger-full-access)").await;
    assert_eq!(start("", "workspace-write").await.unwrap().mode, "workspace-write", "one named still goes");

    // No default of its own, and none set.
    set_default("").await;
    *a.modes.lock().unwrap() = (vec!["workspace-write"], "");
    refused("no mode named, and deepseek has no default mode on this machine (one of: workspace-write): name a mode")
        .await;
}

/// TestStreamWaitsForWhatIsStored: a stream that does not follow reads the
/// last events of a turn seen to end, though the store has not taken them
/// yet, as a page of them does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stream_waits_for_what_is_stored() {
    let h = harness(Limits::default_limits());
    let id = h.start("say one").await;
    h.wait(&id, IDLE).await;
    h.send(&id, "sleep 500ms\nsay two").await;
    // Until released, the store takes nothing.
    let (release, held) = std::sync::mpsc::channel::<()>();
    let (stuck, is_stuck) = std::sync::mpsc::channel();
    let st = h.n.st.clone();
    let holding = std::thread::spawn(move || {
        let _held = st.batches.lock().unwrap();
        stuck.send(()).unwrap();
        let _ = held.recv_timeout(Duration::from_secs(60));
    });
    is_stuck.recv_timeout(Duration::from_secs(30)).unwrap();
    wait_for("turn 2 to end", || {
        let s = h.s().get(&h.p, &id).unwrap();
        s.status == IDLE && s.progress.turn_count == 2
    })
    .await;
    let (tx, mut rx) = crate::services_m15::Sender::channel();
    let (s, p) = (h.n.sessions.clone(), h.p.clone());
    let req = StreamEventsRequest { session_id: id.clone(), ..Default::default() };
    let run = tokio::spawn(async move { s.stream(&p, &req, &tx).await });
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(200)).await;
        let _ = release.send(());
    });
    let mut last = 0;
    while let Some(e) = rx.recv().await {
        if let Some(t) = turn_of(&e.unwrap()) {
            last = t.turn;
        }
    }
    run.await.unwrap().unwrap();
    assert_eq!(last, 2, "turn 2 seen to end, but not the last one read");
    holding.join().unwrap();
}

/// While the writer's queue is full, an agent's events wait before any
/// lock is taken, and everything else goes on; once the store takes what is
/// queued, so do they.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_full_queue_holds_back_only_the_agents() {
    let h = harness(Limits::default_limits());
    let id = h.start("say one").await;
    h.wait(&id, IDLE).await;
    let l = h.s().live(&id).unwrap();
    // Until released, the store takes nothing.
    let (release, held) = std::sync::mpsc::channel::<()>();
    let (stuck, is_stuck) = std::sync::mpsc::channel();
    let st = h.n.st.clone();
    let holding = std::thread::spawn(move || {
        let _held = st.batches.lock().unwrap();
        stuck.send(()).unwrap();
        let _ = held.recv_timeout(Duration::from_secs(60));
    });
    is_stuck.recv_timeout(Duration::from_secs(30)).unwrap();
    h.send(&id, "sleep 300ms\nsay two").await;
    for _ in 0..crate::writer::QUEUE {
        h.s().w.put(Default::default());
    }
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(l.emit_mu.try_lock().is_ok(), "the session is locked while its events wait");
    assert_eq!(h.s().get(&h.p, &id).unwrap().progress.turn_count, 1, "turn 2 ended with no room for its events");
    release.send(()).unwrap();
    wait_for("turn 2 to end", || {
        let s = h.s().get(&h.p, &id).unwrap();
        s.status == IDLE && s.progress.turn_count == 2
    })
    .await;
    holding.join().unwrap();
}
