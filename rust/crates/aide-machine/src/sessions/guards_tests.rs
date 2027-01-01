//! What a machine holds to: whom it lets write and what it leaves alone,
//! what stops with an agent's process,
//! broken-off work put away, a session put off,
//! handing work over
//! and what two calls at once make. A child of tests_m33, for its helpers.

use aide_identity::pb::{AgentDefaults, AgentSpeed, RevocationList, TaskVisibility};
use aide_proto::aide::inbox::v1::{Address, RoomWake};
use aide_proto::aide::machine::v1::{
    ImportCLISessionRequest, ListCLISessionsRequest, RunMiniAssistantRequest, SendDSHMessageRequest, WatchRequest,
};
use aide_proto::aide::session::v1::{
    AnswerQuestionRequest, BackgroundStopped, HandoffSessionRequest, HandoffSummary, MarkSessionSeenRequest,
    SetInterruptionDismissedRequest, SetSessionLaterRequest, UpsertAgentTodoRequest,
};

use super::*;
use crate::projectname::AIDE_BRIDGE_PROJECT;
use crate::store::SessionRow;
use crate::workspace::tests::test_repo;

const CRASHED_S: SessionStatus = SessionStatus::SESSION_STATUS_CRASHED;
const MEMORY: FailureKind = FailureKind::FAILURE_KIND_MEMORY_LIMIT;

/// A worktree whose .git names a folder outside the repository's own is
/// removed without touching that folder.
/// TestWorkspaceRemoveBlocksGitdirTraversal.
#[tokio::test]
async fn workspace_remove_blocks_gitdir_traversal() {
    let (t, repo) = test_repo(&[]);
    let ws = crate::workspace::Workspace::new(&t.path().join("wt").to_string_lossy());
    ws.create(&Ctx::none(), &repo, "HEAD", "s_escape").await.unwrap();
    let victim = t.path().join("victim");
    std::fs::create_dir(&victim).unwrap();
    std::fs::write(victim.join("keep.txt"), "precious").unwrap();
    // <repo>/.git/worktrees/../../../victim
    let poisoned = format!("{repo}/.git/worktrees/../../../victim");
    assert!(Path::new(&poisoned).join("keep.txt").exists(), "the test's path does not reach the folder");
    std::fs::write(Path::new(&ws.path("s_escape")).join(".git"), format!("gitdir: {poisoned}\n")).unwrap();
    let _ = ws.remove(&Ctx::none(), &repo, "s_escape").await;
    assert!(victim.join("keep.txt").exists(), "a folder outside was deleted through gitdir");
}

/// A session stored again keeps its new mode, effort, speed and account.
/// TestPutSessionPersistsModeEffortSpeedAccount.
#[test]
fn put_session_persists_mode_effort_speed_account() {
    let dir = tempfile::tempdir().unwrap();
    let st = crate::store::Store::open(&dir.path().join("m.db")).unwrap();
    let put = |mode: &str, effort: &str, speed: AgentSpeed, account: &str| {
        let row = SessionRow {
            id: "s_mode_1".into(),
            project_id: "demo".into(),
            agent: "claude".into(),
            status: IDLE.into(),
            created_by: "owner".into(),
            mode: mode.into(),
            effort: effort.into(),
            speed: speed.into(),
            account: account.into(),
            ..Default::default()
        };
        st.with_db(|db| crate::store::put_session(db, &row)).unwrap();
    };
    put("danger-full-access", "high", AgentSpeed::AGENT_SPEED_FAST, "acct-a");
    put("read-only", "low", AgentSpeed::AGENT_SPEED_STANDARD, "acct-b");
    let got = st.session("s_mode_1").unwrap().unwrap();
    assert!(
        got.mode == "read-only"
            && got.effort == "low"
            && got.speed == AgentSpeed::AGENT_SPEED_STANDARD
            && got.account == "acct-b",
        "{got:?}"
    );
}

/// TestFileNameLongExtensionNoPanic.
#[test]
fn file_name_long_extension_no_panic() {
    let got = crate::message::file_name(&format!("a.{}", "x".repeat(130)));
    assert_eq!(got.chars().count(), 120, "{got:?}");
}

/// A project narrowed to other agents is no longer an agent's default.
/// TestPruneDefaultProjectOnNarrowing.
#[tokio::test]
async fn prune_default_project_on_narrowing() {
    let h = harness(Limits::default_limits());
    h.n.adopt_default_project("demo", &["fake".into()]);
    assert_eq!(h.n.default_project("fake"), "demo");
    h.n.prune_default_project("demo", &["claude".into()]);
    assert_eq!(h.n.default_project("fake"), "", "after narrowing");
}

