//! agy_integration_test.go, antigravitybackground_test.go,
//! burnquiet_test.go and backendfailure_test.go: Antigravity's sessions,
//! with the scripted ACP agent standing in for its server (a child of
//! tests_m33, for its helpers).

use aide_agy::agyignore;
use aide_identity::pb::{
    AdminCommand, SetAgentKickoffPack, SetProjectAutoAllow, TaskVisibility, Workspace, admin_command::Command,
};
use aide_proto::aide::machine::v1::{MachineStatus, SilentBurnAlert};
use aide_proto::aide::session::v1::{Failure, ToolResult};
use aide_provider::{EventKind, Provider, Started, ToolKind};
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _};

use super::super::accounts_tests::{account_world, keep_sign_in};
use super::super::steer_tests::{Answered, pass_on};
use super::*;
use crate::agysessions::TEST_ENV;
use crate::customagents::tests::fake_acp;

const AGY: &str = "antigravity";
const FULL: &str = "danger-full-access";

/// `antigravityHarness`: Antigravity's ACP server (the scripted agent)
/// through the sessions; state is the agent's folder (its background
/// tasks' too).
pub(super) struct Agy {
    pub(super) h: Harness,
    state: tempfile::TempDir,
}

pub(super) fn agy(lim: Limits, env: &[&str]) -> Agy {
    let state = tempfile::tempdir().unwrap();
    let at = |k: &str| format!("{k}={}", state.path().display());
    let mut env: Vec<String> = env.iter().map(|s| s.to_string()).collect();
    env.extend([at("FAKE_ACP_STATE"), format!("{}/gemini", at("GEMINI_HOME"))]);
    let agent = aide_provider::acp::Agent {
        name: AGY.into(),
        command: "fakeacp".into(),
        args: vec!["acp".into()],
        env,
        ..Default::default()
    };
    let mut p = aide_provider::acp::Provider::new(agent, "");
    p.binary = fake_acp();
    let h = harness_with(lim, vec![(AGY, Arc::new(p))]);
    // What the machine itself reads of Antigravity's files is there too.
    TEST_ENV.lock().unwrap().push((h.s().data_dir.clone(), vec![format!("{}/gemini", at("GEMINI_HOME"))]));
    Agy { h, state }
}

pub(super) fn start_req(prompt: &str, mode: &str) -> StartSessionRequest {
    StartSessionRequest {
        project_id: "demo".into(),
        agent: AGY.into(),
        mode: mode.into(),
        prompt: prompt.into(),
        ..Default::default()
    }
}

impl Harness {
    async fn start_agy(&self, prompt: &str) -> String {
        self.s().start(&self.p, &start_req(prompt, FULL)).await.unwrap().session_id
    }

    /// `bgResult`: the latest result of the call that launched task.
    fn bg_result(&self, id: &str, task: &str) -> Option<ToolResult> {
        let mark = format!("(Antigravity task conv/{task}).");
        let mut call = String::new();
        let mut last = None;
        for e in self.events(id) {
            let Some(Kind::ToolResult(r)) = e.kind else { continue };
            if call.is_empty() && r.summary.contains(&mark) {
                call = r.call_id.clone();
            }
            if !call.is_empty() && r.call_id == call {
                last = Some(*r);
            }
        }
        last
    }

    async fn wait_bg(&self, id: &str, task: &str, has: &str) -> ToolResult {
        let mut r = None;
        wait_for(&format!("{task} {has}"), || {
            r = self.bg_result(id, task).filter(|r| r.summary.contains(has));
            r.is_some()
        })
        .await;
        r.unwrap()
    }

    async fn until_said(&self, id: &str, text: &str) {
        wait_for(&format!("the agent saying {text:?}"), || self.said_all(id).iter().any(|s| s == text)).await;
    }

    fn owner_status(&self) -> MachineStatus {
        self.n.status_for(Some(&Principal::owner()))
    }

    /// `burnsOf`.
    fn burns_of(&self, id: &str) -> Vec<SilentBurnAlert> {
        self.owner_status().silent_burns.into_iter().filter(|b| b.session_id == id).collect()
    }
}

