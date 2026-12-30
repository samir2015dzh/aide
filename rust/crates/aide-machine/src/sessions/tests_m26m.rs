//! M2.6's machine side, its tests: pausedagents_test.go,
//! hiddenagents_test.go, agentcategory_test.go and agentclient_test.go's
//! say. A child of M1.6's tests, whose harness it uses.

use aide_identity::pb::__buffa::oneof::admin_command::Command;
use aide_identity::pb::{AdminCommand, SetAgentCategory, SetAgentClientName, SetAgentHidden, SetAgentPaused};
use aide_proto::aide::machine::v1::AgentStatus;

use super::*;
use crate::agentsettings::{HiddenAgent, shows_again};

fn status_of(n: &Arc<Machine>, agent: &str) -> AgentStatus {
    n.status().agents.into_iter().find(|a| a.name == agent).unwrap_or_else(|| panic!("{agent} not listed"))
}

async fn exec(n: &Machine, c: Command) -> crate::Result<String> {
    n.exec_admin(&AdminCommand { command: Some(c), ..Default::default() }).await
}

fn ts<P: buffa::message_field::ProtoBox<buffa_types::google::protobuf::Timestamp>>(
    t: SystemTime,
) -> buffa::MessageField<buffa_types::google::protobuf::Timestamp, P> {
    buffa::MessageField::some(crate::checks::timestamp(t))
}

/// TestPauseAgent: the owner pauses an agent on the machine: its status
/// says so, no new session starts with it (and the refusal says why),
/// while a session under way goes on taking messages; the pause outlives a
/// restart; resumed, new sessions start at once. Paused until a time, it
/// resumes by itself then and the status keeps when. A time already past,
/// or an agent the machine doesn't know, is refused.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pause_agent() {
    let h = harness(Limits::default_limits());
    let n = &h.n;
    let set = |paused: bool, resume_at: Option<SystemTime>, agent: &str| {
        let c = SetAgentPaused {
            agent: agent.into(),
            paused,
            resume_at: resume_at.map(ts).unwrap_or_default(),
            ..Default::default()
        };
        exec(n, Command::SetAgentPaused(Box::new(c)))
    };
    let start_err = || async {
        let req = StartSessionRequest {
            project_id: "demo".into(),
            agent: "fake".into(),
            prompt: "hello".into(),
            ..Default::default()
        };
        match h.s().start(&h.p, &req).await {
            Ok(sess) => {
                // Its turn done before the test goes on.
                h.wait(&sess.session_id, IDLE).await;
                None
            }
            Err(e) => Some(e),
        }
    };

    let under = h.start("one under way").await;
    h.wait(&under, IDLE).await;

    set(true, None, "fake").await.unwrap();
    let p = status_of(n, "fake").pause;
    assert!(p.is_set() && p.since.is_set() && !p.resume_at.is_set(), "pause = {p:?}, want since and no resume_at");
    let e = start_err().await.expect("started while paused");
    assert_eq!(e.code, ErrorCode::FailedPrecondition, "start while paused: {e:?}");
    h.send(&under, "still here").await; // a session under way runs on
    h.wait(&under, IDLE).await;

    n.stop_resume_timers();
    n.load_agent_settings(); // a restart reads what was kept
    assert!(status_of(n, "fake").pause.is_set(), "resumed by a restart");

    set(false, None, "fake").await.unwrap();
    assert!(!status_of(n, "fake").pause.is_set(), "still paused once resumed");
    assert!(start_err().await.is_none(), "start once resumed");

    assert!(
        set(true, Some(SystemTime::now() - Duration::from_secs(60)), "fake").await.is_err(),
        "paused until a time already past"
    );
    let until = SystemTime::now() + Duration::from_millis(300);
    set(true, Some(until), "fake").await.unwrap();
    let p = status_of(n, "fake").pause;
    let at = crate::rooms::time_of(&p.resume_at);
    let off = at.duration_since(until).or_else(|e| Ok::<_, ()>(e.duration())).unwrap();
    assert!(off <= Duration::from_millis(1), "pause = {p:?}, want resume_at {until:?}");
    let e = start_err().await.expect("started while paused until a time");
    assert_eq!(e.code, ErrorCode::FailedPrecondition);
    let deadline = Instant::now() + Duration::from_secs(5);
    while status_of(n, "fake").pause.is_set() {
        assert!(Instant::now() < deadline, "not resumed by itself");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let a = status_of(n, "fake");
    assert!(
        a.auto_resumed_at.is_set() && crate::rooms::time_of(&a.auto_resumed_at) >= until - Duration::from_secs(1),
        "auto_resumed_at = {:?}, want about {until:?}",
        a.auto_resumed_at
    );
    assert!(start_err().await.is_none(), "start once resumed by itself");

    assert!(set(true, None, "no-such-agent").await.is_err(), "paused an agent the machine doesn't know");
}