/// 工单 #239 R-L05: a project added (its agents adopting it as their
/// default workspace) at the moment the owner sets an agent's defaults:
/// what is kept on disk is what the machine runs with, never an older one
/// under it. TestRL05DefaultsKeptAsHeld.
#[tokio::test]
async fn defaults_kept_as_held() {
    let h = harness(Limits::default());
    let (_t, path) = test_repo(&[]);
    let other = Project { id: "other".into(), path, default_base_ref: "HEAD".into(), ..Default::default() };
    h.n.st.put_project(&other).unwrap();
    let fake = AgentDefaults { agent: "fake".into(), ..Default::default() };
    for i in 0..100 {
        h.n.set_agent_defaults(&fake).unwrap();
        std::thread::scope(|t| {
            t.spawn(|| h.n.adopt_default_project("demo", &["fake".into()]));
            t.spawn(|| {
                let d = AgentDefaults { model: format!("m{i}"), project: "other".into(), ..fake.clone() };
                h.n.set_agent_defaults(&d).unwrap();
            });
        });
        let held = h.n.mu.lock().unwrap().defaults.get("fake").cloned().unwrap_or_default();
        let mut kept = AgentDefaults::default();
        h.n.st.get_proto(&format!("{}fake", crate::defaults::K_AGENT_DEFAULTS), &mut kept).unwrap();
        assert_eq!(held, kept, "round {i}: what it runs with, and what is kept");
    }
}

/// Revoked devices are told nothing more, a revoked machine wakes no
/// member here, and a client reads the external sessions of the agents its
/// grant names alone, never setting their permission.
/// TestMachineRevocationAndDSHGrantChecks.
#[tokio::test]
async fn machine_revocation_and_dsh_grant_checks() {
    let h = harness(Limits::default_limits());
    let n = &h.n;
    n.m3_5.notices.lock().unwrap().targets = ["dev_bad", "dev_ok"]
        .map(|k| crate::notify::PushTarget { key_id: k.into(), key: Vec::new(), kinds: Default::default() })
        .into();
    n.apply_revocations(&RevocationList {
        revoked_device_keys: vec!["dev_bad".into()],
        revoked_machine_ids: vec!["m_bad".into()],
        ..Default::default()
    });
    let left: Vec<String> = n.m3_5.notices.lock().unwrap().targets.iter().map(|t| t.key_id.clone()).collect();
    assert_eq!(left, ["dev_ok"], "push targets after the revocation");

    let wake = aide_proto::aide::inbox::v1::Message {
        message_id: "msg_revoked".into(),
        to: buffa::MessageField::some(Address {
            inbox: n.machine_id.clone(),
            session: "room_1".into(),
            ..Default::default()
        }),
        room_wake: buffa::MessageField::some(RoomWake {
            agent: "fake".into(),
            project_id: "demo".into(),
            ..Default::default()
        }),
        ..Default::default()
    };
    let from = crate::rooms::LetterFrom { inbox: "m_bad".into(), kind: "machine".into() };
    assert_eq!(n.take_room_wake(&wake, &from).await, "refused", "a wake from a revoked machine");

    let only_claude = Principal::client(
        "c_1",
        aide_identity::pb::Grant {
            task_visibility: TaskVisibility::TASK_VISIBILITY_ALL.into(),
            project_ids: vec!["*".into()],
            agents: vec!["claude".into()],
            ..Default::default()
        },
    );
    assert!(n.dsh_visible(&only_claude).unwrap().is_none(), "reads DSH's without a grant for it");
    assert!(n.external_visible(&only_claude, "claude").unwrap().is_some(), "its grant's own agent");
    let req = SendDSHMessageRequest {
        session_id: "dsh_1".into(),
        text: "hi".into(),
        permission: "danger-full-access".into(),
        ..Default::default()
    };
    n.send_dsh_message(&req, &only_claude).await.expect_err("a client set DSH's permission");
}

/// A client writes only while its grant still has the session's project
/// and agent; none but the owner starts sessions of the DSH plugin's
/// project. TestNarrowedGrantBlocksCanWriteAndBridgeProject.
#[tokio::test]
async fn narrowed_grant_blocks_can_write_and_bridge_project() {
    let h = harness(Limits::default_limits());
    let client = |id: &str, project: &str, agent: &str| {
        let g = aide_identity::pb::Grant {
            project_ids: vec![project.into()],
            agents: vec![agent.into()],
            ..Default::default()
        };
        Principal::client(id, g)
    };
    let row = SessionRow {
        id: "s_1".into(),
        project_id: "demo".into(),
        agent: "fake".into(),
        created_by: "c_1".into(),
        ..Default::default()
    };
    assert!(h.s().can_write(&client("c_1", "demo", "fake"), &row), "its own session");
    assert!(!h.s().can_write(&client("c_1", "other", "fake"), &row), "its project was taken from the grant");
    assert!(!h.s().can_write(&client("c_1", "demo", "claude"), &row), "its agent was taken from the grant");
    let req = StartSessionRequest {
        project_id: AIDE_BRIDGE_PROJECT.into(),
        agent: "fake".into(),
        prompt: "hi".into(),
        ..Default::default()
    };
    h.s().start(&client("c_wild", "*", "*"), &req).await.expect_err("a client started in the plugin's project");
}