/// 工单 #158: through the session, an Antigravity background task shows
/// running after its turn, its log as it grows, its end (exit code) when
/// the agent wakes by itself, the next task the wake launched running on;
/// the session stays idle, the agent process is kept while something runs,
/// and the next turn goes on. TestAntigravityBackgroundTasksInSession.
#[tokio::test]
async fn antigravity_background_tasks_in_session() {
    let a = agy(limits(|l| l.idle_process_ttl = Duration::from_millis(100)), &[]);
    let h = &a.h;
    let id = h
        .start_agy(
            "bg e2e go test ./e2e/...\n\
             say Running the E2E tests in the background.\n\
             wake g1 done e2e 2 FAIL e2e/storage_test.go ;; bg e2e2 go test ./e2e/... ;; say Retrying with a short TMPDIR.\n\
             wake g2 done e2e2 0 PASS ok e2e ;; say E2E passed.",
        )
        .await;
    h.wait(&id, IDLE).await;
    let r = h.bg_result(&id, "e2e").unwrap_or_else(|| panic!("not launched:\n{}", h.dump(&id)));
    assert!(!r.is_error && !r.summary.contains("YOU MUST"), "launched: {r:?}");
    tokio::time::sleep(Duration::from_millis(500)).await; // past idle_process_ttl
    assert!(h.agent_running(&id), "the agent process went while its background task runs");

    let log = a.state.path().join("brain/.system_generated/tasks/e2e.log");
    std::fs::write(&log, "started e2e\nrunning TestStorage 1/3...\n").unwrap();
    h.wait_bg(&id, "e2e", "running TestStorage 1/3...").await;

    std::fs::write(a.state.path().join("g1"), "").unwrap();
    h.until_said(&id, "Retrying with a short TMPDIR.").await;
    let r = h.wait_bg(&id, "e2e", "finished with exit code 2").await;
    assert!(r.is_error && r.summary.contains("FAIL e2e/storage_test.go"), "e2e's end: {r:?}");
    h.wait_bg(&id, "e2e2", "Running in the background").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let r = h.bg_result(&id, "e2e2").unwrap();
    assert!(!r.summary.contains("finished") && h.agent_running(&id), "e2e2, launched by the wake, runs on: {r:?}");
    assert_eq!(h.last_status(&id), IDLE, "a wake is no turn");

    std::fs::write(a.state.path().join("g2"), "").unwrap();
    let r = h.wait_bg(&id, "e2e2", "finished with exit code 0").await;
    assert!(!r.is_error && r.summary.contains("PASS ok e2e"), "e2e2's end: {r:?}");
    h.until_said(&id, "E2E passed.").await;

    h.send(&id, "history").await;
    h.wait(&id, IDLE).await;
    assert_eq!(h.last_turn(&id).result, "history: 2 turns", "the next turn");
}

/// A task still running when its idle agent process is let go at last is
/// said to be no longer followed, though the session has let the process
/// go. TestAntigravityBackgroundTaskOutlivedInSession.
#[tokio::test]
async fn antigravity_background_task_outlived_in_session() {
    let lim = limits(|l| {
        l.idle_process_ttl = Duration::from_millis(50);
        l.background_process_ttl = Duration::from_secs(1);
    });
    let a = agy(lim, &[]);
    let h = &a.h;
    let id = h.start_agy("bg dev pnpm dev").await;
    h.wait(&id, IDLE).await;
    let r = h.wait_bg(&id, "dev", "no longer followed").await;
    assert!(r.is_error, "{r:?}");
    assert!(!h.agent_running(&id), "kept past background_process_ttl");
}

/// `coordinator`: an agent handing out work through Aide, as the
/// coordinator's one-off sessions are started: never followed by the owner.
fn coordinator() -> Principal {
    let mut g = test_client().grant.unwrap();
    g.grant_id = "g_muse".into();
    g.client_id = "c_muse".into();
    g.client_label = "Muse".into();
    g.task_visibility = TaskVisibility::TASK_VISIBILITY_ALL.into();
    Principal::client("c_muse", g)
}

/// 工单 #243: the coordinator's one-off Antigravity sessions finished their
/// one turn and sit idle, their agent processes let go. They use nothing,
/// and none is said to be using quota in the background, however long ago
/// their turn ran without the owner watching.
/// TestFinishedDispatchedSessionsAreNotBackgroundBurn.
#[tokio::test]
async fn finished_dispatched_sessions_are_not_background_burn() {
    let mut a = agy(limits(|l| l.idle_process_ttl = Duration::from_millis(100)), &[]);
    a.h.p = coordinator();
    let h = &a.h;
    let hours = Duration::from_secs(3 * 3600);
    let mut ids = Vec::new();
    for _ in 0..3 {
        let id = h.start_agy("say polished").await;
        h.wait(&id, IDLE).await;
        ids.push(id);
    }
    for id in &ids {
        wait_for(&format!("{id}'s idle agent process let go"), || !h.agent_running(id)).await;
        // Hours later: the turn ran unattended.
        h.s()
            .with_burn(id, |b| {
                assert!(b.unattended_turns > 0, "{id}: the turn was not counted as unattended");
                b.unattended_since = b.unattended_since.map(|t| t - hours);
            })
            .unwrap();
        h.s().live(id).unwrap().mu.lock().unwrap().last_user_at -= hours;
    }
    for id in &ids {
        let b = h.burns_of(id);
        assert!(b.is_empty(), "{id}, finished and idle, is reported as using quota: {b:?}");
    }
}

