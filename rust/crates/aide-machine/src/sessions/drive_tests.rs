//! Who may drive a session and what it runs with, where it works, and its
//! repository (a child of tests_m33, for its helpers).

use aide_identity::pb::{TaskVisibility, Workspace};
use aide_proto::aide::session::v1::{
    AgentControl, GetDiffRequest, GetSessionPullRequestRequest, ToolResult, receipt_recipient::State,
};

use super::*;
use crate::customagents::tests::fake_acp;
use crate::pullrequest::tests::{FakeGh, GH_FOR_TEST, PR_VIEW};
use crate::sessionmeta::{ReceiptMeta, ReceiptTo};
use crate::workspace::tests::{test_repo, test_repo_at};

const RUNNING: SessionStatus = RUNNING_S;

fn msg(e: &Error) -> &str {
    e.message.as_deref().unwrap_or_default()
}

/// `agentOf`: a client of account owner with every project and agent, that
/// sees every session.
fn agent_of(id: &str, label: &str, category: &str, owner: &str) -> Principal {
    let g = aide_identity::pb::Grant {
        owner_id: owner.into(),
        grant_id: format!("g_{id}"),
        client_id: id.into(),
        client_label: label.into(),
        client_category: category.into(),
        task_visibility: TaskVisibility::TASK_VISIBILITY_ALL.into(),
        machine_ids: vec!["*".into()],
        project_ids: vec!["*".into()],
        agents: vec!["*".into()],
        ..Default::default()
    };
    Principal::client(id, g)
}

fn with_grant(p: Principal, f: impl FnOnce(&mut aide_identity::pb::Grant)) -> Principal {
    let mut g = p.grant.as_ref().unwrap().clone();
    f(&mut g);
    let id = g.client_id.clone();
    Principal::client(&id, g)
}

impl Harness {
    fn agent_controls(&self, id: &str) -> Vec<AgentControl> {
        let kind = |e: SessionEvent| match e.kind {
            Some(Kind::AgentControl(c)) => Some(*c),
            _ => None,
        };
        self.events(id).into_iter().filter_map(kind).collect()
    }

    fn last_tool_result(&self, id: &str) -> ToolResult {
        let kind = |e: SessionEvent| match e.kind {
            Some(Kind::ToolResult(r)) => Some(*r),
            _ => None,
        };
        self.events(id).into_iter().filter_map(kind).next_back().expect("no tool call")
    }
}

/// 工单 #284: the owner's personal agent stops and archives a session the
/// owner started in the app, as the owner may; the session's record says it
/// did. A coding agent on a machine, an agent of another account, and an
/// agent that cannot see the session are refused.
/// TestPersonalAgentStopsTheOwnersSession.
#[tokio::test]
async fn personal_agent_stops_the_owners_session() {
    let mut h = harness(Limits::default_limits());
    h.n.mu.lock().unwrap().owner_id = "o_me".into();
    let owner = Principal::owner();
    h.p = owner.clone();
    let id = h.start("hang").await;
    h.wait(&id, RUNNING).await;

    let refused = [
        ("a coding agent on a machine", agent_of("c_dsh", "DSH on work-pc", "", "o_me")),
        ("a coding agent by its name", agent_of("c_codex", "Codex", "", "o_me")),
        ("Aide's own command line", agent_of("c_cli", "client@work-pc", "personal", "o_me")),
        ("one the owner filed as local", agent_of("c_local", "Muse", "local", "o_me")),
        ("a personal agent of another owner", agent_of("c_theirs", "Muse", "", "o_other")),
    ];
    for (what, p) in &refused {
        let e = h.s().interrupt_session(p, &id).expect_err(what);
        assert_eq!(e.code, ErrorCode::PermissionDenied, "{what} interrupting the owner's session: {e:?}");
        let e = h.s().archive(p, &id).await.expect_err(what);
        assert_eq!(e.code, ErrorCode::PermissionDenied, "{what} archiving the owner's session: {e:?}");
    }
    let muse = agent_of("c_muse", "Muse", "", "o_me");
    let own = with_grant(agent_of("c_own", "Muse", "", "o_me"), |g| {
        g.task_visibility = TaskVisibility::TASK_VISIBILITY_OWN.into();
    });
    let e = h.s().interrupt_session(&own, &id).expect_err("sees only its own sessions");
    assert_eq!(e.code, ErrorCode::NotFound, "{e:?}");
    let narrow = with_grant(agent_of("c_narrow", "Muse", "", "o_me"), |g| g.project_ids = vec!["elsewhere".into()]);
    h.s().interrupt_session(&narrow, &id).expect_err("its grant has not this project");
    assert_eq!(h.s().get(&owner, &id).unwrap().status, RUNNING, "a refused stop changed the session");
    assert_eq!(h.agent_controls(&id), [], "a refused stop is in the record");

    // Muse stops it, then archives it.
    h.s().interrupt_session(&muse, &id).unwrap();
    let got = h.wait(&id, IDLE).await;
    let f = &got.progress.last_failure;
    assert!(
        f.kind == FailureKind::FAILURE_KIND_INTERRUPTED && f.message == "interrupted by c_muse",
        "the stopped turn: {f:?}"
    );
    // Muse may not do more than stop and archive it: it never unarchives.
    h.s().archive(&muse, &id).await.unwrap();
    let e = h.s().unarchive(&muse, &id).await.expect_err("Muse unarchiving the owner's session");
    assert_eq!(e.code, ErrorCode::PermissionDenied, "{e:?}");
    assert_eq!(h.s().get(&owner, &id).unwrap().status, ARCHIVED);
    let c = h.agent_controls(&id);
    assert!(
        c.len() == 2
            && c[0].action == "interrupt"
            && c[1].action == "archive"
            && c[0].by == "c_muse"
            && c[1].by_name == "Muse",
        "the session's record of what Muse did: {c:?}"
    );
}