/// A picture is read from the session's own folders alone.
/// TestReadPictureInAllowsSessionTmpBlocksHostTmp.
#[test]
fn read_picture_in_the_sessions_folders_alone() {
    let t = tempfile::tempdir().unwrap();
    let png = [b"\x89PNG\r\n\x1a\n".as_slice(), &[0; 32]].concat();
    let at = |dir: &str| {
        let d = t.path().join(dir);
        std::fs::create_dir(&d).unwrap();
        let p = d.join("a.png");
        std::fs::write(&p, &png).unwrap();
        (d.to_string_lossy().into_owned(), p.to_string_lossy().into_owned())
    };
    let ((work, in_work), (tmp, in_tmp), (_, in_host)) = (at("work"), at("tmp"), at("host"));
    let roots = [work, tmp];
    let read = |p: &str| crate::shown::read_picture_in(p, &roots).is_some();
    assert!(read(&in_work), "in its work folder");
    assert!(read(&in_tmp), "in its temporary folder");
    assert!(!read(&in_host), "outside both");
}

/// A turn run again after a rollback has an id of its own, and a session
/// deleted leaves the worktree another one shares.
/// TestDeletePreservesSharedWorktreeAndRollbackUniqueTurnID.
#[tokio::test]
async fn delete_preserves_shared_worktree_and_rollback_unique_turn_id() {
    let mut h = harness(Limits::default_limits());
    h.p = Principal::owner();
    let id = h.start("turn1").await;
    h.wait(&id, IDLE).await;
    let second = |h: &Harness| {
        let of = |e: SessionEvent| turn_of(&e).is_some_and(|t| t.turn == 2).then(|| e.turn_id.clone());
        h.events(&id).into_iter().filter_map(of).next_back().unwrap_or_default()
    };
    h.send(&id, "turn2").await;
    h.wait(&id, IDLE).await;
    let before = second(&h);
    h.rollback_to(&id, 1).await.unwrap();
    h.send(&id, "turn2-after-rollback").await;
    h.wait(&id, IDLE).await;
    let after = second(&h);
    assert!(!before.is_empty() && !after.is_empty() && before != after, "turn ids {before:?}, {after:?}");

    let req = ForkSessionRequest {
        session_id: id.clone(),
        share_workspace: true,
        prompt: "forked".into(),
        ..Default::default()
    };
    let forked = h.s().fork(&h.p, &req).await.unwrap();
    h.wait(&forked.session_id, IDLE).await;
    let shared = h.s().ws_path(&id);
    h.s().delete(&h.p, &id).await.unwrap();
    assert!(Path::new(&shared).is_dir(), "the worktree a fork shares went with the session");
}

/// What the agent left running stops with its process, let go while idle:
/// the session says what and why, and names it no more.
/// TestBackgroundWorkStoppedWithTheProcess.
#[tokio::test]
async fn background_work_stopped_with_the_process() {
    let h = harness(limits(|l| {
        l.idle_process_ttl = Duration::from_millis(50);
        l.background_process_ttl = Duration::from_millis(300);
    }));
    let id = h.start("say set the check up\nbackground 1h verify at 21:00").await;
    h.wait(&id, IDLE).await;
    let mut stopped: Option<BackgroundStopped> = None;
    wait_for("work stopped with the process", || {
        stopped = h.events(&id).into_iter().find_map(|e| match e.kind {
            Some(Kind::BackgroundStopped(b)) => Some(*b),
            _ => None,
        });
        stopped.is_some()
    })
    .await;
    let bs = stopped.unwrap();
    assert!(bs.tasks == ["verify at 21:00"] && bs.reason == "idle", "{bs:?}");
    assert!(!h.agent_running(&id), "kept past background_process_ttl");
    let s = h.s().get(&h.p, &id).unwrap();
    assert!(s.background_tasks.is_empty() && s.status == IDLE, "after: {:?} {:?}", s.background_tasks, s.status);
}