/// 工单 #243: what the agent does by itself between turns is reported, with
/// when it last did and how often, its finished turns' use apart; a shell
/// command left running in the background alone uses no quota and is not.
/// 立即停止 takes effect at once: the process is let go, the alert goes, and
/// the next message goes on in the same conversation.
/// TestAgentWakeBetweenTurnsIsReportedAndStopped.
#[tokio::test]
async fn agent_wake_between_turns_is_reported_and_stopped() {
    let mut a = agy(Limits::default_limits(), &[]);
    a.h.p = coordinator();
    let h = &a.h;
    let id = h
        .start_agy(
            "bg dev pnpm dev\nsay Started the dev server.\n\
             wake g1 say The dev server is up; checking the page again.",
        )
        .await;
    h.wait(&id, IDLE).await;
    h.wait_bg(&id, "dev", "Running in the background").await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let b = h.burns_of(&id);
    assert!(b.is_empty(), "a background shell command alone is reported: {b:?}");

    let before = SystemTime::now();
    std::fs::write(a.state.path().join("g1"), "").unwrap();
    h.until_said(&id, "The dev server is up; checking the page again.").await;
    let mut b = Vec::new();
    wait_for("the wake reported", || {
        b = h.burns_of(&id);
        b.len() == 1
    })
    .await;
    let b = &b[0];
    assert!(b.kind == "background_activity" && b.wakes == 1 && b.agent_process, "alert: {b:?}");
    let at = crate::feed::as_time(b.last_activity_at.as_option().unwrap());
    assert!(at >= before - Duration::from_secs(1) && at <= SystemTime::now(), "last activity at {at:?}");
    assert!(
        !b.detail.contains("consuming quota in background while session is not open"),
        "the old wording: {:?}",
        b.detail
    );

    // Not waited for: this runtime has one thread, so the process is let go
    // by a task that runs next (Go's Interrupt returns once it is).
    let s = h.s().interrupt_session(&Principal::owner(), &id).unwrap();
    assert_eq!(s.status, IDLE);
    wait_for("the agent process let go", || !h.agent_running(&id)).await;
    let b = h.burns_of(&id);
    assert!(b.is_empty(), "the alert stays after 立即停止: {b:?}");
    let r = h.wait_bg(&id, "dev", "no longer followed").await;
    assert!(r.is_error, "the background task's end: {r:?}");

    h.send(&id, "history").await;
    h.wait(&id, IDLE).await;
    assert_eq!(h.last_turn(&id).result, "history: 2 turns", "the next turn");
}

/// 工单 #242: 全部标为已读 marks read what finished well, and that alone: a
/// failed turn, a question waiting and a running turn are left as they are,
/// and an alert of the agent's background use is not acknowledged by it.
/// TestMarkSeenReadOnlyWhatFinishedWell.
#[tokio::test]
async fn mark_seen_read_only_what_finished_well() {
    let h = harness(Limits::default_limits());
    let owner = Principal::owner();
    let done = h.start("say done").await;
    let failed = h.start("fail it broke").await;
    let asking = h.start("ask Pick|Which one?|a,b").await;
    h.wait(&done, IDLE).await;
    h.wait(&failed, IDLE).await;
    h.wait(&asking, SessionStatus::SESSION_STATUS_WAITING_INPUT).await;
    let read = async |id: &str| {
        let req = MarkSessionSeenRequest { session_id: id.into(), read: true, ..Default::default() };
        h.s().mark_seen(&owner, &req).await.unwrap()
    };

    let after = read(&done).await;
    assert!(
        after.progress.turn_count > 0 && after.seen.turns == after.progress.turn_count,
        "done: seen {:?} of {} turns",
        after.seen,
        after.progress.turn_count
    );
    for id in [&failed, &asking] {
        let before = h.s().get(&owner, id).unwrap();
        let after = read(id).await;
        assert!(
            after.seen.turns == before.seen.turns && after.seen.question_id == before.seen.question_id,
            "{id}: read changed what was seen: {:?} -> {:?}",
            before.seen,
            after.seen
        );
    }

    // Read does not acknowledge what the agent does by itself.
    h.s().note_off_turn(&done, SystemTime::now(), &Default::default());
    read(&done).await;
    let kept = h.s().with_burn(&done, |b| b.off_turn_at.is_some());
    assert_eq!(kept, Some(true), "全部标为已读 acknowledged the agent's background use");
}