/// What its own starter does to its session is no news in its record, and a
/// personal agent on its own session is as before.
/// TestOwnStopIsNotRecordedAsForTheOwner.
#[tokio::test]
async fn own_stop_is_not_recorded_as_for_the_owner() {
    let mut h = harness(Limits::default_limits());
    h.n.mu.lock().unwrap().owner_id = "o_me".into();
    h.p = agent_of("c_muse", "Muse", "", "o_me");
    let id = h.start("hang").await;
    h.wait(&id, RUNNING).await;
    h.s().interrupt_session(&h.p, &id).unwrap();
    h.wait(&id, IDLE).await;
    h.s().interrupt_session(&Principal::owner(), &id).unwrap();
    assert_eq!(h.agent_controls(&id), [], "its own stop, and the owner's, recorded as an agent's for the owner");
    // Another personal agent of the account may stop it too: it acts for
    // the owner, who may.
    h.send(&id, "hang").await;
    h.wait(&id, RUNNING).await;
    h.s().interrupt_session(&agent_of("c_grok", "Grok Bot (cursor.com)", "", "o_me"), &id).unwrap();
    wait_for("Grok Bot's stop in the record", || h.agent_controls(&id).len() == 1).await;
}

/// 工单 #170: a mode changed while an Antigravity session lives decides its
/// next tool call (Aide's own gate enforces it) and the session says it
/// runs in it. TestSetModeWhileItRuns.
#[tokio::test]
async fn set_mode_while_it_runs() {
    let a = antigravity_tests::agy(Limits::default(), &[]);
    let h = &a.h;
    let req = antigravity_tests::start_req("shell echo one", "workspace-write");
    let id = h.s().start(&h.p, &req).await.unwrap().session_id;
    h.wait(&id, IDLE).await;
    // The last tool call's result: refused by the gate, it is an error.
    let r = h.last_tool_result(&id);
    assert!(r.is_error, "workspace-write let a shell command run: {r:?}");
    assert!(h.agent_running(&id), "the agent's process went: the mode would only apply at its next start");

    // The owner loosens it while it lives: the next call runs.
    let got = h.s().set_mode(&h.p, &id, "danger-full-access").await.unwrap();
    assert_eq!(got.mode, "danger-full-access");
    h.send(&id, "shell echo two").await;
    h.wait(&id, IDLE).await;
    let r = h.last_tool_result(&id);
    assert!(!r.is_error && r.summary.contains("two"), "danger-full-access refused the next call: {r:?}");
    // And tightens it again: the next one is refused.
    h.s().set_mode(&h.p, &id, "read-only").await.unwrap();
    h.send(&id, "shell echo three").await;
    h.wait(&id, IDLE).await;
    let r = h.last_tool_result(&id);
    assert!(r.is_error && !r.summary.contains("three"), "read-only let a shell command run: {r:?}");
    assert_eq!(h.s().get(&h.p, &id).unwrap().mode, "read-only");
    // A mode the agent does not have is refused, naming the ones it has.
    let e = h.s().set_mode(&h.p, &id, "yolo").await.expect_err("an unknown mode");
    assert!(e.code == ErrorCode::InvalidArgument && msg(&e).contains("danger-full-access"), "{e:?}");
}

/// A harness with one more agent, the scripted ACP one with env; its folder
/// goes with it.
fn acp_harness(lim: Limits, agent: aide_provider::acp::Agent, env: &[&str]) -> (Harness, tempfile::TempDir) {
    let state = tempfile::tempdir().unwrap();
    let mut env: Vec<String> = env.iter().map(|s| s.to_string()).collect();
    env.push(format!("FAKE_ACP_STATE={}", state.path().display()));
    env.push(format!("FAKE_ACP_LOG={}", state.path().join("acp.log").display()));
    let name = agent.name.clone();
    let mut p =
        aide_provider::acp::Provider::new(aide_provider::acp::Agent { command: "fakeacp".into(), env, ..agent }, "");
    p.binary = fake_acp();
    (harness_with(lim, vec![(&name, Arc::new(p))]), state)
}