/// 工单 #249: a turn whose agent the memory guard stopped fails as that,
/// once, not to be retried by itself; stopped between turns, the session
/// says so once and its next turn goes on; in a room it is said in words.
/// TestMemoryGuardStop.
#[tokio::test]
async fn memory_guard_stop() {
    let h = harness(Limits::default_limits());
    let guard_errors = |id: &str| h.count(id, |e| error_of(e).is_some_and(|x| x.failure.kind == MEMORY));
    let stopped_turn = async |id: &str, status: SessionStatus| {
        h.wait(id, status).await;
        let f = h.last_turn(id).failure;
        assert!(
            f.kind == MEMORY
                && f.message.contains(aide_sys::memguard::STOPPED)
                && !f.retryable
                && f.hint.contains("memory guard"),
            "the stopped turn's failure: {f:?}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await; // the process's end, after the turn's
        assert_eq!(guard_errors(id), 0, "said again besides the turn:\n{}", h.dump(id));
    };
    let id = h.start("say one\noom").await;
    stopped_turn(&id, CRASHED_S).await;
    let told = h.start("say one\noom-told").await;
    stopped_turn(&told, IDLE).await; // as any turn that ended on an error

    h.send(&id, "say two\noom-idle 100ms").await;
    h.wait(&id, IDLE).await;
    wait_for("the guard's stop between turns", || guard_errors(&id) > 0).await;
    h.send(&id, "say three").await;
    h.wait(&id, IDLE).await;
    let r = h.last_turn(&id);
    assert!(r.failure.is_unset() && r.result.contains("three"), "the turn after: {r:?}");
    assert_eq!(guard_errors(&id), 1, "how often the stop between turns was said");

    let f = aide_proto::aide::session::v1::Failure { kind: MEMORY.into(), ..Default::default() };
    let w = crate::roomresend::turn_failure_words(Some(&f));
    assert!(w.contains("内存护栏"), "in a room: {w:?}");
}

/// 工单 #306: the owner puts away what a session's last turn left broken
/// off: kept with the session on its machine, not activity, only the
/// owner's to say; over with the session's next turn, so a later
/// interruption shows. TestInterruptionDismissed306.
#[tokio::test]
async fn interruption_dismissed() {
    let h = harness(Limits::default_limits());
    let owner = Principal::owner();
    let dismiss = |p: &Principal, id: &str, on: bool| {
        let req = SetInterruptionDismissedRequest { session_id: id.into(), dismissed: on, ..Default::default() };
        h.s().set_interruption_dismissed(p, &req)
    };
    let kept = |id: &str| h.s().load_session_meta(id).interruption_dismissed;
    let id = h.start("fail broken").await;
    let was = h.wait(&id, IDLE).await;
    assert!(was.progress.last_failure.is_set() && !was.interruption_dismissed, "failed, not put away: {was:?}");
    let e = dismiss(&h.p, &id, true).expect_err("an agent puts it away");
    assert_eq!(e.code, ErrorCode::PermissionDenied);
    let s = dismiss(&owner, &id, true).unwrap();
    assert!(
        s.interruption_dismissed && s.updated_at == was.updated_at && s.progress.last_failure.is_set(),
        "put away, its failure still told: {s:?}"
    );
    assert!(h.s().get(&owner, &id).unwrap().interruption_dismissed && kept(&id), "not kept");
    let s = dismiss(&owner, &id, false).unwrap();
    assert!(!s.interruption_dismissed && !kept(&id), "not brought back");

    // Its next turn takes it back: what breaks off then shows again.
    dismiss(&owner, &id, true).unwrap();
    h.s().send(&h.p, &id, "fail again", &[]).await.unwrap();
    wait_for("the second failure", || {
        let s = h.s().get(&owner, &id).unwrap();
        s.status == IDLE && s.progress.last_failure.message == "again"
    })
    .await;
    assert!(!h.s().get(&owner, &id).unwrap().interruption_dismissed && !kept(&id), "the new one stayed put away");

    // At work there is nothing to put away.
    let work = h.start("sleep 1m").await;
    h.wait(&work, RUNNING_S).await;
    assert!(!dismiss(&owner, &work, true).unwrap().interruption_dismissed, "at work");

    h.s().archive(&owner, &id).await.unwrap();
    let e = dismiss(&owner, &id, true).expect_err("archived");
    assert_eq!(e.code, ErrorCode::FailedPrecondition);
}

/// The owner puts a session off until a time: kept by its machine, not
/// activity, only the owner's to say, for a time to come, not of an
/// archived one. Its time come, it is due, and still is until opened.
#[tokio::test]
async fn put_off_until_due() {
    let h = harness(Limits::default_limits());
    let owner = Principal::owner();
    let hour = Duration::from_secs(3600);
    let kept = |id: &str| h.s().load_session_meta(id).put_off;
    let now = |id: &str| h.s().get(&owner, id).unwrap().later;
    let set = |p: &Principal, id: &str, until: Option<SystemTime>| {
        let until = until.map(Into::into).into();
        h.s().set_later(p, &SetSessionLaterRequest { session_id: id.into(), until, ..Default::default() })
    };
    let open = async |id: &str| {
        let req = MarkSessionSeenRequest { session_id: id.into(), opened: true, ..Default::default() };
        h.s().mark_seen(&owner, &req).await.unwrap()
    };
    let id = h.start("say one").await;
    let was = h.wait(&id, IDLE).await;
    assert!(was.later.is_unset(), "put off by nobody: {was:?}");

    let e = set(&h.p, &id, Some(SystemTime::now() + hour)).expect_err("an agent puts it off");
    assert_eq!(e.code, ErrorCode::PermissionDenied);
    for gone in [SystemTime::now() - hour, SystemTime::now() + 24 * 366 * 10_000 * hour] {
        let e = set(&owner, &id, Some(gone)).expect_err("a time that does not come");
        assert_eq!(e.code, ErrorCode::InvalidArgument);
    }
    assert!(kept(&id).is_none());

    // Put off, and the owner looking at it meanwhile; then taken back.
    let at = SystemTime::now() + hour;
    let s = set(&owner, &id, Some(at)).unwrap();
    assert!(s.later.until == MessageField::some(at.into()) && !s.later.due, "{s:?}");
    assert_eq!(s.updated_at, was.updated_at, "its place in lists stays");
    let s = open(&id).await;
    assert!(s.later.is_set() && s.seen.turns == 1, "opened before it is due: {s:?}");
    assert!(now(&id).is_set() && kept(&id).is_some(), "not kept");
    assert!(set(&owner, &id, None).unwrap().later.is_unset() && kept(&id).is_none(), "not taken back");
    assert!(!h.s().put_off(&id));

    // Its time comes: due, its own doing; over once the owner opens it.
    put_off(&h.n, &id, Duration::from_millis(200));
    wait_for("due", || now(&id).due).await;
    assert!(kept(&id).is_some_and(|m| m.due), "due, not kept so");
    assert!(!h.s().put_off(&id), "due is put off no more");
    assert!(open(&id).await.later.is_unset() && kept(&id).is_none(), "opened once due");

    // Put off once more before it was due: only the later time counts.
    put_off(&h.n, &id, Duration::from_millis(100));
    put_off(&h.n, &id, hour);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(now(&id).is_set() && !now(&id).due, "due at the time it was first put off to");

    // Archived, it is over; an archived one is not put off.
    h.s().archive(&owner, &id).await.unwrap();
    assert!(now(&id).is_unset() && kept(&id).is_none(), "archived, still put off");
    let e = set(&owner, &id, Some(SystemTime::now() + hour)).expect_err("archived");
    assert_eq!(e.code, ErrorCode::FailedPrecondition);
}

/// A session put off stays so as its turn ends, telling no phone of it; it
/// comes back as its agent asks something, or as it works again.
#[tokio::test]
async fn put_off_while_it_works() {
    let h = harness(Limits::default_limits());
    h.n.m3_5.notices.lock().unwrap().targets = vec![crate::notify::PushTarget {
        key_id: "k_phone".into(),
        key: vec![7; 32],
        kinds: ["turn_done".to_string()].into_iter().collect(),
    }];
    // With no relay here, what is for the phone waits.
    let told = |id: &str| h.n.m3_5.notices.lock().unwrap().waiting.contains_key(id);
    let now = |id: &str| h.s().get(&h.p, id).unwrap().later;
    let hour = Duration::from_secs(3600);
    let id = h.start("sleep 300ms\nsay one").await;
    h.wait(&id, RUNNING_S).await;
    put_off(&h.n, &id, hour);
    h.wait(&id, IDLE).await;
    assert!(now(&id).is_set(), "taken back as its turn ended");
    // Its next turn: it is at work again, and its end is told.
    h.s().send(&h.p, &id, "say two", &[]).await.unwrap();
    assert!(now(&id).is_unset(), "still put off at work again");
    h.wait(&id, IDLE).await;
    wait_for("the second turn told", || told(&id)).await;
    let first = h.start("sleep 300ms\nsay one").await;
    h.wait(&first, RUNNING_S).await;
    put_off(&h.n, &first, hour);
    h.wait(&first, IDLE).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!told(&first), "a phone was told of a session put off");

    let asks = h.start("sleep 300ms\nask Pick|Which one?|a,b").await;
    h.wait(&asks, RUNNING_S).await;
    put_off(&h.n, &asks, hour);
    h.wait(&asks, SessionStatus::SESSION_STATUS_WAITING_INPUT).await;
    assert!(now(&asks).is_unset(), "still put off as it asks");
    // The question itself can be put off; answering it once due ends that.
    put_off(&h.n, &asks, Duration::from_millis(100));
    wait_for("due while it asks", || now(&asks).due).await;
    let answer = AnswerQuestionRequest { session_id: asks.clone(), decline: true, ..Default::default() };
    h.s().answer_question(&Principal::owner(), &answer).await.unwrap();
    assert!(now(&asks).is_unset(), "still due once answered");
}