/// 工单 #201: Antigravity's backend that loses the conversation mid-turn has
/// its agent give the error as its reply and end the turn as done. Aide
/// fails such a turn, as a provider error (one-click retry), with the
/// backend's words and how far the turn had got; a turn that said and did
/// nothing fails too. A reply is a reply, and the conversation goes on after
/// a failed turn. TestAntigravityBackendErrorFailsTheTurn.
#[tokio::test]
async fn antigravity_backend_error_fails_the_turn() {
    let w = account_world("");
    keep_sign_in(Path::new(&w.home), "oauth-personal");
    let h = &w.h;
    let failure = async |id: &str| -> Option<Failure> {
        let mut f = None;
        wait_for("the turn ended", || {
            let s = h.s().get(&h.p, id).unwrap();
            f = s.progress.last_failure.as_option().cloned();
            (s.status == IDLE || s.status == CRASHED) && s.progress.turn_count > 0
        })
        .await;
        f
    };
    const PROVIDER_ERROR: FailureKind = FailureKind::FAILURE_KIND_PROVIDER_ERROR;

    let broke = h.start_agy("write one.txt hello\nwrite two.txt hello\nsay Requested entity was not found.").await;
    let f = failure(&broke).await.expect("a turn its backend broke off");
    assert!(
        f.kind == PROVIDER_ERROR
            && f.message.contains("\"Requested entity was not found.\"")
            && f.message.contains("after 2 tool call(s), the last: Write two.txt"),
        "a turn its backend broke off: {f:?}"
    );
    // Retried with a message, it goes on in the same conversation and answers.
    h.s().send(&h.p, &broke, "say back again", &[]).await.unwrap();
    wait_for("the retried turn answered and ended without a failure", || {
        let s = h.s().get(&h.p, &broke).unwrap();
        h.said_all(&broke).last().is_some_and(|t| t == "back again")
            && s.status == IDLE
            && s.progress.last_failure.is_unset()
    })
    .await;

    let f = failure(&h.start_agy("nothing here").await).await.expect("a turn that said and did nothing");
    assert!(f.kind == PROVIDER_ERROR && f.message.contains("without a reply or any action"), "{f:?}");
    let f = failure(&h.start_agy("say The entity you asked about was not found in the docs.").await).await;
    assert!(f.is_none(), "a reply that only mentions it: {f:?}");
}

/// TestProjectAntigravityIgnoreAndWorktreeExclude (工单 #216): the ignore
/// file is read, written, removed when empty, and held to its size; the
/// project says it has one; a worktree session gets an untracked one from
/// the project's root, which git status and the turn's commit leave out.
#[tokio::test]
async fn project_antigravity_ignore_and_worktree_exclude() {
    let h = harness(Limits::default_limits());
    let has = async || {
        let p = h.n.projects(&Principal::owner(), false).await.unwrap().projects;
        assert_eq!(p.len(), 1);
        p[0].has_antigravity_ignore
    };
    let got = h.n.get_project_ignore("demo").unwrap();
    assert!(!got.exists && got.content.is_empty(), "at first: {got:?}");
    assert!(!has().await, "at first");
    let e = h.n.set_project_ignore("demo", &"a".repeat(agyignore::MAX_BYTES as usize + 1)).expect_err("too big");
    assert_eq!(e.code, ErrorCode::InvalidArgument, "{e:?}");

    let rules = "# secrets and heavy outputs\nsecret_dir/\n*.pem\n";
    assert!(h.n.set_project_ignore("demo", rules).unwrap().exists);
    let got = h.n.get_project_ignore("demo").unwrap();
    assert!(got.exists && got.content == rules, "after set: {got:?}");
    assert!(has().await, "after set");

    let id = h.start("write edited.txt hello\nsay done").await;
    h.wait(&id, IDLE).await;
    let wt = h.s().ws_path(&id);
    file_is(&wt, agyignore::FILE_NAME, rules);
    assert_eq!(git_in(&wt, &["status", "--porcelain"]), "", "the worktree's status");
    let made = git_in(&wt, &["show", "--name-only", "--format=", "HEAD"]);
    assert!(made.contains("edited.txt") && !made.contains(agyignore::FILE_NAME), "the turn's commit: {made:?}");

    // Cleared with whitespace: the file goes.
    assert!(!h.n.set_project_ignore("demo", "   \n\t ").unwrap().exists);
    assert!(!Path::new(&h.project_path("demo")).join(agyignore::FILE_NAME).exists(), "still there");
}

/// `autoAllowProvider`: its agent reads a file its gate allowed by itself,
/// and keeps the scopes it is told while it runs.
#[derive(Default)]
struct AutoAllow {
    rec: Recorder,
    scopes: Arc<StdMutex<Vec<String>>>,
}

struct AutoAllowSession(Arc<dyn aide_provider::Session>, Arc<StdMutex<Vec<String>>>);

#[async_trait::async_trait]
impl aide_provider::Session for AutoAllowSession {
    async fn send(&self, input: aide_provider::Input) -> std::result::Result<(), aide_provider::Error> {
        self.0.send(input).await
    }
    async fn steer(&self, input: aide_provider::Input) -> std::result::Result<(), aide_provider::Error> {
        self.0.steer(input).await
    }
    fn as_auto_allow_setter(&self) -> Option<&dyn aide_provider::AutoAllowSetter> {
        Some(self)
    }
    pass_on!();
}

impl aide_provider::AutoAllowSetter for AutoAllowSession {
    fn set_auto_allow(&self, scope: &str) {
        self.1.lock().unwrap().push(scope.into());
    }
}

