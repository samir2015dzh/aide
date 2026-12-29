//! What sessions run with (defaults_test.go, projectname_test.go): the
//! machine's defaults, the models, efforts and modes an agent has, and what
//! an ACP agent offers in its sessions.

use aide_identity::pb::__buffa::oneof::admin_command::Command;
use aide_identity::pb::{AdminCommand, AgentDefaults, AgentSpeed, SetProjectPermission};
use aide_proto::aide::machine::v1::AgentStatus;
use aide_provider::{Event, EventKind, Info, Mode, Model, Offers, Provider, Settings, StartSpec, Started};

use super::*;
use crate::store::SessionRow;

/// The fake agent, its starts kept, whose check finds what found adds and
/// whose new sessions tell what they offer.
#[derive(Default)]
struct Told {
    rec: Recorder,
    found: Option<fn(&mut Info)>,
    offers: StdMutex<Option<Offers>>,
}

#[async_trait::async_trait]
impl Provider for Told {
    fn name(&self) -> String {
        "fake".into()
    }
    async fn discover(&self, c: aide_provider::Check) -> Info {
        let mut i = self.rec.discover(c).await;
        if let Some(f) = self.found {
            f(&mut i);
        }
        i
    }
    async fn start(&self, spec: StartSpec) -> std::result::Result<Started, aide_provider::Error> {
        let mut s = self.rec.start(spec.clone()).await?;
        let offers = self.offers.lock().unwrap().clone();
        if spec.resume_ref.is_empty() && offers.is_some() {
            let (tx, rx) = aide_provider::event_channel();
            let mut events = std::mem::replace(&mut s.events, rx);
            tokio::spawn(async move {
                let first = Event { kind: EventKind::Ref, r#ref: spec.new_ref, offers, ..Default::default() };
                let _ = tx.send(first).await;
                while let Some(e) = events.recv().await {
                    if tx.send(e).await.is_err() {
                        return;
                    }
                }
            });
        }
        Ok(s)
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

fn model(id: &str, name: &str, efforts: Option<&[&str]>) -> Model {
    let efforts = efforts.map(|e| e.iter().map(|s| s.to_string()).collect());
    Model { id: id.into(), name: name.into(), efforts, ..Default::default() }
}

fn mode(id: &str, name: &str) -> Mode {
    Mode { id: id.into(), name: name.into() }
}

impl Harness {
    /// A session of agent's in project demo, once its turn ended.
    async fn run_with(&self, agent: &str, model: &str, effort: &str, mode: &str) -> Result<String> {
        let req = StartSessionRequest {
            project_id: "demo".into(),
            agent: agent.into(),
            prompt: "say one".into(),
            model: model.into(),
            effort: effort.into(),
            mode: mode.into(),
            ..Default::default()
        };
        let id = self.s().start(&self.p, &req).await?.session_id;
        self.wait(&id, IDLE).await;
        Ok(id)
    }

    async fn set_defaults(&self, d: AgentDefaults) -> Result<String> {
        let c = Command::SetAgentDefaults(Box::new(d));
        self.n.exec_admin(&AdminCommand { command: Some(c), ..Default::default() }).await
    }

    fn listed(&self, agent: &str) -> AgentStatus {
        self.n.status().agents.into_iter().find(|a| a.name == agent).unwrap_or_else(|| panic!("no {agent}"))
    }
}

/// TestAgentDefaults: a Codex session started without a model runs with the
/// machine's defaults; one naming a model keeps it, with the default effort
/// and speed; a session's process started again keeps what the session
/// started with, whatever the defaults are by then.
#[tokio::test]
async fn sessions_run_with_the_defaults() {
    let codex = Arc::new(Recorder::default());
    let h = harness_with(Limits::default_limits(), vec![("codex", codex.clone())]);
    let ran = |i: isize| {
        let s = codex.spec(i);
        (s.model, s.effort, s.speed)
    };
    let with = |model: &str, effort: &str, speed: AgentSpeed| (model.to_string(), effort.to_string(), speed.into());
    let std = AgentSpeed::AGENT_SPEED_STANDARD;
    h.run_with("codex", "", "", "").await.unwrap();
    assert_eq!(ran(0), with("", "", AgentSpeed::AGENT_SPEED_UNSPECIFIED), "the agent's own configuration");

    let d = AgentDefaults {
        agent: "codex".into(),
        model: "gpt-big".into(),
        effort: "low".into(),
        speed: std.into(),
        ..Default::default()
    };
    h.set_defaults(d).await.unwrap();
    assert_eq!(h.listed("codex").defaults.model, "gpt-big");
    let id = h.run_with("codex", "", "", "").await.unwrap();
    assert_eq!(ran(1), with("gpt-big", "low", std));
    h.run_with("codex", "gpt-other", "", "").await.unwrap();
    assert_eq!(ran(2), with("gpt-other", "low", std));

    h.set_defaults(AgentDefaults { agent: "codex".into(), ..Default::default() }).await.unwrap();
    h.stop_process(&id).await;
    h.send(&id, "again").await;
    h.wait(&id, IDLE).await;
    assert!(!codex.spec(-1).resume_ref.is_empty(), "not resumed");
    assert_eq!(ran(-1), with("gpt-big", "low", std), "started again");
}

/// TestSessionModel: a session shows the model the agent reported over the
/// one Aide passed it (an alias), and the effort Aide passed over the
/// agent's own; both are kept across a restart.
#[tokio::test]
async fn session_shows_its_model() {
    let h = harness(Limits::default_limits());
    for (i, (row, want)) in [
        (("big", "high", "vendor-big-5", ""), ("vendor-big-5", "high")),
        (("", "", "gpt-big", "xhigh"), ("gpt-big", "xhigh")),
        (("", "low", "gpt-big", "xhigh"), ("gpt-big", "low")),
        (("small", "", "", ""), ("small", "")), // not started yet
        (("", "", "", ""), ("", "")),
    ]
    .into_iter()
    .enumerate()
    {
        let r = SessionRow {
            id: format!("s{i}"),
            model: row.0.into(),
            effort: row.1.into(),
            agent_model: row.2.into(),
            agent_effort: row.3.into(),
            ..Default::default()
        };
        h.n.st.with_db(|db| crate::store::put_session(db, &r)).unwrap();
        let got = h.s().to_proto(&h.n.st.session(&r.id).unwrap().unwrap());
        assert_eq!((&*got.model, &*got.effort), want, "{row:?}");
    }
}

/// TestModelAndEffort: a session naming a model the agent does not list, or
/// an effort its model does not take, is refused before it starts, with the
/// ones there are; listed ones start. Without a model, any listed model's
/// effort is taken. An agent that lists none takes any model and no effort.
#[tokio::test]
async fn model_and_effort() {
    let codex = Arc::new(Told {
        found: Some(|i| {
            i.models = vec![
                model("gpt-big", "", Some(&["low", "high", "xhigh"])),
                model("gpt-small", "", Some(&["low", "high"])),
            ];
            i.all_models = true;
        }),
        ..Default::default()
    });
    let h = harness_with(Limits::default_limits(), vec![("codex", codex.clone())]);
    for (agent, model, effort, refusal) in [
        ("codex", "aurora", "", r#"codex on this machine has no model "aurora" (one of: gpt-big, gpt-small)"#),
        (
            "codex",
            "gpt-small",
            "xhigh",
            r#"codex's model gpt-small has no reasoning effort "xhigh" (one of: low, high)"#,
        ),
        ("codex", "", "max", r#"codex has no reasoning effort "max" (one of: low, high, xhigh)"#),
        ("fake", "", "high", "fake on this machine takes no reasoning effort"),
    ] {
        let e = h.run_with(agent, model, effort, "").await.expect_err(refusal);
        assert!(e.code == ErrorCode::InvalidArgument && crate::text(&e).contains(refusal), "{e:?}");
    }
    assert!(h.s().all_live().is_empty(), "a session was made for a refused model or effort");
    for (agent, model, effort) in [("codex", "gpt-small", "high"), ("codex", "", "xhigh"), ("fake", "aurora", "")] {
        h.run_with(agent, model, effort, "").await.unwrap();
    }
    assert_eq!((&*codex.rec.spec(0).effort, &*codex.rec.spec(1).effort), ("high", "xhigh"));
}

/// TestACPOffers: an ACP agent tells what it offers (models, their
/// reasoning efforts, modes) only in a session: its first new session here
/// shows them in the machine's status, kept across restarts, with the
/// efforts of each model it ever ran; then sessions and defaults can name
/// its modes, and one it does not offer is refused before a session starts.
#[tokio::test]
async fn acp_offers() {
    let (a, b) = (r#"["p","a"]"#, r#"["p","b"]"#);
    let acp = Arc::new(Told::default());
    let offer = |a_efforts: Option<&[&str]>, b_efforts: Option<&[&str]>| {
        *acp.offers.lock().unwrap() = Some(Offers {
            models: vec![model(a, "A (p)", a_efforts), model(b, "B (p)", b_efforts)],
            modes: vec![mode("ask", "Ask"), mode("code", "Code")],
            own: Settings { model: a.into(), mode: "ask".into(), ..Default::default() },
        });
    };
    offer(Some(&["low"]), None);
    let h = harness_with(Limits::default_limits(), vec![("kimi", acp.clone())]);
    let e = h.run_with("kimi", "", "", "code").await.expect_err("a mode before any session");
    assert!(crate::text(&e).contains("kimi on this machine offers no session modes"), "{e:?}");
    let code = || AgentDefaults { agent: "kimi".into(), mode: "code".into(), ..Default::default() };
    h.set_defaults(code()).await.expect_err("a default mode before any session");
    h.run_with("kimi", "", "", "").await.unwrap();
    offer(None, Some(&["high"]));
    h.run_with("kimi", b, "high", "").await.unwrap();
    let st = h.listed("kimi");
    assert!(
        st.models.len() == 2
            && st.models[0].efforts == ["low"]
            && st.models[1].efforts == ["high"]
            && st.models[1].name == "B (p)",
        "models: {:?}",
        st.models
    );
    assert!(st.modes.len() == 2 && st.modes[1].id == "code" && st.modes[1].name == "Code", "{:?}", st.modes);
    assert_eq!((&*st.own.mode, &*st.own.model), ("ask", a));
    let e = h.run_with("kimi", "", "", "yolo").await.expect_err("a mode it does not offer");
    assert!(crate::text(&e).contains(r#"kimi on this machine has no mode "yolo" (one of: ask, code)"#), "{e:?}");
    h.run_with("kimi", "", "", "code").await.unwrap();
    assert_eq!(acp.rec.spec(-1).mode, "code");
    h.set_defaults(AgentDefaults { model: b.into(), effort: "high".into(), ..code() }).await.unwrap();
    assert_eq!(h.listed("kimi").defaults.mode, "code");
    h.run_with("kimi", "", "", "").await.unwrap();
    let s = acp.rec.spec(-1);
    assert_eq!((&*s.model, &*s.effort, &*s.mode), (b, "high", "code"), "with the defaults");
    h.n.mu.lock().unwrap().offers.clear();
    h.n.load_defaults(); // as when aided starts again
    let o = h.n.mu.lock().unwrap().offers["kimi"].clone();
    assert!(
        o.models.len() == 2 && o.models[0].efforts == Some(vec!["low".into()]) && o.modes.len() == 2,
        "stored: {o:?}"
    );
}

/// `presets`: an ACP agent that tells its modes without a session (DSH's
/// permission presets), its models only in one, with own its mode there.
fn presets(own: &str) -> Arc<Told> {
    let modes = || vec![mode("read-only", "read-only"), mode("workspace-write", "workspace-write")];
    let a = r#"["p","a"]"#;
    let offers = Offers {
        models: vec![model(a, "A (p)", None)],
        modes: modes(),
        own: Settings { model: a.into(), mode: own.into(), ..Default::default() },
    };
    Arc::new(Told {
        found: Some(|i| {
            i.modes = vec![mode("read-only", "read-only"), mode("workspace-write", "workspace-write")];
            i.own.mode = "workspace-write".into();
        }),
        offers: StdMutex::new(Some(offers)),
        ..Default::default()
    })
}

/// TestModesBeforeASession: an agent's modes it tells without a session can
/// be named before its first; once a session offered its models, the
/// machine shows both.
#[tokio::test]
async fn modes_before_a_session() {
    let dsh = presets("");
    let h = harness_with(Limits::default_limits(), vec![("deepseek", dsh.clone())]);
    crate::wait_checked(h.n.check_agents(false, crate::AGENTS_ONCE)).await;
    let st = h.listed("deepseek");
    assert!(st.modes.len() == 2 && st.models.is_empty() && st.own.mode == "workspace-write", "before: {st:?}");
    h.run_with("deepseek", "", "", "read-only").await.unwrap();
    assert_eq!(dsh.rec.spec(-1).mode, "read-only");
    // Checked again.
    let found = dsh.discover(aide_provider::Check::default()).await;
    let i = crate::defaults::with_offers(&h.n.mu.lock().unwrap(), "deepseek", found);
    let a = r#"["p","a"]"#;
    assert!(
        i.modes.len() == 2
            && i.models.len() == 1
            && i.own.model == a
            && i.own.mode == "workspace-write"
            && i.some_efforts,
        "after a session: {i:?}"
    );
    crate::wait_checked(h.n.check_agents(false, crate::AGENTS_ONCE)).await;
    let st = h.listed("deepseek");
    assert!(st.modes.len() == 2 && st.models.len() == 1 && st.own.model == a, "after a session: {st:?}");
}

/// TestProjectDSHPreset (工单 #89): a project's DSH permission preset is
/// what its DSH sessions start with when none is chosen for the session;
/// one chosen goes; another agent's session is not touched; a preset DSH
/// does not offer is refused; empty is DSH's own again, named to it (工单
/// #280).
#[tokio::test]
async fn project_dsh_preset() {
    let dsh = presets("workspace-write");
    let h = harness_with(Limits::default_limits(), vec![("deepseek", dsh.clone())]);
    crate::wait_checked(h.n.check_agents(false, crate::AGENTS_ONCE)).await;
    let set = async |preset: &str| {
        let c = SetProjectPermission { project_id: "demo".into(), dsh_preset: preset.into(), ..Default::default() };
        let c = Command::SetProjectPermission(Box::new(c));
        h.n.exec_admin(&AdminCommand { command: Some(c), ..Default::default() }).await
    };
    let ran_in = async |chosen: &str| {
        h.run_with("deepseek", "", "", chosen).await.unwrap();
        dsh.rec.spec(-1).mode
    };
    set("danger-full-access").await.expect_err("a preset DSH does not offer");
    set("read-only").await.unwrap();
    assert_eq!(h.n.st.project("demo").unwrap().unwrap().dsh_preset, "read-only");
    assert_eq!(ran_in("").await, "read-only", "the project's preset");
    assert_eq!(ran_in("workspace-write").await, "workspace-write", "one chosen for the session");
    h.run_with("fake", "", "", "").await.unwrap();
    assert_eq!(h.rec.spec(-1).mode, "", "another agent");
    set("").await.unwrap();
    assert_eq!(ran_in("").await, "workspace-write", "DSH's own again");
}