/// A project's agents are known names, each once.
/// TestProjectAgentsAreKnownNames.
#[test]
fn project_agents_are_known_names() {
    let of = |names: &[&str]| {
        let names: Vec<String> = names.iter().map(|s| s.to_string()).collect();
        crate::services_m11::project_agents(&names, |_| false)
    };
    assert_eq!(of(&["codex", "claude", "codex"]).unwrap(), ["codex", "claude"]);
    assert!(of(&[]).unwrap().is_empty());
    of(&["claude", "vim"]).expect_err("an unknown agent was taken");
}

/// A project set up for some coding agents takes sessions of those only;
/// one with none takes all. TestProjectAgents.
#[tokio::test]
async fn project_agents_alone_start_in_it() {
    let h = harness(Limits::default());
    let mut p = h.n.st.project("demo").unwrap().unwrap();
    assert!(p.agents.is_empty(), "{p:?}");
    p.agents = vec!["claude".into(), "codex".into()];
    h.n.st.put_project(&p).unwrap();
    assert_eq!(h.n.st.project("demo").unwrap().unwrap().agents, ["claude", "codex"]);
    let req = StartSessionRequest {
        project_id: "demo".into(),
        agent: "fake".into(),
        prompt: "hi".into(),
        ..Default::default()
    };
    let e = h.s().start(&h.p, &req).await.expect_err("an agent the project is not for");
    assert_eq!(e.code, ErrorCode::PermissionDenied, "{e:?}");
    p.agents = vec!["fake".into()];
    h.n.st.put_project(&p).unwrap();
    let id = h.s().start(&h.p, &req).await.unwrap().session_id;
    h.wait(&id, IDLE).await;
}