/// The pause is kept as Go keeps it: since and resume_at in Go's JSON.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pause_kept_as_go_keeps_it() {
    let h = harness(Limits::default_limits());
    let n = &h.n;
    n.st.set(
        crate::agentsettings::K_PAUSED_AGENTS,
        br#"{"fake":{"since":"2026-01-02T03:04:05.123456789Z","resume_at":"2999-01-01T00:00:00Z"}}"#,
    )
    .unwrap();
    n.st.set(crate::agentsettings::K_AGENTS_RESUMED, br#"{"codex":"2026-01-01T00:00:00Z"}"#).unwrap();
    n.load_agent_settings();
    let (paused, until) = n.agent_paused("fake");
    assert!(paused && until.is_some(), "paused until a time Go wrote");
    n.set_agent_paused(&SetAgentPaused { agent: "fake".into(), paused: true, ..Default::default() }).unwrap();
    let b = n.st.get(crate::agentsettings::K_PAUSED_AGENTS).unwrap().unwrap();
    let s = String::from_utf8(b).unwrap();
    assert!(s.starts_with(r#"{"fake":{"since":""#) && !s.contains("resume_at"), "kept as {s}");
    let b = n.st.get(crate::agentsettings::K_AGENTS_RESUMED).unwrap().unwrap();
    assert_eq!(b, br#"{"codex":"2026-01-01T00:00:00Z"}"#);
}

/// TestShowsAgain: after the owner's rescan, a hidden agent shows again
/// only on live evidence that something changed.
#[test]
fn shows_again_cases() {
    let h = |b: &str, available: bool| HiddenAgent { binary: b.into(), available, at: SystemTime::UNIX_EPOCH };
    let i = |b: &str, available: bool, problem: Problem| Info {
        binary: b.into(),
        available,
        problem,
        ..Default::default()
    };
    let cases = [
        ("broken when hidden, runs now", h("/bin/copilot", false), i("/bin/copilot", true, Problem::None), true),
        ("ran when hidden, runs the same", h("/bin/codex", true), i("/bin/codex", true, Problem::None), false),
        ("ran when hidden, another program now", h("/old/codex", true), i("/new/codex", true, Problem::None), true),
        ("still broken", h("/bin/copilot", false), i("/bin/copilot", false, Problem::Failed), false),
        ("gone", h("/bin/copilot", false), i("", false, Problem::NotFound), false),
    ];
    for (name, h, i, want) in cases {
        assert_eq!(shows_again(&h, &i), want, "{name}");
    }
}

/// TestHideAgent: the owner hides an agent the machine lists: its status
/// says so, a routine look leaves it hidden, it stays hidden across a
/// restart, and it shows again when the owner shows it, or rescans and it
/// then runs where it did not. An agent the machine doesn't know can't be
/// hidden.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hide_agent() {
    let h = harness_with(Limits::default_limits(), vec![("codex", Arc::new(Recorder::default()))]);
    let n = &h.n;
    let set = |agent: &str, hidden: bool| {
        let c = SetAgentHidden { agent: agent.into(), hidden, ..Default::default() };
        exec(n, Command::SetAgentHidden(Box::new(c)))
    };
    let hidden = || status_of(n, "codex").hidden;
    let found = |i: Info| {
        n.mu.lock().unwrap().infos.insert("codex".into(), i);
    };

    // A launcher with no agent behind it, as the machine last found it.
    found(Info { name: "codex".into(), binary: "/bin/codex".into(), problem: Problem::Failed, ..Default::default() });
    assert!(!hidden(), "hidden before the owner hid it");
    set("codex", true).await.unwrap();
    assert!(hidden(), "not hidden once hidden");
    n.load_agent_settings(); // a restart reads what was kept
    assert!(hidden(), "shown again after a restart");
    n.rescan_hidden(); // the owner's rescan while it is still broken
    assert!(hidden(), "shown again by a rescan that found it still broken");
    // Installed for real: the rescan shows it again.
    found(Info {
        name: "codex".into(),
        available: true,
        binary: "/bin/codex".into(),
        version: "1.2.3".into(),
        ..Default::default()
    });
    n.rescan_hidden();
    assert!(!hidden(), "still hidden after a rescan found it running");

    // Hidden while it runs: a rescan that finds it running the same keeps it hidden; the owner shows it.
    set("codex", true).await.unwrap();
    n.rescan_hidden();
    assert!(hidden(), "shown again though nothing changed");
    set("codex", false).await.unwrap();
    assert!(!hidden(), "still hidden once shown");

    assert!(set("no-such-agent", true).await.is_err(), "hid an agent the machine doesn't know");
}

/// TestAgentCategory (工单 #93): the owner files a coding agent as a kind:
/// its status says so, a restart keeps it, clearing it goes back to told
/// from what it is; an unknown kind or an agent the machine doesn't know
/// is refused.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agent_category() {
    let h = harness(Limits::default_limits());
    let n = &h.n;
    let set = |agent: &str, category: &str| {
        let c = SetAgentCategory { agent: agent.into(), category: category.into(), ..Default::default() };
        exec(n, Command::SetAgentCategory(Box::new(c)))
    };
    let found = Info { name: "fake".into(), available: true, ..Default::default() };
    n.mu.lock().unwrap().infos.insert("fake".into(), found);
    let category = || status_of(n, "fake").category;
    assert_eq!(category(), "", "category before any say");
    assert_eq!(set("fake", "personal").await.unwrap(), "fake filed as personal");
    assert_eq!(category(), "personal");
    n.load_agent_settings(); // a restart reads what was kept
    assert_eq!(category(), "personal", "category after a restart");
    assert_eq!(set("fake", "").await.unwrap(), "fake filed as told from what it is");
    assert_eq!(category(), "", "category once cleared");
    assert!(set("fake", "robot").await.is_err(), "an unknown kind was taken");
    assert!(set("nobody", "local").await.is_err(), "an agent the machine doesn't know was filed");
}

/// What the owner says of Antigravity's client name (工单 #187): the owner has Aide give
/// Antigravity another name for itself: its status says it, a restart
/// keeps it, clearing it goes back to Aide's own; a name it does not take,
/// or an agent that takes none, is refused.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agent_client_name() {
    let agy = aide_provider::acp::Provider::new(
        aide_provider::acp::Agent { name: "antigravity".into(), command: "no-such-agy".into(), ..Default::default() },
        "/nonexistent",
    );
    let h = harness_with(Limits::default_limits(), vec![("antigravity", Arc::new(agy))]);
    let n = &h.n;
    let set = |agent: &str, name: &str| {
        let c = SetAgentClientName { agent: agent.into(), client_name: name.into(), ..Default::default() };
        exec(n, Command::SetAgentClientName(Box::new(c)))
    };
    // Listed as found (its program fails), once a check again after a
    // change of name is done.
    let client_name = || async {
        let deadline = Instant::now() + Duration::from_secs(10);
        while n.mu.lock().unwrap().pending.contains("antigravity") {
            assert!(Instant::now() < deadline, "its check again never ended");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let found = Info { name: "antigravity".into(), problem: Problem::Failed, ..Default::default() };
        n.mu.lock().unwrap().infos.insert("antigravity".into(), found);
        status_of(n, "antigravity").client_name
    };
    assert_eq!(client_name().await, "", "before any say");
    assert_eq!(set("antigravity", "t3-code").await.unwrap(), "antigravity is told Aide is t3-code");
    assert_eq!(client_name().await, "t3-code");
    n.load_agent_settings(); // a restart reads what was kept
    assert_eq!(client_name().await, "t3-code", "after a restart");
    assert_eq!(set("antigravity", "").await.unwrap(), "antigravity is told Aide is aide");
    assert_eq!(client_name().await, "", "once cleared");
    assert!(set("antigravity", "zed").await.is_err(), "a name it does not take was set");
    assert!(set("fake", "t3-code").await.is_err(), "an agent that takes no other name was given one");
}

/// TestSetProjectAutoAllow and TestSetProjectPermission's refusals: a
/// project's ACP auto-allow kept and cleared, an unknown project refused;
/// DSH's preset, which DSH does not offer, refused.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn project_auto_allow_and_permission() {
    let h = harness(Limits::default_limits());
    let n = &h.n;
    let set = |id: &str, scope: &str| {
        let c = aide_identity::pb::SetProjectAutoAllow {
            project_id: id.into(),
            acp_auto_allow: scope.into(),
            ..Default::default()
        };
        exec(n, Command::SetProjectAutoAllow(Box::new(c)))
    };
    assert_eq!(set("demo", "Session").await.unwrap(), "project demo: ACP auto-allow=session");
    assert_eq!(crate::sessionmeta::project_auto_allow(&n.st, "demo"), "session");
    assert_eq!(set("demo", "off").await.unwrap(), "project demo: ACP auto-allow=off");
    assert_eq!(crate::sessionmeta::project_auto_allow(&n.st, "demo"), "");
    let e = set("nowhere", "once").await.unwrap_err();
    assert_eq!(e.code, ErrorCode::NotFound);
    assert!(set("demo", "everything").await.is_err(), "an unknown scope was taken");

    let perm = |id: &str, preset: &str| {
        let c = aide_identity::pb::SetProjectPermission {
            project_id: id.into(),
            dsh_preset: preset.into(),
            ..Default::default()
        };
        exec(n, Command::SetProjectPermission(Box::new(c)))
    };
    assert_eq!(perm("demo", "").await.unwrap(), "project demo: DSH sessions start with DSH's own permission preset");
    assert!(perm("demo", "no-such-preset").await.is_err(), "a preset DSH does not offer was taken");
    assert_eq!(perm("nowhere", "").await.unwrap_err().code, ErrorCode::NotFound);
}

