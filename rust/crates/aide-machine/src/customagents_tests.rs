//! customagents_test.go.

use std::path::Path;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use super::*;
use crate::machine::{Config, Providers};

/// `fakeACP`: the scripted ACP agent, built once for these tests.
pub(crate) fn fake_acp() -> String {
    static BIN: OnceLock<String> = OnceLock::new();
    BIN.get_or_init(|| {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        // Each test process builds its own and moves it into place.
        let dir = std::env::temp_dir().join("aide-fakeacp");
        std::fs::create_dir_all(&dir).expect("a folder for fakeacp");
        let built = dir.join(format!("fakeacp-{}{}", std::process::id(), std::env::consts::EXE_SUFFIX));
        let out = std::process::Command::new("go")
            .args(["build", "-o"])
            .arg(&built)
            .arg("./internal/provider/acp/fakeacp")
            .current_dir(&root)
            .output()
            .expect("run go build");
        assert!(out.status.success(), "build fakeacp: {}", String::from_utf8_lossy(&out.stderr));
        let bin = dir.join(format!("fakeacp{}", std::env::consts::EXE_SUFFIX));
        std::fs::rename(&built, &bin).expect("move fakeacp into place");
        bin.to_string_lossy().into_owned()
    })
    .clone()
}

pub(crate) fn open_with(dir: &Path, providers: Providers) -> Arc<Machine> {
    Machine::open_for_test(Config {
        data_dir: dir.to_path_buf(),
        log: Some(Arc::new(|_, _, _| {})),
        providers,
        ..Default::default()
    })
    .unwrap()
    .shared()
}

/// `agent`: the agent of that name as the machine's status shows it.
pub(crate) fn agent(n: &Arc<Machine>, name: &str) -> Option<mv1::AgentStatus> {
    n.status().agents.into_iter().find(|a| a.name == name)
}

pub(crate) async fn wait_agent(
    n: &Arc<Machine>,
    name: &str,
    ok: impl Fn(&mv1::AgentStatus) -> bool,
) -> mv1::AgentStatus {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let a = agent(n, name);
        if let Some(a) = a.clone().filter(&ok) {
            return a;
        }
        assert!(Instant::now() < deadline, "{name}: {a:?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

pub(crate) fn var(name: &str, value: &str) -> mv1::AgentEnv {
    mv1::AgentEnv { name: name.into(), value: value.into(), ..Default::default() }
}

/// TestCustomAgents: a custom agent is kept in agents.json, its secret's
/// value apart in the credential store's file; it is listed and checked at
/// once, runs with its variables, comes back when the machine opens again,
/// and goes when removed.
#[tokio::test]
async fn custom_agents() {
    let bin = fake_acp();
    let (dir, state) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let state = state.path().to_string_lossy().into_owned();
    let n = open_with(dir.path(), Providers::new());
    let mut def = mv1::CustomAgent {
        name: "mine".into(),
        command: bin.clone(),
        args: vec!["acp".into()],
        env: vec![
            var("FAKE_ACP_STATE", &state),
            var("MINE_API_KEY", "s3cret"),
            mv1::AgentEnv { secret: true, ..var("MINE_PIN", "1234") },
        ],
        ..Default::default()
    };
    n.save_custom_agent(Some(&def)).unwrap();
    let a = wait_agent(&n, "mine", |a| !a.checking).await;
    assert!(a.custom && a.available && a.version == "1.2.3" && a.binary == bin, "status: {a:?}");
    let b = std::fs::read_to_string(dir.path().join(CUSTOM_AGENTS_FILE)).unwrap();
    // The folder as JSON writes it: on Windows its backslashes doubled.
    let quoted = serde_json::to_string(&state).unwrap();
    assert!(!b.contains("s3cret") && !b.contains("1234") && b.contains(quoted.trim_matches('"')), "agents.json:\n{b}");
    let secrets = dir.path().join(CUSTOM_SECRETS_FILE);
    let sealed = std::fs::read(&secrets).unwrap();
    if cfg!(windows) {
        assert!(!String::from_utf8_lossy(&sealed).contains("s3cret"), "a secret in the clear");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&secrets).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "secrets file");
    }
    let listed = n.custom_agents().agents;
    assert!(
        listed.len() == 1
            && listed[0].env.len() == 3
            && listed[0].env[0].value == state
            && listed[0].env[1..].iter().all(|e| e.value.is_empty() && e.secret),
        "listed: {listed:?}"
    );

    // Saved again with the secrets left empty, they keep their values.
    def.env[1].value.clear();
    def.env[2].value.clear();
    def.args = vec!["acp".into(), "--again".into()];
    n.save_custom_agent(Some(&def)).unwrap();
    n.close();

    let n = open_with(dir.path(), Providers::new());
    let p = n.provider("mine").expect("after opening again");
    let p = p.as_any().downcast_ref::<acp::Provider>().unwrap();
    assert_eq!(p.agent.args, ["acp", "--again"]);
    assert_eq!(p.agent.env, [format!("FAKE_ACP_STATE={state}"), "MINE_API_KEY=s3cret".into(), "MINE_PIN=1234".into()]);
    drop(n.check_agents(true, Duration::ZERO));
    wait_agent(&n, "mine", |a| a.available).await;
    let tried = mv1::CustomAgent {
        name: "mine".into(),
        command: bin,
        env: vec![var("MINE_API_KEY", "")],
        ..Default::default()
    };
    let res = n.test_custom_agent(Some(&tried)).await.unwrap();
    assert!(res.ok && res.agent_title == "Fake ACP" && res.agent_version == "1.2.3", "test: {res:?}");

    n.remove_custom_agent("mine").unwrap();
    assert!(
        agent(&n, "mine").is_none() && n.provider("mine").is_none() && n.custom_agents().agents.is_empty(),
        "still there: {:?}",
        n.status().agents
    );
    let b = std::fs::read(&secrets).unwrap_or_default();
    assert!(!String::from_utf8_lossy(&b).contains("mine"), "its secrets stayed");
}