/// ReportStatus carries only the machine's name and version (工单 #143): a
/// session's run, hiding an agent and a health check do not send it again,
/// a rename does;
/// the owner sees the hidden agent in Watch's status all the same.
/// TestOnlyARenameKicksRelayStatus.
#[tokio::test]
async fn only_a_rename_kicks_relay_status() {
    use aide_identity::pb::{AdminCommand, SetAgentHidden, SetName, admin_command::Command};
    let h = harness(Limits { max_concurrent: 2, ..Default::default() });
    let kicked = || futures_util::FutureExt::now_or_never(h.n.link.status_kick.notified()).is_some();
    kicked(); // one left from opening the machine, if any
    let id = h.start("hello").await;
    h.wait(&id, IDLE).await;
    assert!(!kicked(), "a session's run sent the status again");

    let (tx, mut rx) = crate::services_m15::Sender::channel();
    let watch = tokio::spawn(h.n.clone().rpc_watch(Principal::owner(), WatchRequest::default(), tx));
    let mut hidden = async || {
        let next = async {
            loop {
                let m = rx.recv().await.expect("the watch ended").unwrap();
                if let Some(st) = m.status.as_option() {
                    return st.agents.iter().any(|a| a.name == "fake" && a.hidden);
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(30), next).await.expect("no status")
    };
    assert!(!hidden().await, "hidden before it was");
    let admin = async |c: Command| {
        h.n.exec_admin(&AdminCommand { command: Some(c), ..Default::default() }).await.unwrap();
    };
    admin(Command::SetAgentHidden(Box::new(SetAgentHidden {
        agent: "fake".into(),
        hidden: true,
        ..Default::default()
    })))
    .await;
    while !hidden().await {}
    watch.abort();
    h.n.refresh_health();
    assert!(!kicked(), "hiding an agent or a health check sent the status again");
    admin(Command::SetName(Box::new(SetName { name: "renamed".into(), ..Default::default() }))).await;
    assert!(kicked(), "a rename did not send the status again");
}

/// The machine tells no one an address of its own to reach it by, owner's
/// devices included: it is reached through the relay, or from its own
/// computer (工单 #252). TestStatusOffersNoDirectAddrs.
#[tokio::test]
async fn status_offers_no_direct_addrs() {
    let h = harness(Limits::default());
    for p in [Some(&Principal::owner()), Some(&h.p), None] {
        let got = h.n.status_for(p).direct_addrs;
        assert!(got.is_empty(), "{p:?} is offered {got:?}");
    }
}

/// A git command waiting for a free slot gives up when its context ends,
/// instead of spending its time limit, and its caller's, waiting (工单 #239
/// R-L02). TestRL02GitWaitEndsWithItsContext.
#[tokio::test]
async fn git_wait_ends_with_its_context() {
    let held = crate::workspace::all_git_slots().await;
    let ctx = Ctx::none().timeout(Duration::from_millis(200));
    let run = crate::workspace::git(&ctx, "/", &["--version"]);
    let r = tokio::time::timeout(Duration::from_secs(30), run).await.expect("still waiting for a slot");
    drop(held);
    assert!(r.is_err(), "ran without a slot");
}

/// A move waits for the turn no longer than its caller does, and leaves the
/// session as it was.
#[tokio::test]
async fn continue_given_up_while_the_turn_runs() {
    let (a, _b, _t) = continue_pair();
    let src = a.start("sleep 30s").await;
    a.wait(&src, SessionStatus::SESSION_STATUS_RUNNING).await;
    let req = mv1::PrepareContinueRequest {
        session_id: src.clone(),
        continue_id: crate::sessions::new_ulid(),
        ..Default::default()
    };
    let owner = Principal::owner();
    let call = crate::call::cut_after(Duration::from_millis(300), a.s().prepare_continue(&owner, &req));
    let r = tokio::time::timeout(Duration::from_secs(10), call).await.expect("still waiting for the turn");
    assert_eq!(r.unwrap_err().message.unwrap_or_default(), "context canceled");
    assert_eq!(a.s().live(&src).unwrap().mu.lock().unwrap().continuing, "", "frozen still");
}

/// 工单 #297 #22: the same move received twice at once (a client's retry
/// while the first is under way) makes one session, not two.
/// TestContinueReceivedTwiceAtOnce.
#[tokio::test]
async fn continue_received_twice_at_once() {
    let (a, b, _t) = continue_pair();
    let owner = Principal::owner();
    let src = a.start("write one.txt first\nsay 1").await;
    a.wait(&src, IDLE).await;
    let cid = crate::sessions::new_ulid();
    let req = mv1::PrepareContinueRequest { session_id: src.clone(), ..Default::default() };
    let check = mv1::PrepareContinueRequest { check_only: true, ..req.clone() };
    let chk = a.s().prepare_continue(&owner, &check).await.unwrap();
    let there = mv1::CheckContinueRequest {
        project: chk.project.clone(),
        agent: chk.agent.clone(),
        commits: chk.commits.clone(),
        ..Default::default()
    };
    let there = b.s().check_continue(&there).await.unwrap();
    a.s().prepare_continue(&owner, &mv1::PrepareContinueRequest { continue_id: cid.clone(), ..req }).await.unwrap();
    let (tx, mut rx) = crate::services_m15::Sender::channel();
    let read =
        mv1::ReadContinueBundleRequest { continue_id: cid.clone(), have: there.have.clone(), ..Default::default() };
    let n = a.n.clone();
    let reader = tokio::spawn(async move { n.sessions.read_continue(&read, &tx).await });
    let mut chunks = Vec::new();
    while let Some(c) = rx.recv().await {
        let mut c = c.unwrap();
        if let Some(mv1::continue_chunk::Kind::Header(h)) = c.kind.as_mut() {
            h.project_id = there.project_id.clone();
        }
        chunks.push(c);
    }
    reader.await.unwrap().unwrap();

    let count = || b.s().list(&owner, &Default::default()).unwrap().0.len();
    let before = count();
    // Both have their header before either goes on.
    let both = Arc::new(tokio::sync::Barrier::new(2));
    let receive = async || {
        let state = (chunks.clone().into_iter(), Some(both.clone()));
        let stream = futures_util::stream::unfold(state, |(mut left, first)| async move {
            if let Some(both) = first {
                both.wait().await;
            }
            left.next().map(|c| (Ok(c), (left, None)))
        });
        b.s().receive_continue(&owner, Box::pin(stream)).await
    };
    let (one, two) = tokio::join!(receive(), receive());
    let (mut made, mut refused) = (0, 0);
    for r in [one, two] {
        match r {
            Ok(_) => made += 1,
            Err(e) if key(&e) == "continue_under_way" => refused += 1,
            Err(e) => panic!("receiving: {e:?}"),
        }
    }
    assert_eq!((made, refused, count()), (1, 1, before + 1), "made, refused, and the sessions after");
}

/// 工单 #266: a session handed to another agent goes on there in a new one
/// and is archived; the sessions the agents' own command lines keep are
/// found, and one is imported once.
/// TestCrossEngineHandoffAndCLIImport.
#[tokio::test]
async fn cross_engine_handoff_and_cli_import() {
    let codex: Arc<dyn aide_provider::Provider> = Arc::new(aide_provider::fake::Provider);
    let mut h = harness_with(Limits::default(), vec![("codex", codex)]);
    let src = h.start("implement auth middleware").await;
    h.wait(&src, IDLE).await;
    let req = HandoffSessionRequest {
        session_id: src.clone(),
        target_agent: "codex".into(),
        user_note: "finish remaining unit tests".into(),
        summary: buffa::MessageField::some(HandoffSummary {
            goal: "Implement auth middleware".into(),
            completed: vec!["Added token parser".into()],
            remaining: vec!["Add expiry test".into()],
            key_files: vec!["auth.go".into()],
            ..Default::default()
        }),
        ..Default::default()
    };
    let ho = h.s().handoff(&h.p, &req).await.unwrap();
    assert_eq!(ho.source_session.status, ARCHIVED, "the source after the handoff");
    let target = &ho.target_session;
    assert!(target.agent == "codex" && target.handed_off_from_session_id == src, "{target:?}");
    h.wait(&target.session_id, IDLE).await;

    h.p = Principal::owner();
    let demo = h.project_path("demo");
    let roots = tempfile::tempdir().unwrap();
    let put = |path: &str, lines: &[serde_json::Value]| {
        let p = roots.path().join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, lines.iter().map(|l| format!("{l}\n")).collect::<String>()).unwrap();
    };
    put(
        "claude/projects/-tmp-demo/claude-cli-999.jsonl",
        &[
            serde_json::json!({"type": "user", "cwd": demo, "message": {"role": "user", "content": "fix login race"}}),
            serde_json::json!({"type": "assistant", "message": {"role": "assistant", "content": "Found the mutex issue."}}),
        ],
    );
    put(
        "codex/sessions/2026/12/08/rollout-2026-12-08-codex-cli-777.jsonl",
        &[
            serde_json::json!({"type": "session_meta", "payload": {"id": "codex-cli-777", "cwd": demo}}),
            serde_json::json!({"type": "event_msg", "payload": {"type": "user_message", "message": "refactor router"}}),
        ],
    );
    let _roots = crate::clisessions::tests::with_roots(&roots.path().join("claude"), &roots.path().join("codex")).await;
    let listed = h.n.list_cli_sessions(&ListCLISessionsRequest::default()).unwrap().sessions;
    for (agent, id) in [("claude", "claude-cli-999"), ("codex", "codex-cli-777")] {
        assert!(listed.iter().any(|s| s.agent == agent && s.session_id == id), "no {id}: {listed:?}");
    }
    let req = ImportCLISessionRequest {
        agent: "claude".into(),
        session_id: "claude-cli-999".into(),
        project_id: "demo".into(),
        ..Default::default()
    };
    let imp = h.n.import_cli_session(&h.p, &req).await.unwrap();
    assert!(!imp.existed && imp.session.agent == "claude", "{imp:?}");
    let again = h.n.import_cli_session(&h.p, &req).await.unwrap();
    assert!(again.existed && again.session.session_id == imp.session.session_id, "imported twice: {again:?}");
}

/// 工单 #267, #268: a saved agent that names a skill missing here does not
/// start; an agent's todo made and checked off is told in its session; the
/// mini assistant answers without a trace in the session it is asked about.
/// TestSavedAgentStrictValidationAndTodosAndMiniAssistant.
#[tokio::test]
async fn saved_agent_strict_validation_and_todos_and_mini_assistant() {
    let h = harness(Limits::default());
    let req = StartSessionRequest {
        project_id: "demo".into(),
        agent: "fake".into(),
        prompt: "run recipe".into(),
        saved_agent_id: "sa_broken".into(),
        skills: vec!["nonexistent-skill-xyz".into()],
        ..Default::default()
    };
    let e = h.s().start(&h.p, &req).await.expect_err("a skill that is missing");
    assert_eq!(key(&e), "saved_agent_missing_dependency", "{e:?}");

    let id = h.start("say check todo flow").await;
    h.wait(&id, IDLE).await;
    let made = UpsertAgentTodoRequest {
        session_id: id.clone(),
        title: "Verify production migration".into(),
        note: "Check index build time".into(),
        created_by: "fake".into(),
        ..Default::default()
    };
    let made = h.s().upsert_agent_todo(Some(&h.p), &made).unwrap().todo;
    assert!(!made.todo_id.is_empty() && !made.done, "{made:?}");
    let done = UpsertAgentTodoRequest { todo_id: made.todo_id.clone(), done: Some(true), ..Default::default() };
    assert!(h.s().upsert_agent_todo(Some(&h.p), &done).unwrap().todo.done, "not checked off");
    h.s().sync(crate::writer::WriteOp::default()).await.unwrap();
    let told = h.count(&id, |e| matches!(e.kind, Some(Kind::AgentTodo(_))));
    assert!(told >= 2, "{told} todo events in the session");

    let (events, turns) = (h.events(&id).len(), h.s().get(&h.p, &id).unwrap().progress.turn_count);
    let ask = RunMiniAssistantRequest {
        session_id: id.clone(),
        action: "explain".into(),
        selected_text: "say This code panics immediately.".into(),
        target_language: "zh-CN".into(),
        ..Default::default()
    };
    let res = h.n.run_mini_assistant(&ask).await.unwrap();
    assert!(!res.result.trim().is_empty(), "{res:?}");
    h.s().sync(crate::writer::WriteOp::default()).await.unwrap();
    assert_eq!(h.events(&id).len(), events, "the mini assistant is in the session's events");
    assert_eq!(h.s().get(&h.p, &id).unwrap().progress.turn_count, turns, "or its turns");
}