/// TestAgentClientName (工单 #187): Antigravity is told the name the owner
/// gave Aide, checked again with it at once; cleared, Aide's own again.
#[tokio::test]
async fn agent_client_name_is_told() {
    let state = tempfile::tempdir().unwrap();
    let names = state.path().join("client-names");
    let agent = aide_provider::acp::Agent {
        name: "antigravity".into(),
        command: "fakeacp".into(),
        args: vec!["acp".into()],
        env: vec![
            format!("FAKE_ACP_STATE={}", state.path().display()),
            format!("GEMINI_HOME={}/gemini", state.path().display()),
            format!("FAKE_ACP_CLIENT_LOG={}", names.display()),
        ],
        ..Default::default()
    };
    let mut agy = aide_provider::acp::Provider::new(agent, "");
    agy.binary = crate::customagents::tests::fake_acp();
    let h = harness_with(Limits::default_limits(), vec![("antigravity", Arc::new(agy))]);
    let n = &h.n;
    let set = |name: &str| {
        let c = SetAgentClientName { agent: "antigravity".into(), client_name: name.into(), ..Default::default() };
        exec(n, Command::SetAgentClientName(Box::new(c)))
    };
    // The last name it was told.
    let said = || {
        let log = std::fs::read_to_string(&names).unwrap_or_default();
        log.split_whitespace().last().unwrap_or_default().to_string()
    };
    let client_name = async || {
        crate::wait_checked(n.check_agents(false, Duration::ZERO)).await;
        status_of(n, "antigravity").client_name
    };
    assert_eq!((client_name().await, said()), (String::new(), "aide".to_string()), "before any say");
    set("t3-code").await.unwrap();
    wait_for("a check with the new name", || said() == "t3-code").await;
    assert_eq!((&*client_name().await, &*said()), ("t3-code", "t3-code"));
    set("").await.unwrap();
    wait_for("a check with Aide's own name", || said() == "aide").await;
    assert_eq!((&*client_name().await, &*said()), ("", "aide"), "once cleared");
}
