//! agents_test.go: when the coding agents are checked, and what shows of
//! them meanwhile.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use super::*;
use crate::machine::{Config, Providers};

/// `probe`: a coding agent whose check counts how often it ran, and waits
/// while held.
struct Probe {
    name: &'static str,
    installed: AtomicBool,
    runs: AtomicUsize,
    held: watch::Sender<bool>,
}

impl Probe {
    fn new(name: &'static str, installed: bool) -> Arc<Probe> {
        let installed = AtomicBool::new(installed);
        Arc::new(Probe { name, installed, runs: AtomicUsize::new(0), held: watch::channel(false).0 })
    }

    fn runs(&self) -> usize {
        self.runs.load(Ordering::SeqCst)
    }
}

#[async_trait::async_trait]
impl aide_provider::Provider for Probe {
    fn name(&self) -> String {
        self.name.into()
    }
    async fn discover(&self, _: aide_provider::Check) -> Info {
        let _ = self.held.subscribe().wait_for(|h| !*h).await;
        self.runs.fetch_add(1, Ordering::SeqCst);
        if !self.installed.load(Ordering::SeqCst) {
            return Info { name: self.name.into(), detail: format!("{} not found", self.name), ..Default::default() };
        }
        Info { name: self.name.into(), available: true, version: "1.0.0".into(), logged_in: true, ..Default::default() }
    }
    async fn start(
        &self,
        _: aide_provider::StartSpec,
    ) -> std::result::Result<aide_provider::Started, aide_provider::Error> {
        panic!("not started in these tests")
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// `agentsMachine`.
fn agents_machine(ps: &[&Arc<Probe>]) -> (tempfile::TempDir, Arc<Machine>) {
    let dir = tempfile::tempdir().unwrap();
    let mut providers = Providers::new();
    for p in ps {
        providers.insert(p.name.into(), (*p).clone());
    }
    let cfg = Config {
        data_dir: dir.path().to_path_buf(),
        log: Some(Arc::new(|_, _, _| {})),
        providers,
        ..Default::default()
    };
    (dir, Machine::open_for_test(cfg).unwrap().shared())
}

/// `agent`.
fn agent(n: &Arc<Machine>, name: &str) -> Option<AgentStatus> {
    n.status().agents.into_iter().find(|a| a.name == name)
}

/// TestAgentsCheckedOnlyWhenAsked.
#[tokio::test]
async fn agents_checked_only_when_asked() {
    use aide_session::LocalMachine as _;
    let claude = Probe::new("claude", true);
    let (_dir, n) = agents_machine(&[&claude]);

    // Nothing checks them on its own, nor does reading the status.
    tokio::time::sleep(Duration::from_millis(50)).await;
    n.status();
    assert_eq!(claude.runs(), 0, "checked before anything asked");

    // The app reading this Mac's state starts the first check, once.
    let local = n.local();
    wait_checked(n.check_agents(false, AGENTS_ONCE)).await;
    for _ in 0..3 {
        local.info();
    }
    assert_eq!(claude.runs(), 1);
    let a = agent(&n, "claude").expect("claude after the check");
    assert!(a.available && !a.checking, "claude after the check: {a:?}");

    // Asked again (the app showing its agents), it checks again.
    local.check_agents(false);
    wait_checked(n.check_agents(false, AGENTS_ONCE)).await;
    assert_eq!(claude.runs(), 2, "after asking again");

    // A fresh check stands for agents asking where they can work.
    wait_checked(n.check_agents(false, AGENTS_FRESH)).await;
    assert_eq!(claude.runs(), 2, "a fresh check ran again");
}

/// TestAgentsShowAsTheirChecksEnd.
#[tokio::test]
async fn agents_show_as_their_checks_end() {
    let (claude, qoder) = (Probe::new("claude", true), Probe::new("qoder", true));
    let (_dir, n) = agents_machine(&[&claude, &qoder]);

    qoder.held.send_replace(true); // a slow CLI
    let done = n.check_agents(false, AGENTS_ONCE);
    crate::sessions::tests_m16::wait_for("claude's check", || agent(&n, "claude").is_some_and(|a| !a.checking)).await;
    assert!(agent(&n, "claude").unwrap().available);
    // Not checked yet: listed as checking, not as missing.
    let a = agent(&n, "qoder").expect("qoder while its check runs");
    assert!(a.checking && !a.available, "qoder while its check runs: {a:?}");
    qoder.held.send_replace(false);
    wait_checked(done).await;
    let a = agent(&n, "qoder").expect("qoder after its check");
    assert!(!a.checking && a.available, "qoder after its check: {a:?}");

    // Checked again, an agent keeps what it had until its check ends.
    qoder.held.send_replace(true);
    let done = n.check_agents(true, Duration::ZERO);
    let a = agent(&n, "qoder").expect("qoder while checked again");
    assert!(a.checking && a.available && a.version == "1.0.0", "qoder while checked again: {a:?}");
    qoder.held.send_replace(false);
    wait_checked(done).await;
}

/// TestAgentMissingIsCheckedAgainBeforeASession.
#[tokio::test]
async fn agent_missing_is_checked_again_before_a_session() {
    let codex = Probe::new("codex", false);
    let (_dir, n) = agents_machine(&[&codex]);
    wait_checked(n.check_agents(false, AGENTS_ONCE)).await;
    assert!(!n.provider_info("codex").await.available, "before it is installed");
    codex.installed.store(true, Ordering::SeqCst); // installed since the check
    let i = n.provider_info("codex").await;
    assert!(i.available, "installed since the check: {i:?}");
    let runs = codex.runs();
    n.provider_info("codex").await; // known to be there: not checked again
    assert_eq!(codex.runs(), runs, "an available agent was checked again");
}