/// DeepSeek Harness takes its preset as its process starts: a change is
/// refused and says why; nor has an archived session one to change.
/// TestSetModeDSHIsFixed.
#[tokio::test]
async fn set_mode_dsh_is_fixed() {
    let dsh = aide_provider::acp::Agent {
        name: "deepseek".into(),
        args: ["--profile", "acp"].map(String::from).into(),
        dsh_presets: true,
        ..Default::default()
    };
    let (h, _state) = acp_harness(Limits::default(), dsh, &["FAKE_ACP_PRESETS="]);
    let id = h.start_agent("deepseek", "say hi").await;
    h.wait(&id, IDLE).await;
    let e = h.s().set_mode(&h.p, &id, "read-only").await.expect_err("a DSH session's mode changed");
    assert!(e.code == ErrorCode::FailedPrecondition && key(&e) == "mode_fixed", "{e:?}");
    h.s().archive(&h.p, &id).await.unwrap();
    let e = h.s().set_mode(&h.p, &id, "read-only").await.expect_err("an archived session's mode");
    assert_eq!(e.code, ErrorCode::FailedPrecondition, "{e:?}");
}

fn gemini() -> aide_provider::acp::Agent {
    aide_provider::acp::Agent { name: "gemini".into(), args: vec!["acp".into()], ..Default::default() }
}

/// Another ACP agent with modes takes the change over ACP while it runs, as
/// it took the one it started with (工单 #170). TestSetModeOverACP.
#[tokio::test]
async fn set_mode_over_acp() {
    let (h, state) = acp_harness(Limits::default(), gemini(), &["FAKE_ACP_MODES=ask,auto"]);
    let id = h.start_agent("gemini", "say hi").await;
    h.wait(&id, IDLE).await;
    assert_eq!(h.s().set_mode(&h.p, &id, "auto").await.unwrap().mode, "auto");
    let log = read_text(state.path().join("acp.log"));
    assert!(log.contains("session/set_mode"), "the agent was not told: {log}");
}

/// What an automation runs with is checked against what its agent told of
/// itself; one not available now, or that has told nothing yet, may still
/// hold it by the time of its run (工单 #189).
/// TestAutomationSaveTakesWhatMayHoldByItsRun.
#[tokio::test]
async fn automation_save_takes_what_may_hold_by_its_run() {
    use mv1::{Automation, AutomationSchedule, automation_schedule::Kind as SchedKind};
    let state = tempfile::tempdir().unwrap();
    let acp = |agent, binary: String| {
        let mut p = aide_provider::acp::Provider::new(agent, "");
        p.binary = binary;
        Arc::new(p) as Arc<dyn aide_provider::Provider>
    };
    let env = vec!["FAKE_ACP_MODES=ask,auto".to_string(), format!("FAKE_ACP_STATE={}", state.path().display())];
    let gone = aide_provider::acp::Agent { name: "qwen".into(), command: "nothere".into(), ..Default::default() };
    let nowhere = state.path().join("none").to_string_lossy().into_owned();
    let here = aide_provider::acp::Agent { command: "fakeacp".into(), env, ..gemini() };
    let h = harness_with(Limits::default(), vec![("gemini", acp(here, fake_acp())), ("qwen", acp(gone, nowhere))]);
    let save = async |agent: &str, mode: &str, effort: &str| {
        let schedule = AutomationSchedule { kind: SchedKind::KIND_DAILY.into(), hour: 9, ..Default::default() };
        let a = Automation {
            name: "x".into(),
            project_id: "demo".into(),
            agent: agent.into(),
            mode: mode.into(),
            effort: effort.into(),
            prompt: "say hi".into(),
            schedule: buffa::MessageField::some(schedule),
            ..Default::default()
        };
        h.n.save_automation(Some(&a)).await
    };
    save("qwen", "whatever", "max").await.expect("an agent not available now");
    save("gemini", "auto", "high").await.expect("an ACP agent's mode and effort before it told them");
    let id = h.start_agent("gemini", "say hi").await;
    h.wait(&id, IDLE).await;
    save("gemini", "auto", "").await.expect("a mode it told");
    let e = save("gemini", "nope", "").await.expect_err("a mode it told it does not have");
    assert!(e.code == ErrorCode::InvalidArgument && msg(&e).contains("ask, auto"), "{e:?}");
    h.s().archive(&h.p, &id).await.unwrap();
}