#[async_trait::async_trait]
impl Provider for AutoAllow {
    fn name(&self) -> String {
        AGY.into()
    }
    async fn discover(&self, c: aide_provider::Check) -> aide_provider::Info {
        self.rec.discover(c).await
    }
    async fn start(&self, spec: aide_provider::StartSpec) -> std::result::Result<Started, aide_provider::Error> {
        let mut s = self.rec.start(spec).await?;
        let (tx, events) = tokio::sync::mpsc::channel(32);
        let ev = |kind| aide_provider::Event { kind, call_id: "call-ro-1".into(), ..Default::default() };
        let read = aide_provider::Event {
            tool_kind: ToolKind::Read,
            tool_name: "read_file".into(),
            summary: "Read README.md".into(),
            decision: Some(aide_provider::Decision { allow: true, reason: "auto-allow:read_workspace".into() }),
            ..ev(EventKind::ToolCall)
        };
        let reference = aide_provider::Event { r#ref: "ref-auto-1".into(), ..ev(EventKind::Ref) };
        for e in [reference, read, aide_provider::Event { summary: "ok".into(), ..ev(EventKind::ToolResult) }] {
            tx.send(e).await.unwrap();
        }
        tokio::spawn(async move {
            while let Some(e) = s.events.recv().await {
                if tx.send(e).await.is_err() {
                    return;
                }
            }
        });
        Ok(Started { session: Arc::new(AutoAllowSession(s.session, self.scopes.clone())), events })
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// TestACPAutoAllowAndToolTraceAndKVCleanup (工单 #210, #199): a project's
/// auto-allow goes to new sessions unless they say otherwise; changed while
/// a session runs, its agent is told and it is kept; an allowed call keeps
/// why; a deleted session's metadata and a deleted project's setting go.
#[tokio::test]
async fn acp_auto_allow_and_tool_trace_and_kv_cleanup() {
    let a = Arc::new(AutoAllow::default());
    let mut h = harness_with(Limits::default_limits(), vec![(AGY, a.clone())]);
    h.p = Principal::owner();
    let e = crate::sessionmeta::normalize_auto_allow_scope("bogus").expect_err("a scope there is none of");
    assert_eq!(e.code, ErrorCode::InvalidArgument);

    let set = SetProjectAutoAllow { project_id: "demo".into(), acp_auto_allow: "session".into(), ..Default::default() };
    let cmd = AdminCommand { command: Some(Command::SetProjectAutoAllow(Box::new(set))), ..Default::default() };
    h.n.exec_admin(&cmd).await.unwrap();
    let projects = h.n.projects(&h.p, false).await.unwrap().projects;
    assert!(projects.len() == 1 && projects[0].acp_auto_allow == "session", "{projects:?}");

    // The project's default.
    let s1 = h.s().start(&h.p, &start_req("say hello", "")).await.unwrap();
    assert_eq!(s1.acp_auto_allow, "session");
    let s1 = s1.session_id;
    h.wait(&s1, IDLE).await;
    assert_eq!(a.rec.spec(0).acp_auto_allow, "session", "what the agent started with");
    // Why a call was allowed is kept.
    let call = h.events(&s1).into_iter().find_map(|e| match e.kind {
        Some(Kind::ToolCall(c)) if c.call_id == "call-ro-1" => Some(c),
        _ => None,
    });
    let call = call.expect("the read");
    assert_eq!((&*call.decision, &*call.reason), ("allow", "auto-allow:read_workspace"));

    // Changed while its agent runs.
    assert_eq!(h.s().set_auto_allow(&h.p, &s1, "once").unwrap().acp_auto_allow, "once");
    assert_eq!(*a.scopes.lock().unwrap(), ["once"], "the running agent was told");

    // "off" at its start goes before the project's.
    let req = StartSessionRequest { acp_auto_allow: "off".into(), ..start_req("say off", "") };
    let s2 = h.s().start(&h.p, &req).await.unwrap();
    assert_eq!(s2.acp_auto_allow, "");
    h.wait(&s2.session_id, IDLE).await;
    h.s().archive(&h.p, &s2.session_id).await.unwrap();

    h.s().archive(&h.p, &s1).await.unwrap();
    let meta = crate::store::session_meta_key(&s1);
    assert!(h.n.st.get(&meta).unwrap().is_some_and(|b| !b.is_empty()), "no metadata before the delete");
    h.s().delete(&h.p, &s1).await.unwrap();
    assert_eq!(h.n.st.get(&meta).unwrap(), None, "left after the delete");

    h.s().delete(&h.p, &s2.session_id).await.unwrap();
    h.n.st.delete_project("demo").unwrap();
    let kept = h.n.st.get(&crate::store::project_auto_allow_key("demo")).unwrap();
    assert_eq!(kept, None, "left after the project's delete");
}

/// TestAntigravityKickoffPack (工单 #209): on by default for Antigravity and
/// shown on its status; at most 1500 bytes go before the first turn's
/// prompt, not into the message kept, with nothing its ignore file hides;
/// none once turned off.
#[tokio::test]
async fn antigravity_kickoff_pack() {
    let rec = Arc::new(Recorder::default());
    let mut h = harness_with(Limits::default_limits(), vec![(AGY, rec.clone())]);
    h.p = Principal::owner();
    crate::wait_checked(h.n.check_agents(false, crate::AGENTS_ONCE)).await;
    let dir = h.project_path("demo");
    let dir = Path::new(&dir);
    std::fs::create_dir_all(dir.join("ignored_secrets")).unwrap();
    std::fs::write(dir.join("ignored_secrets/key.txt"), "nope").unwrap();
    std::fs::write(dir.join("Makefile"), "build:\n\tgo build ./...\ntest:\n\tgo test ./...\n").unwrap();
    h.n.set_project_ignore("demo", "ignored_secrets/\n").unwrap();
    let st = h.agent_row(AGY);
    assert!(
        st.kickoff_pack
            && st.kickoff_guidance.contains("batch_search")
            && st.kickoff_guidance.contains(".antigravityignore"),
        "its status: {st:?}"
    );

    let id = h.start_agent(AGY, "say first").await;
    h.wait(&id, IDLE).await;
    let got = rec.spec(0).prompt;
    let pack = got.strip_suffix("\n\nsay first").unwrap_or_else(|| panic!("the prompt: {got}"));
    assert!(
        pack.starts_with("<antigravity_kickoff_pack>\n") && pack.ends_with("</antigravity_kickoff_pack>"),
        "the prompt: {got}"
    );
    assert!(pack.len() <= crate::kickoff::MAX_KICKOFF_PACK_BYTES, "{} bytes", pack.len());
    assert!(!pack.contains("ignored_secrets"), "an ignored folder in it:\n{pack}");
    assert_eq!(h.user_texts(&id), ["say first"], "the message kept");

    let off = SetAgentKickoffPack { agent: AGY.into(), enabled: false, ..Default::default() };
    let cmd = AdminCommand { command: Some(Command::SetAgentKickoffPack(Box::new(off))), ..Default::default() };
    h.n.exec_admin(&cmd).await.unwrap();
    assert!(!h.agent_row(AGY).kickoff_pack, "still on");
    let id = h.start_agent(AGY, "say plain").await;
    h.wait(&id, IDLE).await;
    assert_eq!(rec.spec(1).prompt, "say plain", "turned off");
}

/// TestMessageMCPBatchToolsAndOutputSlimming (工单 #212, #213): a session's
/// tools, asked over MCP through its own socket and token: an ignored path
/// read on purpose is in the audit, and a long output comes back slimmed,
/// the whole of it in the session's spill folder.
#[tokio::test]
async fn message_mcp_batch_tools_and_output_slimming() {
    let rec = Arc::new(Recorder::default());
    let mut h = harness_with(Limits::default_limits(), vec![(AGY, rec)]);
    h.p = Principal::owner();
    h.audit_on();
    tokio::spawn(h.n.clone().serve_session_tools(h.stop.clone()));
    wait_for("the sessions' tools socket", || !h.n.mcp_servers("s_probe").is_empty()).await;
    let full = aide_provider::Mode { id: FULL.into(), name: "Full access".into() };
    h.n.offered(AGY, aide_provider::Offers { modes: vec![full], ..Default::default() });
    h.n.set_project_ignore("demo", "secret.env\n").unwrap();
    let id = h.start_agy("say mcp").await;
    h.wait(&id, IDLE).await;
    let wt = h.s().ws_path(&id);
    let wt = Path::new(&wt);
    std::fs::write(wt.join("secret.env"), "API_TOKEN=xyz\n").unwrap();
    let c = |i: usize| char::from(b'a' + (i % 26) as u8);
    let big: String = (0..300)
        .map(|i| {
            let a = format!("{}{}{}", c(i), c(i / 3), c(i / 7));
            let b = format!("{}{}{}{}", c(i * 5), c(i * 11), c(i * 13), c(i * 17));
            format!("symbol_{a} :: handler_{b} {{ payload_identifier_{b}_{a} }}\n")
        })
        .collect();
    std::fs::write(wt.join("large.txt"), big).unwrap();

    let servers = h.n.mcp_servers(&id);
    let [mcp] = &servers[..] else { panic!("the session's tools: {servers:?}") };
    let (client, server) = tokio::io::duplex(1 << 16);
    let (r, w) = tokio::io::split(server);
    tokio::spawn(crate::messagemcp::serve_tools(
        mcp.env["AIDE_TOOLS_SOCKET"].clone(),
        mcp.env["AIDE_TOOLS_TOKEN"].clone(),
        r,
        w,
    ));
    let (cr, mut cw) = tokio::io::split(client);
    let mut lines = tokio::io::BufReader::new(cr).lines();
    let mut ask = async |method: &str, params: serde_json::Value| {
        let m = serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        cw.write_all(format!("{m}\n").as_bytes()).await.unwrap();
        let line = lines.next_line().await.unwrap().unwrap();
        serde_json::from_str::<serde_json::Value>(&line).unwrap()["result"].clone()
    };
    let list = ask("tools/list", serde_json::json!({})).await;
    let names: Vec<&str> = list["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    for want in ["message_send", "message_contacts", "batch_search", "quick_outline", "apply_edits"] {
        assert!(names.contains(&want), "no {want}: {names:?}");
    }

    let query = serde_json::json!({"type": "text", "pattern": "API_TOKEN", "path": "secret.env"});
    let args = serde_json::json!({"name": "batch_search", "arguments": {"queries": [query]}});
    let res = ask("tools/call", args).await;
    assert_ne!(res["isError"], true, "a search of an ignored file: {res}");
    let audit = h.audit_of("session.ignore_override");
    assert!(
        audit.first().is_some_and(|r| r["action"] == "batch_search" && r["detail"] == "secret.env"),
        "the audit: {audit:?}"
    );

    let args = serde_json::json!({"name": "apply_edits", "arguments": {
        "edits": [{"path": "edited.txt", "create": "ok\n"}],
        "verify": "cat large.txt",
    }});
    let res = ask("tools/call", args).await;
    assert_ne!(res["isError"], true, "edits and a verify command: {res}");
    let text = res["content"][0]["text"].as_str().unwrap();
    assert!(
        text.len() <= aide_agy::agytools::MAX_INLINE_BYTES && text.contains("spill"),
        "{} bytes: {}",
        text.len(),
        text.chars().take(240).collect::<String>()
    );
    let spill = h.n.cfg.data_dir.join("sessions").join(&id).join("tmp/spill");
    assert!(std::fs::read_dir(&spill).is_ok_and(|d| d.count() > 0), "nothing in {}", spill.display());

    // Not connected: a message waits, said so in Go's words.
    let args = serde_json::json!({"name": "message_send", "arguments": {"message": "hi"}});
    let res = ask("tools/call", args).await;
    let said = res["content"][0]["text"].as_str().unwrap();
    assert!(res["isError"] == true && said.contains("this machine is not connected"), "{res}");
}

/// TestNativeACPForkAndSharedWorkspaceBranch (工单 #206): a branch from the
/// latest turn that shares the workspace keeps its unsaved files and forks
/// the agent's own conversation; one from an earlier turn doesn't fork it,
/// and is told the history; archiving the first keeps the shared folder.
#[tokio::test]
async fn native_acp_fork_and_shared_workspace_branch() {
    let mut a = agy(Limits::default_limits(), &["FAKE_ACP_FORK=1"]);
    a.h.p = Principal::owner();
    let h = &a.h;
    crate::wait_checked(h.n.check_agents_on_purpose()).await;
    let s1 = h.start_agy("write committed.txt v1\nsay turn1").await;
    h.wait(&s1, IDLE).await;
    h.send(&s1, "say turn2").await;
    h.wait(&s1, IDLE).await;
    let wt = h.s().ws_path(&s1);
    std::fs::write(Path::new(&wt).join("dirty.txt"), "uncommitted\n").unwrap();
    let branch = async |turn: u32, prompt: &str| {
        let req = ForkSessionRequest {
            session_id: s1.clone(),
            turn,
            prompt: prompt.into(),
            share_workspace: true,
            ..Default::default()
        };
        let f = h.s().fork(&h.p, &req).await.unwrap();
        h.wait(&f.session_id, IDLE).await
    };

    let latest = branch(2, "history").await;
    assert!(
        latest.fork_native && latest.forked_from_session_id == s1 && latest.forked_from_turn == 2,
        "from the latest turn: {latest:?}"
    );
    assert!(latest.result.contains("history: 3 turns"), "two turns inherited: {:?}", latest.result);
    let row = h.n.st.session(&latest.session_id).unwrap().unwrap();
    assert!(
        row.workspace == Workspace::WORKSPACE_IN_PLACE && row.worktree == wt,
        "the shared folder: {:?} {:?}",
        row.workspace,
        row.worktree
    );

    let earlier = branch(1, "say branched-early").await;
    assert!(
        !earlier.fork_native && earlier.forked_from_session_id == s1 && earlier.forked_from_turn == 1,
        "from an earlier turn: {earlier:?}"
    );

    h.s().archive(&h.p, &s1).await.unwrap();
    file_is(&wt, "dirty.txt", "uncommitted\n");
}

/// TestPromptCacheStatusBustCauseAndSilentWarmup (工单 #214): the cache's
/// state and why it was lost (a small Gemini 4 context has none), and a
/// warm-up that refreshes it with an event and no message in the
/// conversation.
#[tokio::test]
async fn prompt_cache_status_bust_cause_and_silent_warmup() {
    const SMALL: &str = "gemini-small";
    const LARGE: &str = "claude-large";
    let models = format!("FAKE_ACP_MODELS={SMALL},{LARGE}");
    let mut a = agy(Limits::default_limits(), &[&models]);
    a.h.p = Principal::owner();
    let h = &a.h;
    let req = StartSessionRequest { model: SMALL.into(), ..start_req("tokens 1200 100 0 0\nsay small", "") };
    let small = h.s().start(&h.p, &req).await.unwrap().session_id;
    let s = h.wait(&small, IDLE).await;
    let c = s.cache_status.as_option().expect("a cache status");
    assert!(c.warmth == "under_threshold" && c.last_drop_cause.is_empty(), "a small context: {c:?}");

    let req = StartSessionRequest {
        model: LARGE.into(),
        auto_warmup: true,
        ..start_req("tokens 1000 400 6000 1000\nsay turn1", "")
    };
    let id = h.s().start(&h.p, &req).await.unwrap().session_id;
    let s = h.wait(&id, IDLE).await;
    let c = &s.cache_status;
    assert!(c.warmth == "hot" && c.auto_warmup && c.ttl_seconds > 0, "after a turn: {c:?}");

    // Lost within minutes, its context much the same: the prefix changed.
    h.send(&id, "tokens 8500 300 0 0\nsay turn2").await;
    let s = h.wait(&id, IDLE).await;
    let c = &s.cache_status;
    assert_eq!((&*c.last_drop_cause, c.last_drop_wasted_tokens), ("prefix_drift", 8000), "{c:?}");
    // Its context shrunk: compacted.
    h.send(&id, "tokens 4500 200 0 0\nsay turn3").await;
    let s = h.wait(&id, IDLE).await;
    let c = &s.cache_status;
    assert_eq!((&*c.last_drop_cause, c.last_drop_wasted_tokens), ("compaction_or_truncation", 8500), "{c:?}");

    let before = h.user_texts(&id).len();
    let warmed = h.n.sessions.warm_cache(&h.p, &id).await.unwrap();
    assert_eq!(warmed.cache_status.warmup_count, 1, "{:?}", warmed.cache_status);
    assert_eq!(h.user_texts(&id).len(), before, "the warm-up is in the conversation");
    h.s().sync(crate::writer::WriteOp::default()).await.unwrap();
    let told = h.count(&id, |e| matches!(&e.kind, Some(Kind::CacheWarmup(w)) if !w.auto && w.error.is_empty()));
    assert_eq!(told, 1, "its event:\n{}", h.dump(&id));

    let s = h.s().set_auto_warmup(&h.p, &id, false).unwrap();
    assert!(!s.cache_status.auto_warmup, "turned off: {:?}", s.cache_status);
}

/// TestSilentBurnMonitorAndOwnerOnlyVisibility (工单 #215): a session that
/// runs with no owner input for 10 minutes, and what the Safety Monitor's
/// log says, are reported to the owner alone, until the owner opens the
/// session.
#[tokio::test]
async fn silent_burn_monitor_and_owner_only_visibility() {
    let mut a = agy(Limits::default_limits(), &[]);
    a.h.p = Principal::owner();
    let h = &a.h;
    let logs = a.state.path().join("gemini/antigravity-cli/logs");
    std::fs::create_dir_all(&logs).unwrap();
    let id = h.start_agy("sleep 60s\nsay done").await;
    h.wait(&id, RUNNING).await;
    h.s().live(&id).unwrap().mu.lock().unwrap().last_user_at = SystemTime::now() - Duration::from_secs(12 * 60);
    h.s().with_burn(&id, |b| {
        b.unattended_in_tokens = 50_000;
        b.unattended_out_tokens = 4_000;
    });
    std::fs::write(
        logs.join("cli.log"),
        "2026-11-30 INFO parent sir_flash_lite failed, running it anyway\n\
         2026-11-30 WARN severe_internal_risks_agy call 1\n\
         2026-11-30 WARN severe_internal_risks_agy call 2\n\
         2026-11-30 WARN severe_internal_risks_agy call 3\n",
    )
    .unwrap();
    // A scan before the log was there holds the next one off.
    h.n.scan_safety_monitor(SystemTime::now(), "", "", true);

    let burns = h.owner_status().silent_burns;
    assert!(
        burns.iter().any(|b| b.kind == "unattended_session" && b.session_id == id && b.burned_input_tokens == 50_000),
        "no unattended session: {burns:?}"
    );
    assert!(
        burns.iter().any(|b| b.kind == "safety_monitor"
            && b.detail.contains("429_avalanche")
            && b.detail.contains("heavy_burst_or_sticky")),
        "nothing of the Safety Monitor: {burns:?}"
    );
    let theirs = h.n.status_for(Some(&test_client())).silent_burns;
    assert!(theirs.is_empty(), "a client sees them: {theirs:?}");

    let seen = MarkSessionSeenRequest { session_id: id.clone(), opened: true, ..Default::default() };
    h.s().mark_seen(&h.p, &seen).await.unwrap();
    h.s().interrupt_session(&h.p, &id).unwrap();
    h.wait(&id, IDLE).await;
    let after = h.owner_status().silent_burns;
    assert!(after.is_empty(), "opened and stopped: {after:?}");
}