/// TestCustomAgentRefused: what can't be saved says why, and changes
/// nothing.
#[tokio::test]
async fn custom_agent_refused() {
    let dir = tempfile::tempdir().unwrap();
    let mut ps = Providers::new();
    ps.insert("claude".into(), Arc::new(aide_provider::fake::Provider));
    let n = open_with(dir.path(), ps);
    let nowhere = dir.path().join("nowhere").to_string_lossy().into_owned();
    let def = |name: &str, command: &str, env: Vec<mv1::AgentEnv>| mv1::CustomAgent {
        name: name.into(),
        command: command.into(),
        env,
        ..Default::default()
    };
    for (d, want) in [
        (def("deepseek", "x", vec![]), "built in"),
        (def("claude", "x", vec![]), "built in"),
        (def("My Agent", "x", vec![]), "not one Aide can use"),
        (def("mine", " ", vec![]), "give the command"),
        (mv1::CustomAgent { dir: nowhere, ..def("mine", "x", vec![]) }, "not a folder"),
        (def("mine", "x", vec![var("1A", "x")]), "not a variable name"),
        (def("mine", "x", vec![var("A", "x"), var("A", "y")]), "given twice"),
        (def("mine", "x", vec![var("OPENAI_API_KEY", "")]), "give a value for OPENAI_API_KEY"),
    ] {
        let e = n.save_custom_agent(Some(&d)).expect_err(want);
        assert_eq!(e.code, ErrorCode::InvalidArgument, "{d:?}");
        assert!(crate::text(&e).contains(want), "{d:?}: {}, want {want:?}", crate::text(&e));
    }
    assert!(!dir.path().join(CUSTOM_AGENTS_FILE).exists(), "agents.json written");
    assert_eq!(n.remove_custom_agent("mine").unwrap_err().code, ErrorCode::NotFound);
    // A command that does not answer as an ACP agent fails its test with why.
    let res = n.test_custom_agent(Some(&def("mine", "aide-no-such-agent", vec![]))).await.unwrap();
    assert!(!res.ok && res.reason.contains("aide-no-such-agent not found"), "test: {res:?}");
}

/// TestLooksSecret.
#[test]
fn looks_secret_by_name() {
    for (name, want) in [
        ("OPENAI_API_KEY", true),
        ("GITHUB_TOKEN", true),
        ("DB_PASSWORD", true),
        ("client_secret", true),
        ("ANTHROPIC_AUTH_TOKEN", true),
        ("FAKE_ACP_STATE", false),
        ("HTTPS_PROXY", false),
        ("NODE_OPTIONS", false),
        ("PWD", false),
    ] {
        assert_eq!(looks_secret(name), want, "{name}");
    }
}