/// 工单 #296: an ACP agent's session changes its model and reasoning effort
/// in place: the running agent is told (session/set_config_option), or one
/// whose process has gone starts again with them; its next turn runs on
/// them in the same conversation. One the agent does not offer is refused
/// and changes nothing; an agent outside ACP, which takes them as its
/// process starts, refuses it (model_fixed). TestSetModelOverACP.
#[tokio::test]
async fn set_model_over_acp() {
    let gone_soon = limits(|l| l.idle_process_ttl = Duration::from_millis(100));
    for (running, lim) in [(true, Limits::default()), (false, gone_soon)] {
        let env = ["FAKE_ACP_MODELS=alpha,beta", "FAKE_ACP_CONFIG=1", "FAKE_ACP_EFFORTS=beta=low|high"];
        let (h, state) = acp_harness(lim, gemini(), &env);
        let log = || read_text(state.path().join("acp.log"));
        let req = StartSessionRequest {
            project_id: "demo".into(),
            agent: "gemini".into(),
            model: "alpha".into(),
            prompt: "config".into(),
            ..Default::default()
        };
        let id = h.s().start(&h.p, &req).await.unwrap().session_id;
        h.wait(&id, IDLE).await;
        if running {
            assert!(h.agent_running(&id), "the agent's process went");
        } else {
            wait_for("the idle agent to stop", || !h.agent_running(&id)).await;
        }
        let got = h.s().set_model(&h.p, &id, "beta", "high").await.unwrap();
        assert_eq!((&*got.model, &*got.effort), ("beta", "high"));
        // The running agent told the new model's efforts, for the apps to offer.
        let offers = h.n.mu.lock().unwrap().offers.get("gemini").cloned().unwrap_or_default();
        let beta = offers.models.into_iter().find(|m| m.id == "beta").expect("beta is offered");
        let told = running.then(|| vec!["low".to_string(), "high".into()]);
        assert_eq!(beta.efforts.filter(|e| !e.is_empty()), told, "the efforts told, running: {running}");
        let n = log().matches("session/set_config_option").count();
        assert_eq!(n, if running { 3 } else { 1 }, "how often the agent was told, running: {running}:\n{}", log());
        h.send(&id, "config").await;
        h.wait(&id, IDLE).await;
        let last = h.said_all(&id).pop().unwrap();
        assert!(last.starts_with("config: beta high"), "the next turn ran with {last:?}");
        assert_eq!(log().matches("session/new").count(), 1, "a new conversation:\n{}", log());
        if running {
            let e = h.s().set_model(&h.p, &id, "gamma", "").await.expect_err("a model it does not offer");
            assert_eq!(e.code, ErrorCode::FailedPrecondition, "{e:?}");
            let g = h.s().get(&h.p, &id).unwrap();
            assert_eq!((&*g.model, &*g.effort), ("beta", "high"), "after a refused model");
        }
        let e = h.s().set_model(&h.p, &id, "", "").await.expect_err("nothing named");
        assert_eq!(e.code, ErrorCode::InvalidArgument, "{e:?}");
    }
    let h = harness(Limits::default());
    let id = h.start("hi").await;
    h.wait(&id, IDLE).await;
    let e = h.s().set_model(&h.p, &id, "other", "").await.expect_err("an agent outside ACP");
    assert!(e.code == ErrorCode::FailedPrecondition && key(&e) == "model_fixed", "{e:?}");
}

/// `claudeModes`: the fake agent as Claude Code, with its modes.
#[derive(Default)]
struct ClaudeModes(Recorder);

#[async_trait::async_trait]
impl aide_provider::Provider for ClaudeModes {
    fn name(&self) -> String {
        "claude".into()
    }
    async fn discover(&self, c: aide_provider::Check) -> aide_provider::Info {
        let mut i = self.0.discover(c).await;
        i.name = "claude".into();
        i.modes = aide_provider::claude::modes();
        i.own.mode = aide_provider::claude::DEFAULT_MODE.into();
        i
    }
    async fn start(
        &self,
        spec: aide_provider::StartSpec,
    ) -> std::result::Result<aide_provider::Started, aide_provider::Error> {
        self.0.start(spec).await
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// 工单 #200: a Claude Code session goes to the agent in the mode chosen,
/// held to its project's preset: none chosen, it starts in the preset; one
/// past it is refused, saying why and what is within it, never started in
/// less; a DSH preset that is none of the three holds it to nothing. A
/// change of mode while it lives is held to it too.
/// TestClaudeModeWithinProject.
#[tokio::test]
async fn claude_mode_within_project() {
    const PAST: &str = "project \"demo\" holds Claude Code sessions to workspace-write, and mode \"auto\" goes past it: \
                        choose a mode within it (default, acceptEdits, plan, dontAsk, read-only, workspace-write), \
                        or raise the project's permission";
    for (preset, mode, want, refuse) in [
        ("", "auto", "auto", ""),
        ("", "", "", ""),
        ("workspace-write", "", "workspace-write", ""),
        ("workspace-write", "acceptEdits", "acceptEdits", ""),
        ("workspace-write", "auto", "", PAST),
        ("read-only", "danger-full-access", "", "goes past it"),
        ("danger-full-access", "bypassPermissions", "bypassPermissions", ""),
        ("plan", "auto", "auto", ""), // DSH's own preset: no ceiling
    ] {
        let r = Arc::new(ClaudeModes::default());
        let h = harness_with(Limits::default_limits(), vec![("claude", r.clone())]);
        h.n.st.set_project_dsh_preset("demo", preset).unwrap();
        let req = StartSessionRequest {
            project_id: "demo".into(),
            agent: "claude".into(),
            mode: mode.into(),
            prompt: "say ok".into(),
            ..Default::default()
        };
        let got = h.s().start(&h.p, &req).await;
        if !refuse.is_empty() {
            let e = got.expect_err(refuse);
            assert!(e.code == ErrorCode::FailedPrecondition && msg(&e).contains(refuse), "{preset}/{mode}: {e:?}");
            assert_eq!(r.0.count(), 0, "{preset}/{mode}: started anyway");
            continue;
        }
        let id = got.unwrap().session_id;
        h.wait(&id, IDLE).await;
        let ceiling = if preset == "plan" { "" } else { preset };
        let sp = r.0.spec(0);
        assert_eq!((&*sp.mode, &*sp.ceiling), (want, ceiling), "{preset}/{mode}: the mode and ceiling passed");
        assert_eq!(h.s().get(&h.p, &id).unwrap().mode, want, "{preset}/{mode}: the session says");
        if preset == "workspace-write" {
            let e = h.s().set_mode(&h.p, &id, "auto").await.expect_err("changed past the project's preset");
            assert!(e.code == ErrorCode::FailedPrecondition && msg(&e).contains("goes past it"), "{e:?}");
        }
    }
}

/// 工单 #297 #2: a session's metadata changed from several threads at once
/// (receipts delivered one by one) is stored as it ends up, every change in
/// it: no older copy stored after a newer one.
/// TestSessionMetaConcurrentEdits.
#[tokio::test]
async fn session_meta_concurrent_edits() {
    let h = harness(Limits::default());
    let id = h.start("say hi").await;
    h.wait(&id, IDLE).await;
    // The turn's own receipt is noted after the session goes idle.
    wait_for("the turn's own receipt", || h.s().load_session_meta(&id).receipt.is_some()).await;
    const N: usize = 40;
    let handled = State::STATE_HANDLED;
    for round in 0..5 {
        let to = |i| ReceiptTo {
            inbox: format!("c_{i}"),
            state: State::STATE_WAITING as i32,
            message_id: format!("msg_{round}_{i}"),
            ..Default::default()
        };
        let r = ReceiptMeta {
            turn: round + 1,
            kind: "turn_done".into(),
            to: (0..N).map(to).collect(),
            ..Default::default()
        };
        h.s().note_receipt(&id, Some(&r));
        std::thread::scope(|t| {
            for i in 0..N {
                let (h, id) = (&h, &id);
                t.spawn(move || h.s().receipt_delivered(id, &format!("msg_{round}_{i}"), handled, "", "", ""));
                // Read meanwhile, as the apps do.
                t.spawn(move || h.s().get(&h.p, id).unwrap());
            }
        });
        let r = h.s().load_session_meta(&id).receipt.expect("the stored receipt");
        assert_eq!(r.to.len(), N, "round {round}");
        for to in &r.to {
            assert_eq!(to.state, handled as i32, "round {round}: {}, an older copy over a newer one", to.inbox);
        }
    }
}

/// An in-place session works in the directory itself, like the agent run
/// there by hand: no worktree, no snapshot, no diff of its own.
/// TestInPlaceSessionWorksInTheDirectory.
#[tokio::test]
async fn in_place_session_works_in_the_directory() {
    let h = harness(Limits::default_limits());
    let t = tempfile::tempdir().unwrap();
    let dir = t.path().to_str().unwrap();
    std::fs::write(t.path().join("readme.md"), "mine\n").unwrap();
    h.in_place_project("notes", dir);

    let req = StartSessionRequest {
        project_id: "notes".into(),
        agent: "fake".into(),
        prompt: "say x".into(),
        base_ref: "HEAD".into(),
        ..Default::default()
    };
    let e = h.s().start(&h.p, &req).await.expect_err("a base ref for an in-place project");
    assert_eq!(e.code, ErrorCode::InvalidArgument, "{e:?}");
    let id = h.start_in("notes", "write todo.txt buy milk\nsay done").await;
    let sess = h.wait(&id, IDLE).await;
    file_is(dir, "todo.txt", "buy milk\n");
    assert!(
        sess.workspace == Workspace::WORKSPACE_IN_PLACE && sess.branch.is_empty() && !h.s().ws().exists(&id),
        "{sess:?}"
    );
    assert_eq!(h.rec.spec(-1).work_dir, dir, "where the agent ran");
    let tc = h.last_turn(&id);
    assert!(tc.commit.is_empty() && tc.diff_stat.is_unset(), "an in-place turn has no snapshot: {tc:?}");
    let diff = GetDiffRequest { session_id: id.clone(), ..Default::default() };
    let e = h.s().diff(&h.p, &diff).await.expect_err("a diff");
    assert!(e.code == ErrorCode::FailedPrecondition && msg(&e).contains("works in place"), "{e:?}");

    // A fresh provider session is told to look at the directory.
    h.send(&id, "overflow").await;
    h.wait(&id, IDLE).await;
    h.send(&id, "say again").await;
    h.wait(&id, IDLE).await;
    let p = h.rec.spec(-1).prompt;
    assert!(p.contains("still in this directory") && !p.contains("worktree"), "continuity notice: {p:?}");

    // Archiving frees a worktree but never touches an in-place directory
    // (a worktree session archived alongside shows the cleanup ran).
    let wt = h.start("say w").await;
    h.wait(&wt, IDLE).await;
    for s in [&id, &wt] {
        h.s().archive(&h.p, s).await.unwrap();
    }
    assert!(!h.s().ws().exists(&wt), "the worktree session was not cleaned up");
    for f in ["readme.md", "todo.txt"] {
        assert!(t.path().join(f).exists(), "archiving removed {f}");
    }
    // Unarchived, it works in the same directory again.
    h.s().unarchive(&h.p, &id).await.unwrap();
    h.send(&id, "write later.txt after\nsay done").await;
    h.wait(&id, IDLE).await;
    file_is(dir, "later.txt", "after\n");
}

/// In a git repository worked in place Aide makes no branch and no commit:
/// the changes are left in the owner's working tree.
/// TestInPlaceGitRepoGetsNoAideCommits.
#[tokio::test]
async fn in_place_git_repo_gets_no_aide_commits() {
    let h = harness(Limits::default_limits());
    let (_t, repo) = test_repo(&[]);
    let before = git_in(&repo, &["rev-parse", "HEAD"]);
    h.in_place_project("app", &repo);
    let id = h.start_in("app", "write feature.txt new\nsay done").await;
    h.wait(&id, IDLE).await;
    assert_eq!(git_in(&repo, &["rev-parse", "HEAD"]), before, "HEAD moved");
    assert_eq!(git_in(&repo, &["branch", "--list", "aide/*"]), "", "branches");
    let st = git_in(&repo, &["status", "--porcelain"]);
    assert!(st.contains("?? feature.txt"), "status: {st:?}");
}

/// Adding a project picks its mode: a worktree for a git repository root,
/// in place for any other directory; a worktree needs git.
/// TestProjectWorkspaceMode.
#[test]
fn project_workspace_mode() {
    let (_t, repo) = test_repo(&[]);
    let t = tempfile::tempdir().unwrap();
    let plain = t.path().to_str().unwrap();
    let missing = format!("{plain}/missing");
    let sub = format!("{repo}/docs");
    std::fs::create_dir(&sub).unwrap();
    const ANY: Workspace = Workspace::WORKSPACE_UNSPECIFIED;
    const TREE: Workspace = Workspace::WORKSPACE_WORKTREE;
    const PLACE: Workspace = Workspace::WORKSPACE_IN_PLACE;
    for (mode, path, want) in [
        (ANY, &*repo, Ok(TREE)),
        (ANY, plain, Ok(PLACE)),
        (ANY, &sub, Ok(PLACE)),
        (PLACE, &repo, Ok(PLACE)),
        (TREE, plain, Err("not a git repository")),
        (ANY, &missing, Err("does not exist")),
    ] {
        let got = crate::services_m11::project_workspace(mode.into(), path).map(|(w, _)| w);
        match (&got, want) {
            (Ok(g), Ok(w)) => assert_eq!(*g, w, "{mode:?} {path}"),
            (Err(e), Err(w)) => assert!(e.contains(w), "{mode:?} {path}: {e}"),
            _ => panic!("{mode:?} {path}: got {got:?}, want {want:?}"),
        }
    }
}

/// 工单 #182: a message that is a plugin command (which Claude Code's ACP
/// server runs itself, outside Aide's gate) goes through and is audited
/// with who sent it; others are not. TestPluginCommandAudited.
#[tokio::test]
async fn plugin_command_audited() {
    let h = harness(Limits::default_limits());
    h.audit_on();
    let id = h.start("/plugin install demo@market").await;
    h.wait(&id, IDLE).await;
    h.send(&id, "say ordinary").await;
    h.wait(&id, IDLE).await;
    let a = h.audit_of("agent.plugin");
    assert!(
        a.len() == 1 && a[0]["action"] == "/plugin install demo@market" && a[0]["subject"] == h.p.id(),
        "the plugin records: {a:?}"
    );
}

/// The owner reads the pull request of a session's branch, kept a while
/// unless asked afresh; the client that started it does not; a project not
/// on GitHub says so. TestSessionPullRequest.
#[tokio::test]
async fn session_pull_request() {
    let f = FakeGh::new();
    *GH_FOR_TEST.lock().unwrap() = Some(f.path());
    let h = harness(Limits::default());
    let id = h.start("write x.txt x\nsay done").await;
    h.wait(&id, IDLE).await;
    let owner = Principal::owner();
    let req = GetSessionPullRequestRequest { session_id: id.clone(), ..Default::default() };
    let e = h.s().pull_request(&h.p, &req).await.expect_err("the client that started it");
    assert_eq!(e.code, ErrorCode::PermissionDenied, "{e:?}");
    let e = h.s().pull_request(&owner, &req).await.expect_err("without a remote");
    assert!(e.code == ErrorCode::FailedPrecondition && msg(&e).contains("no remote origin"), "{e:?}");
    let repo = h.project_path("demo");
    git_in(&repo, &["remote", "add", "origin", "https://gitlab.com/acme/widget.git"]);
    let e = h.s().pull_request(&owner, &req).await.expect_err("not on GitHub");
    assert!(e.code == ErrorCode::FailedPrecondition && msg(&e).contains("not on GitHub"), "{e:?}");
    git_in(&repo, &["remote", "set-url", "origin", "git@github.com:acme/widget.git"]);
    f.put("view.json", PR_VIEW);
    f.put("lines.json", "[]");
    f.put("reviews.json", "[]");
    let res = h.s().pull_request(&owner, &req).await.unwrap();
    assert!(res.number == 42 && res.branch == format!("aide/{id}") && res.checks.len() == 6, "{res:?}");
    // Its own: other tests' receipts ask this gh meanwhile.
    let asked = || f.log().matches(&format!("pr view aide/{id}")).count();
    let before = asked();
    h.s().pull_request(&owner, &req).await.unwrap();
    assert_eq!(asked(), before, "not kept:\n{}", f.log());
    let fresh = GetSessionPullRequestRequest { fresh: true, ..req };
    h.s().pull_request(&owner, &fresh).await.unwrap();
    assert_eq!(asked(), before + 1, "fresh not asked again:\n{}", f.log());
    *GH_FOR_TEST.lock().unwrap() = None;
}

/// `fakeGitHub`: github.com served from local bare repositories, as git's
/// own url.<base>.insteadOf does for anyone: owner/name is
/// <dir>/owner/name.git. One test at a time has it.
struct FakeGitHub {
    dir: tempfile::TempDir,
    _one: tokio::sync::MutexGuard<'static, ()>,
}

async fn fake_github() -> FakeGitHub {
    static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _one = ONE.lock().await;
    let dir = tempfile::tempdir().unwrap();
    *crate::workspace::GIT_ENV_FOR_TEST.lock().unwrap() = vec![
        "GIT_CONFIG_COUNT=1".into(),
        format!("GIT_CONFIG_KEY_0=url.file://{}/.insteadOf", dir.path().display()),
        "GIT_CONFIG_VALUE_0=https://github.com/".into(),
    ];
    FakeGitHub { dir, _one }
}

impl Drop for FakeGitHub {
    fn drop(&mut self) {
        crate::workspace::GIT_ENV_FOR_TEST.lock().unwrap().clear();
    }
}

impl FakeGitHub {
    /// `githubRepoAt`: makes owner/name: a main branch and a feature
    /// branch, each with a file of its own; a clone to push from.
    fn repo(&self, owner: &str, name: &str) -> (String, String) {
        let bare = format!("{}/{owner}/{name}.git", self.dir.path().display());
        git_in("/", &["init", "-q", "--bare", "-b", "main", &bare]);
        let work = test_repo_at(&self.dir.path().join("work"), &[]);
        git_in(&work, &["branch", "-M", "main"]);
        git_in(&work, &["remote", "add", "origin", &bare]);
        git_in(&work, &["push", "-q", "origin", "main"]);
        git_in(&work, &["checkout", "-q", "-b", "feature"]);
        commit_in(&work, "feature.txt", "feature\n");
        git_in(&work, &["push", "-q", "origin", "feature"]);
        git_in(&work, &["checkout", "-q", "main"]);
        (bare, work)
    }
}

/// A session in a GitHub repository nobody registered: the machine clones it
/// with its own git login, keeps the clone as a project, fetches it again
/// for the next session, and pushes a session's branch only when asked.
/// TestRepoSession.
#[tokio::test]
async fn repo_session() {
    let gh = fake_github().await;
    let h = harness(Limits::default());
    let (bare, work) = gh.repo("acme", "widget");
    let start = async |p: &Principal, repo: &str, project: &str, base_ref: &str, prompt: &str| {
        let req = StartSessionRequest {
            repo: repo.into(),
            project_id: project.into(),
            base_ref: base_ref.into(),
            agent: "fake".into(),
            prompt: prompt.into(),
            ..Default::default()
        };
        h.s().start(p, &req).await
    };

    let s = start(&h.p, "acme/widget", "", "", "write made.txt by the session\nsay done").await.unwrap();
    assert_eq!((&*s.project_id, &*s.repo, &*s.repo_branch), ("github.acme.widget", "acme/widget", "main"));
    let id = s.session_id;
    h.wait(&id, IDLE).await;
    let clone = h.n.cfg.data_dir.join("repos/github.com/acme/widget").to_string_lossy().into_owned();
    let proj = h.n.st.project("github.acme.widget").unwrap().expect("the clone's project");
    assert!(proj.path == clone && !proj.in_place(), "the clone's project: {proj:?}");
    let wt = h.s().ws_path(&id);
    assert!(Path::new(&wt).join("made.txt").exists(), "the session's work");
    assert!(!Path::new(&wt).join("feature.txt").exists(), "the worktree is not on main");
    let clones_main = || git_in(&clone, &["rev-parse", "refs/remotes/origin/main"]);
    assert_eq!(clones_main(), git_in(&work, &["rev-parse", "main"]), "the clone's main");
    // Nothing went up by itself.
    assert_eq!(git_in(&bare, &["branch", "--list", "aide/*"]), "", "pushed unasked");

    // GitHub moves on; the next session, on a branch, fetches the clone.
    commit_in(&work, "later.txt", "later\n");
    git_in(&work, &["push", "-q", "origin", "main"]);
    let s2 = start(&h.p, "https://github.com/acme/widget.git", "", "feature", "say on feature").await.unwrap();
    assert_eq!((&*s2.project_id, &*s2.repo_branch), ("github.acme.widget", "feature"));
    h.wait(&s2.session_id, IDLE).await;
    assert!(Path::new(&h.s().ws_path(&s2.session_id)).join("feature.txt").exists(), "the worktree is not on feature");
    assert_eq!(clones_main(), git_in(&work, &["rev-parse", "main"]), "the clone was not fetched again");

    // What the machine can't reach fails at once: no session, no project.
    let live = || h.s().mu.lock().unwrap().len();
    let before = live();
    const FAILED: ErrorCode = ErrorCode::FailedPrecondition;
    const INVALID: ErrorCode = ErrorCode::InvalidArgument;
    for (repo, project, base, code, say) in [
        ("acme/missing", "", "", FAILED, "cannot reach GitHub repository acme/missing"),
        ("acme/widget", "", "nope", ErrorCode::NotFound, r#"no branch "nope""#),
        ("acme/widget", "", "-x", INVALID, "not a branch name"),
        ("acme/widget", "demo", "", INVALID, "not both"),
        ("https://gitlab.com/acme/widget", "", "", INVALID, "not a GitHub repository"),
    ] {
        let e = start(&h.p, repo, project, base, "x").await.expect_err(say);
        assert!(e.code == code && msg(&e).contains(say), "{repo} {project} {base}: {e:?}");
    }
    assert!(h.n.st.project("github.acme.missing").unwrap().is_none(), "a failed start left a project");
    assert_eq!(live(), before, "a failed start left a session");
    // A grant for some projects only does not reach GitHub.
    let scoped = with_grant(agent_of("c_scoped", "", "", ""), |g| {
        g.project_ids = vec!["demo".into()];
        g.task_visibility = Default::default();
    });
    let e = start(&scoped, "acme/widget", "", "", "x").await.expect_err("a scoped grant");
    assert_eq!(e.code, ErrorCode::PermissionDenied, "{e:?}");

    // Pushed when asked: by its client or the owner, nobody else.
    h.s().push(&scoped, &id).await.expect_err("another client pushed");
    let res = h.s().push(&h.p, &id).await.unwrap();
    let branch = format!("aide/{id}");
    assert_eq!(res.branch, branch);
    assert_eq!(res.pull_request_url, format!("https://github.com/acme/widget/compare/main...{branch}?expand=1"));
    assert_eq!(git_out(&bare, &["show", &format!("{branch}:made.txt")]), "by the session\n", "the pushed branch");
    h.s().push(&Principal::owner(), &s2.session_id).await.expect("the owner's push");
}

/// A clone that fails leaves nothing half made, for the next start to trip
/// on. TestSyncCloneFails.
#[tokio::test]
async fn sync_clone_fails() {
    let _gh = fake_github().await;
    let t = tempfile::tempdir().unwrap();
    let dir = t.path().join("repos/acme/gone");
    let ws = crate::workspace::Workspace::new(&t.path().join("worktrees").to_string_lossy());
    let url = crate::repo::github_url("acme", "gone");
    let r = ws.sync_clone(&Ctx::none(), &url, &dir.to_string_lossy()).await;
    assert!(r.is_err(), "cloned a repository that is not there");
    let left: Vec<_> = std::fs::read_dir(dir.parent().unwrap()).unwrap().flatten().collect();
    assert!(left.is_empty(), "left {left:?}");
}

/// A project the owner made can push its sessions too, to its own origin.
/// TestPushProjectSession.
#[tokio::test]
async fn push_project_session() {
    let h = harness(Limits::default());
    let id = h.start("write x.txt x\nsay done").await;
    h.wait(&id, IDLE).await;
    let e = h.s().push(&h.p, &id).await.expect_err("without a remote");
    assert!(e.code == ErrorCode::FailedPrecondition && msg(&e).contains("no remote origin"), "{e:?}");
    let t = tempfile::tempdir().unwrap();
    let bare = t.path().join("origin.git").to_string_lossy().into_owned();
    git_in("/", &["init", "-q", "--bare", &bare]);
    git_in(&h.project_path("demo"), &["remote", "add", "origin", &bare]);
    let res = h.s().push(&h.p, &id).await.unwrap();
    assert_eq!(res.pull_request_url, "", "{res:?}");
    assert_eq!(git_out(&bare, &["show", &format!("aide/{id}:x.txt")]), "x\n", "the pushed branch");
}
