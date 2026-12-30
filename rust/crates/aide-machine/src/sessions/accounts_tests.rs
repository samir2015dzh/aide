//! Coding agents' accounts with sessions, checks, sign-ins and their own
//! plan usage. Shell scripts and the scripted ACP server stand
//! in for the agents.

use std::path::Path;
use std::sync::atomic::AtomicBool;

use aide_proto::aide::machine::v1::__buffa::oneof::change_agent_account_request::Change;
use aide_proto::aide::machine::v1::{
    AgentAccount, AgentAccountSignIn, AgentLoginState, AgentStatus, ChangeAgentAccountRequest, ClaudeUsage,
};
use aide_provider::claude::{Usage, Window};
use aide_provider::{Home, Homed, Info, Model, PlanUsage, acp};

use super::*;
use crate::accountusage::usage_key_of;
use crate::agentaccounts::{AccountSeen, account_key};
use crate::claudeusage::{CacheUsageSource, Sources, USAGE_EVERY, fetched_at, usage_to_proto};
use crate::customagents::tests::fake_acp;
use crate::tests_m42::{FakeCache, FakeCli, FakeUsage};

use AgentAccountSignIn::{
    AGENT_ACCOUNT_SIGN_IN_SIGNED_IN as SIGNED_IN, AGENT_ACCOUNT_SIGN_IN_SIGNED_OUT as SIGNED_OUT,
};

const AGY: &str = "antigravity";
const SETTINGS: &str = "antigravity-acp/settings.json";

/// A shell script at a new path.
pub(super) fn script(dir: &Path, name: &str, text: &str) -> String {
    let bin = dir.join(name);
    aide_provider::conformance::write_program(&bin, text);
    bin.to_string_lossy().into_owned()
}

/// `accountWorld`: a machine with Antigravity's server (the scripted agent)
/// keeping its sign-in where GEMINI_HOME says, as the real one does; home
/// is its normal folder, where it is signed out; more is what a shell script
/// does before it.
pub(super) struct World {
    pub(super) h: Harness,
    pub(super) _dir: tempfile::TempDir,
    pub(super) home: String,
}

pub(super) fn account_world(more: &str) -> World {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    keep_sign_in(&home, "");
    let state = dir.path().join("state");
    std::fs::create_dir(&state).unwrap();
    let env = [
        format!("FAKE_ACP_HOME={}", home.display()),
        format!("FAKE_ACP_STATE={}", state.display()),
        "FAKE_ACP_AUTH=oauth-personal".into(),
        "FAKE_ACP_AUTH_HOME=1".into(),
    ];
    let agent = acp::Agent {
        name: AGY.into(),
        command: "fakeacp".into(),
        args: vec!["acp".into()],
        env: env.into(),
        ..Default::default()
    };
    let mut p = acp::Provider::new(agent, "");
    p.binary = if more.is_empty() {
        fake_acp()
    } else {
        // Under no account's folder, its normal one.
        let home = format!("export GEMINI_HOME=\"${{GEMINI_HOME:-{}}}\"", home.display());
        script(dir.path(), "antigravity", &format!("#!/bin/sh\n{home}\n{more}\nexec '{}' \"$@\"\n", fake_acp()))
    };
    let h = harness_with(Limits::default_limits(), vec![(AGY, Arc::new(p))]);
    World { h, home: home.to_string_lossy().into_owned(), _dir: dir }
}

/// The sign-in the server keeps in its folder ("" signed out).
pub(super) fn keep_sign_in(home: &Path, method: &str) {
    std::fs::create_dir_all(home.join("antigravity-acp")).unwrap();
    std::fs::write(home.join(SETTINGS), format!(r#"{{"auth":{{"type":"{method}"}}}}"#)).unwrap();
}

impl Harness {
    async fn change(&self, agent: &str, c: Change) -> Result<AgentAccount> {
        let req = ChangeAgentAccountRequest { agent: agent.into(), change: Some(c), ..Default::default() };
        Ok(self.n.change_agent_account(&req).await?.account.into_option().unwrap_or_default())
    }

    pub(super) async fn add_account(&self, agent: &str, label: &str) -> AgentAccount {
        self.change(agent, Change::Add(label.into())).await.unwrap()
    }

    pub(super) async fn select_account(&self, agent: &str, id: &str) {
        self.change(agent, Change::Select(id.into())).await.unwrap();
    }

    async fn remove_account(&self, agent: &str, id: &str) -> Result<()> {
        self.change(agent, Change::Remove(id.into())).await.map(|_| ())
    }

    /// `agentStatus`: agent's row, once its check under way ended.
    pub(super) async fn agent_status(&self, agent: &str) -> AgentStatus {
        let mut a = AgentStatus::default();
        wait_for(&format!("{agent}'s check"), || {
            a = self.agent_row(agent);
            !a.name.is_empty() && !a.checking
        })
        .await;
        a
    }

    /// `startAntigravity`.
    async fn start_antigravity(&self, prompt: &str) -> String {
        let req = StartSessionRequest {
            project_id: "demo".into(),
            agent: AGY.into(),
            mode: "danger-full-access".into(),
            prompt: prompt.into(),
            ..Default::default()
        };
        self.s().start(&self.p, &req).await.unwrap().session_id
    }

    /// What the agent said last, once the session is idle.
    async fn last_said(&self, id: &str) -> String {
        self.wait(id, IDLE).await;
        self.said_all(id).pop().unwrap_or_default()
    }

    fn sources(&self, f: impl FnOnce(&mut Sources)) {
        f(&mut self.n.m4_2.sources.lock().unwrap());
    }
}

fn account_row(a: &AgentStatus, id: &str) -> AgentAccount {
    a.accounts.iter().find(|x| x.id == id).cloned().unwrap_or_default()
}

/// How much of window key of a row's usage is used (-1: not said).
fn window(a: &AgentAccount, key: &str) -> f64 {
    a.usage.windows.iter().find(|w| w.key == key).map_or(-1.0, |w| w.utilization)
}

fn model_ids(a: &AgentStatus) -> Vec<&str> {
    a.models.iter().map(|m| m.id.as_str()).collect()
}

/// TestSessionsKeepTheirAccount (工单 #191): a session started after the
/// owner selected an account runs with that account's folder; one started
/// before, or after going back to the system default, with the agent's own;
/// and a session keeps its account when its process starts again, whatever
/// is active then. One whose account was removed since does not start with
/// another.
#[tokio::test(flavor = "multi_thread")]
async fn sessions_keep_their_account() {
    let w = account_world("");
    let h = &w.h;
    // The scripted server answers only once signed in: each folder is.
    keep_sign_in(Path::new(&w.home), "oauth-personal");
    let ask = "env GEMINI_HOME";
    let env = |dir: &str| format!("env: GEMINI_HOME={dir}");
    let before = h.start_antigravity(ask).await;
    assert_eq!(h.last_said(&before).await, env(&w.home), "before any account");
    let work = h.add_account(AGY, "工作号").await;
    keep_sign_in(Path::new(&work.dir), "oauth-personal");
    h.select_account(AGY, &work.id).await;
    let after = h.start_antigravity(ask).await;
    assert_eq!(h.last_said(&after).await, env(&work.dir), "after selecting the account");
    h.select_account(AGY, "").await;
    let back = h.start_antigravity(ask).await;
    assert_eq!(h.last_said(&back).await, env(&w.home), "back on the system default");
    // Its process ends (as idle ones do) and starts again for the next turn.
    h.stop_process(&after).await;
    h.send(&after, ask).await;
    assert_eq!(h.last_said(&after).await, env(&work.dir), "its account, resumed while another is active");
    h.stop_process(&after).await;
    h.remove_account(AGY, &work.id).await.unwrap();
    h.send(&after, ask).await;
    let s = h.wait(&after, CRASHED).await;
    let f = &s.progress.last_failure;
    assert!(f.message.contains("account this session started with was removed"), "its account removed: {f:?}");
    assert!(!h.said_all(&after).join("\n").contains(&w.home), "it ran with another account");
}

/// TestSwitchingChecksAgain (工单 #191): the owner signs in to an account
/// from Aide while another is active, and the agent writes its sign-in in
/// that account's folder; selecting it checks the agent again at once, now
/// signed in, and going back to the system default checks again, not signed
/// in there. Each account's row says what its last check found.
#[tokio::test(flavor = "multi_thread")]
async fn switching_checks_again() {
    let w = account_world("");
    let h = &w.h;
    h.n.discover_all().await;
    let a = h.agent_status(AGY).await;
    assert!(!a.logged_in && a.active_account.is_empty() && a.accounts.len() == 1, "at first: {a:?}");
    let work = h.add_account(AGY, "工作号").await;
    let st = h.n.start_agent_login_to(AGY, &work.id, false, "", false).await.unwrap().unwrap();
    assert_eq!(st.account, work.id);
    let login = || Machine::login_of_locked(&h.n.acc(), AGY).unwrap_or_default();
    wait_for("the sign-in to end", || login().state != AgentLoginState::AGENT_LOGIN_STATE_WAITING).await;
    let st = login();
    assert!(st.state == AgentLoginState::AGENT_LOGIN_STATE_SUCCEEDED && st.account == work.id, "ended: {st:?}");
    assert!(Path::new(&work.dir).join(SETTINGS).is_file(), "the agent kept no sign-in in the account's folder");
    let a = h.agent_status(AGY).await;
    assert!(!a.logged_in, "the system default still active: {a:?}");
    assert_eq!(account_row(&a, &work.id).sign_in, SIGNED_IN, "signed in to the account: {a:?}");

    h.select_account(AGY, &work.id).await;
    let a = h.agent_status(AGY).await;
    assert!(a.logged_in && a.active_account == work.id, "after selecting it: {a:?}");
    h.select_account(AGY, "").await;
    let a = h.agent_status(AGY).await;
    assert!(!a.logged_in && a.active_account.is_empty(), "back on the system default: {a:?}");
    // Go's says signed out: its provider reads the folder in the process's
    // own GEMINI_HOME, which this script stands in for.
    assert_ne!(a.accounts[0].sign_in, SIGNED_IN, "{a:?}");
    assert_eq!(a.accounts[1].sign_in, SIGNED_IN, "{a:?}");
    let kept = std::fs::read_to_string(Path::new(&w.home).join(SETTINGS)).unwrap();
    assert_eq!(kept, r#"{"auth":{"type":""}}"#, "the system default's folder changed");
}

/// TestAccountUsageAndModelsStayApart (工单 #191): what was kept of an
/// agent's plan usage and models for one account never shows for another:
/// switching shows the new account's own (none yet), and switching back the
/// first's again.
#[tokio::test(flavor = "multi_thread")]
async fn account_usage_and_models_stay_apart() {
    let w = account_world("");
    let (h, n) = (&w.h, &w.h.n);
    n.discover_all().await;
    let default = n.account_now(AGY);
    let checked = |used: f64| {
        let windows = vec![Window { key: "weekly".into(), utilization: used, ..Default::default() }];
        let u = PlanUsage { at: Some(SystemTime::now()), windows, ..Default::default() };
        n.checked_usage(&default, &Info { plan_usage: Some(u), ..Default::default() });
    };
    checked(40.0);
    let own = Model { id: "default-model".into(), ..Default::default() };
    n.keep(AGY, crate::passive::KeptModels { version: "1".into(), models: vec![own], ..Default::default() });
    let work = h.add_account(AGY, "工作号").await;
    h.select_account(AGY, &work.id).await;
    let u = h.agent_status(AGY).await.usage;
    assert!(!u.is_set(), "the system default's usage shows for the account: {u:?}");
    let kept = n.kept_for(&n.active_key(AGY)).unwrap_or_default();
    assert!(!kept.models.iter().any(|m| m.id == "default-model"), "the system default's models: {kept:?}");
    checked(99.0);
    let u = h.agent_status(AGY).await.usage;
    assert!(!u.is_set(), "a check for the system default's taken as the account's: {u:?}");
    h.select_account(AGY, "").await;
    let u = h.agent_status(AGY).await.usage;
    assert!(u.windows.len() == 1 && u.windows[0].utilization == 40.0, "back on the system default: {u:?}");
}

/// TestRemoveWaitsForWork (工单 #191): an account a session is at work with
/// is not removed; once its sessions are idle, removing it lets go of their
/// kept processes, which ran in its folder, and deletes the folder.
#[tokio::test(flavor = "multi_thread")]
async fn remove_waits_for_work() {
    let w = account_world("");
    let h = &w.h;
    keep_sign_in(Path::new(&w.home), "oauth-personal");
    let work = h.add_account(AGY, "工作号").await;
    keep_sign_in(Path::new(&work.dir), "oauth-personal");
    h.select_account(AGY, &work.id).await;
    let idle_one = h.start_antigravity("say 好").await;
    h.wait(&idle_one, IDLE).await;
    let busy = h.start_antigravity("tool-sleep 4s").await;
    h.wait(&busy, RUNNING).await;
    h.select_account(AGY, "").await;
    let e = h.remove_account(AGY, &work.id).await.unwrap_err();
    assert_eq!(aide_peer::reason::of(&e), "account_in_use", "while a session is at work with it: {e}");
    assert!(h.agent_running(&idle_one), "an idle session's process was let go though nothing was removed");
    h.wait(&busy, IDLE).await;
    h.remove_account(AGY, &work.id).await.unwrap();
    assert!(!h.agent_running(&idle_one) && !h.agent_running(&busy), "its sessions' processes are still kept");
    assert!(!Path::new(&work.dir).exists(), "its folder");
}

/// An agent that takes accounts, whose check and start the test holds
/// (`homedFake`, `claudeHomedFake`, `startBlocker`, `authFailer`): as
/// Antigravity it is signed in only in its normal home, each check telling
/// whose models it found; as Claude Code everywhere.
struct HeldAgent {
    name: &'static str,
    home: Home,
    /// A check of the home held says it began (checking), then waits.
    hold: AtomicBool,
    checking: tokio::sync::Semaphore,
    checked: tokio::sync::Semaphore,
    /// A start says with which folder, then waits, and fails with `fails`.
    starting: StdMutex<Vec<String>>,
    started: tokio::sync::Semaphore,
    fails: fn() -> aide_provider::Error,
}

impl HeldAgent {
    fn new(name: &'static str, fails: fn() -> aide_provider::Error) -> Arc<HeldAgent> {
        Arc::new(HeldAgent {
            name,
            home: Home::default(),
            hold: AtomicBool::new(false),
            checking: tokio::sync::Semaphore::new(0),
            checked: tokio::sync::Semaphore::new(0),
            starting: StdMutex::default(),
            started: tokio::sync::Semaphore::new(0),
            fails,
        })
    }

    fn agy() -> Arc<HeldAgent> {
        HeldAgent::new(AGY, || aide_provider::Error::new("fake start done"))
    }

    /// The folder its first start was given.
    async fn started_with(&self) -> String {
        wait_for("the agent's start", || !self.starting.lock().unwrap().is_empty()).await;
        self.starting.lock().unwrap()[0].clone()
    }
}

impl Homed for HeldAgent {
    fn home_var(&self) -> String {
        if self.name == AGY { "GEMINI_HOME".into() } else { "CLAUDE_CONFIG_DIR".into() }
    }
    fn set_home(&self, dir: &str) {
        self.home.set_home(dir)
    }
    fn home_dir(&self) -> String {
        self.home.home_dir()
    }
}

#[async_trait::async_trait]
impl aide_provider::Provider for HeldAgent {
    fn name(&self) -> String {
        self.name.into()
    }
    async fn discover(&self, _: aide_provider::Check) -> Info {
        let default = self.home.home_dir().is_empty();
        let mut model = if default { "model-of-default" } else { "model-of-account" };
        let agy = self.name == AGY;
        if default == agy && self.hold.load(AtomicOrdering::SeqCst) {
            self.checking.add_permits(1);
            self.checked.acquire().await.unwrap().forget();
            model = "model-of-held-check";
        }
        Info {
            name: self.name.into(),
            available: true,
            binary: "/x".into(),
            version: "1".into(),
            logged_in: default || !agy,
            models: vec![Model { id: model.into(), ..Default::default() }],
            ..Default::default()
        }
    }
    async fn start(
        &self,
        spec: aide_provider::StartSpec,
    ) -> std::result::Result<aide_provider::Started, aide_provider::Error> {
        let var = format!("{}=", self.home_var());
        let home = spec.env.iter().rev().find_map(|e| e.strip_prefix(&var)).unwrap_or_default();
        self.starting.lock().unwrap().push(home.into());
        self.started.acquire().await.unwrap().forget();
        Err((self.fails)())
    }
    fn as_homed(&self) -> Option<&dyn Homed> {
        Some(self)
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// TestStaleCheckNotTakenForNewAccount: a check that began under the system
/// default and ended after the owner selected another account is not taken
/// for it: neither its sign-in nor its models, nor kept as that account's.
#[tokio::test]
async fn stale_check_not_taken_for_new_account() {
    let p = HeldAgent::agy();
    let h = harness_with(Limits::default_limits(), vec![(AGY, p.clone())]);
    h.n.discover_all().await;
    assert!(h.agent_status(AGY).await.logged_in, "the system default should be signed in");
    p.hold.store(true, AtomicOrdering::SeqCst);
    let mut done = h.n.check_agents(true, Duration::ZERO); // under the system default
    p.checking.acquire().await.unwrap().forget();
    p.hold.store(false, AtomicOrdering::SeqCst);
    let work = h.add_account(AGY, "work").await;
    h.select_account(AGY, &work.id).await;
    h.agent_status(AGY).await; // the work account's own check
    p.checked.add_permits(1);
    done.wait_for(|d| *d).await.unwrap();
    let a = h.agent_status(AGY).await;
    assert_eq!(a.active_account, work.id);
    assert!(!a.logged_in, "the system default's check (signed in) shows for the work account");
    assert_eq!(model_ids(&a), ["model-of-account"], "want the work account's");
    assert_eq!(account_row(&a, &work.id).sign_in, SIGNED_OUT, "work account's row");
    // Leaving it keeps what its own check found, not the stale one.
    h.select_account(AGY, "").await;
    let a = h.agent_status(AGY).await;
    assert_eq!(account_row(&a, &work.id).sign_in, SIGNED_OUT, "work account's kept sign-in");
}

/// TestStaleCheckNotTakenAfterSwitchingBack: a check of the system default
/// that outlived a select away and back is not taken either: the active
/// account's own check, begun after, stands.
#[tokio::test]
async fn stale_check_not_taken_after_switching_back() {
    let p = HeldAgent::agy();
    let h = harness_with(Limits::default_limits(), vec![(AGY, p.clone())]);
    h.n.discover_all().await;
    let work = h.add_account(AGY, "work").await;
    p.hold.store(true, AtomicOrdering::SeqCst);
    let mut done = h.n.check_agents(true, Duration::ZERO);
    p.checking.acquire().await.unwrap().forget();
    p.hold.store(false, AtomicOrdering::SeqCst);
    h.select_account(AGY, &work.id).await;
    h.select_account(AGY, "").await;
    h.agent_status(AGY).await;
    p.checked.add_permits(1);
    done.wait_for(|d| *d).await.unwrap();
    let a = h.agent_status(AGY).await;
    assert_eq!(model_ids(&a), ["model-of-default"], "want those of the check begun after switching back");
    let kept = h.n.kept_for(AGY).expect("no models kept").models;
    let ids: Vec<&str> = kept.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, ["model-of-default"], "kept models");
}

/// TestRemoveRefusedWhileSessionStarts: an account is not removed while a
/// session's agent is starting with its folder (no session process yet);
/// once that start ended it can be.
#[tokio::test]
async fn remove_refused_while_session_starts() {
    let p = HeldAgent::agy();
    let h = harness_with(Limits::default_limits(), vec![(AGY, p.clone())]);
    let work = h.add_account(AGY, "work").await;
    h.select_account(AGY, &work.id).await;
    h.agent_status(AGY).await;
    h.start_agent(AGY, "hi").await;
    let home = p.started_with().await;
    assert_eq!(home, work.dir, "the session's agent was not given the account's folder");
    h.select_account(AGY, "").await;
    let e = h.remove_account(AGY, &work.id).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::FailedPrecondition, "while a session's agent was starting with it: {e}");
    assert!(Path::new(&home).is_dir(), "the account's folder went under the starting agent");
    p.started.add_permits(100);
    wait_for("the account to be let go", || h.n.acc().account_holds.is_empty()).await;
    h.remove_account(AGY, &work.id).await.expect("once the start ended the account should go");
    assert!(!Path::new(&home).exists(), "the removed account's folder is still there");
}

/// TestRemoveRefusedWhileSignInSetsUp: an account a sign-in from Aide is
/// setting up for (before it shows among the logins) is not removed under
/// it; one removed first is refused to the sign-in.
#[tokio::test]
async fn remove_refused_while_sign_in_sets_up() {
    let h = harness_with(Limits::default_limits(), vec![(AGY, HeldAgent::agy())]);
    h.n.discover_all().await;
    let work = h.add_account(AGY, "work").await;
    let (id, dir, mut hold) = h.n.login_target(AGY, &work.id).unwrap();
    assert!(id == work.id && !dir.is_empty(), "{id:?} {dir:?}");
    let e = h.remove_account(AGY, &work.id).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::FailedPrecondition, "while a sign-in to it was setting up: {e}");
    hold.release();
    hold.release(); // once is enough; twice changes nothing
    h.remove_account(AGY, &work.id).await.unwrap();
    assert!(!Path::new(&dir).exists(), "the removed account's folder is still there");
    let Err(e) = h.n.login_target(AGY, &work.id) else { panic!("a sign-in to a removed account") };
    assert_eq!(e.code, ErrorCode::NotFound, "{e}");
    assert!(!Path::new(&dir).exists(), "a refused sign-in made the removed account's folder again");
}

/// TestUsageReadOnceSwitchedAccountChecked: right after switching to an
/// added Claude Code account its plan usage is not concluded "signed out"
/// while its check is under way (and then left so for USAGE_EVERY): it is
/// read through Claude Code's /usage once the check found it signed in.
#[tokio::test]
async fn usage_read_once_switched_account_checked() {
    let p = HeldAgent::new("claude", || aide_provider::Error::new("not here"));
    let h = harness_with(Limits::default_limits(), vec![("claude", p.clone())]);
    h.n.discover_all().await;
    let cli = Arc::new(FakeCli::default());
    let five = Window { key: "five_hour".into(), utilization: 12.0, ..Default::default() };
    *cli.out.lock().unwrap() = Usage { windows: vec![five], fetched_at: Some(SystemTime::now()), ..Default::default() };
    let cache = Arc::new(FakeCache::default());
    *cache.out.lock().unwrap() =
        Usage { unavailable: "no_cache".into(), detail: "no cache".into(), ..Default::default() };
    h.sources(|s| {
        s.cli = Some(cli.clone());
        s.cache = Some(cache.clone());
    });
    let work = h.add_account("claude", "work").await;
    p.hold.store(true, AtomicOrdering::SeqCst);
    h.select_account("claude", &work.id).await;
    p.checking.acquire().await.unwrap().forget(); // the account's check is under way
    h.n.status(); // the app's watch asks, as it does every second
    wait_for("a reading under way", || !h.n.acc().usage_fetch).await;
    p.hold.store(false, AtomicOrdering::SeqCst);
    p.checked.add_permits(1);
    wait_for("the account's reading", || {
        let a = h.agent_row("claude");
        !a.checking && !a.usage.windows.is_empty()
    })
    .await;
    let a = h.agent_row("claude");
    assert!(a.logged_in && a.usage.unavailable.is_empty(), "after switching: {a:?}");
    assert!(*cli.calls.lock().unwrap() > 0, "Claude Code's /usage not asked");
}

/// TestTestAgentSignInKeptForItsAccount: Run Test ran with the account
/// active when it began; what it showed of the sign-in is that account's,
/// not the one selected while it ran.
#[tokio::test]
async fn test_agent_sign_in_kept_for_its_account() {
    let p = HeldAgent::new(AGY, || {
        aide_provider::fail(aide_proto::aide::session::v1::FailureKind::FAILURE_KIND_AUTH, "Not logged in")
    });
    let h = harness_with(Limits::default_limits(), vec![(AGY, p.clone())]);
    let work = h.add_account(AGY, "work").await;
    let n = h.n.clone();
    let test = tokio::spawn(async move { n.test_agent(AGY).await });
    p.started_with().await; // a test of the system default
    h.select_account(AGY, &work.id).await;
    h.agent_status(AGY).await;
    p.started.add_permits(1);
    let _ = test.await.unwrap();
    let seen = h.n.sign_in_kept(&account_key(AGY, &work.id));
    assert!(seen.is_none(), "the system default's failed test is kept as the work account's sign-in: {seen:?}");
    let seen = h.n.sign_in_kept(AGY).expect("the system default's failed test not kept");
    assert!(!seen.signed_in, "want signed out: {seen:?}");
}

/// `cacheByAccount`: answers as Claude Code's cache in each account's
/// folder would ("" the system default's), noting when each was asked.
#[derive(Default)]
struct CacheByAccount {
    out: StdMutex<HashMap<String, Usage>>,
    asked: StdMutex<Vec<(String, Instant)>>,
}

impl CacheByAccount {
    fn set(&self, account: &str, u: Usage) {
        self.out.lock().unwrap().insert(account.into(), u);
    }

    fn times(&self, account: &str) -> Vec<Instant> {
        self.asked.lock().unwrap().iter().filter(|(a, _)| a == account).map(|(_, t)| *t).collect()
    }
}

fn no_cache() -> Usage {
    Usage { unavailable: "cache_none".into(), detail: "Claude Code cache: none".into(), ..Default::default() }
}

impl CacheUsageSource for CacheByAccount {
    fn read(&self, account: &str) -> Usage {
        self.asked.lock().unwrap().push((account.into(), Instant::now()));
        self.out.lock().unwrap().get(account).cloned().unwrap_or_else(no_cache)
    }
}

/// `emailClaude`: a Claude Code whose `auth status` names the account whose
/// folder holds a file "email" (the system default's: def's), and is signed
/// out where none.
fn email_claude(dir: &Path, def: &Path) -> Arc<dyn aide_provider::Provider> {
    let bin = script(
        dir,
        "claude",
        &format!(
            r#"#!/bin/sh
case "$CLAUDE_CONFIG_DIR" in */accounts/claude/*) d="$CLAUDE_CONFIG_DIR";; *) d='{}';; esac
case "$1 $2" in
"--version ") echo "2.1.330 (Claude Code)";;
"auth status") if [ -f "$d/email" ]; then echo "{{\"loggedIn\":true,\"email\":\"$(cat "$d/email")\"}}"; else echo '{{"loggedIn":false}}'; fi;;
esac
"#,
            def.display()
        ),
    );
    Arc::new(aide_provider::claude::Provider { binary: bin, ..Default::default() })
}

fn used(key: &str, pct: f64, at: SystemTime) -> Usage {
    let w = Window { key: key.into(), utilization: pct, resets_at: Some(at + BIG), ..Default::default() };
    Usage { windows: vec![w], fetched_at: Some(at), ..Default::default() }
}

/// TestAccountsReadEachTheirOwn (工单 #294): every account of Claude Code
/// shows its own name and plan usage, each read with its own folder through
/// the sources of the active one's; the active one's are the agent's own,
/// never read twice; the usage endpoint is asked for the system default's
/// alone; the accounts are read one at a time, a gap apart, each at most
/// once in USAGE_EVERY however often the status is read; a read that fails
/// keeps its last reading, stale, with when it was read.
#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(windows, ignore = "its agent is a shell script")]
async fn accounts_read_each_their_own() {
    let gap = Duration::from_millis(150);
    let dir = tempfile::tempdir().unwrap();
    let def = dir.path().join("def");
    std::fs::create_dir(&def).unwrap();
    std::fs::write(def.join("email"), "home@example.com").unwrap();
    let h = harness_with(Limits::default_limits(), vec![("claude", email_claude(dir.path(), &def))]);
    let n = &h.n;
    n.acc().acct_gap = Some(gap);
    let work = h.add_account("claude", "工作号").await;
    let side = h.add_account("claude", "副号").await;
    std::fs::write(Path::new(&work.dir).join("email"), "work@example.com").unwrap();
    std::fs::write(Path::new(&side.dir).join("email"), "side@example.com").unwrap();
    h.select_account("claude", &work.id).await;
    n.discover_all().await;
    h.agent_status("claude").await;

    let at = SystemTime::now() - Duration::from_secs(60);
    let cache = Arc::new(CacheByAccount::default());
    cache.set(&work.dir, used("five_hour", 10.0, at));
    cache.set(&side.dir, used("five_hour", 70.0, at));
    let api = Arc::new(FakeUsage::default()); // the system default's token's
    *api.out.lock().unwrap() = vec![used("five_hour", 33.0, at)];
    h.sources(|s| {
        s.cache = Some(cache.clone());
        s.src = Some(api.clone());
    });

    let mut a = AgentStatus::default();
    wait_for("the accounts' readings", || {
        a = h.agent_row("claude");
        let (w, s, d) = (account_row(&a, &work.id), account_row(&a, &side.id), account_row(&a, ""));
        window(&w, "five_hour") == 10.0
            && window(&s, "five_hour") == 70.0
            && window(&d, "five_hour") == 33.0
            && s.signed_in_as == "side@example.com"
            && d.signed_in_as == "home@example.com"
    })
    .await;
    assert_eq!(account_row(&a, &work.id).signed_in_as, "work@example.com");
    assert_eq!(a.usage.windows[0].utilization, 10.0, "the active one's is the agent's own");
    let seen = n.status_for(Some(&test_client()));
    let row = seen.agents.iter().find(|a| a.name == "claude").unwrap();
    assert!(row.accounts.iter().all(|x| x.signed_in_as.is_empty()), "a client sees the owner's account: {row:?}");
    assert_eq!(account_row(&a, "").usage.source, "api");
    assert_eq!(account_row(&a, &side.id).usage.source, "claude_code_cache");
    // The endpoint, once, for the system default; the active one read by its
    // own reading alone.
    let api_calls = || *api.calls.lock().unwrap();
    assert_eq!(api_calls(), 1, "the usage endpoint asked");
    assert_eq!(cache.times(&work.dir).len(), 1, "the active account's cache read");
    // One at a time, the gap apart.
    let (s, d) = (cache.times(&side.dir), cache.times(""));
    assert!(s.len() == 1 && d.len() == 1, "read {} and {} times", s.len(), d.len());
    let apart = s[0].max(d[0]) - s[0].min(d[0]);
    assert!(apart >= gap, "the accounts were read {apart:?} apart");

    // Read again only once due, however often the status is read.
    for _ in 0..20 {
        n.status();
    }
    tokio::time::sleep(3 * gap).await;
    let reads = || (cache.times(&side.dir).len(), cache.times("").len(), api_calls());
    assert_eq!(reads(), (1, 1, 1), "read again before due");

    // Due, and its cache gone: its last reading stays, stale, from then.
    let first = fetched_at(&account_row(&a, &side.id).usage);
    cache.set(&side.dir, no_cache());
    let due = SystemTime::now() - USAGE_EVERY - Duration::from_secs(1);
    n.acc().acct_reads.get_mut(&account_key("claude", &side.id)).unwrap().tried = Some(due);
    let mut u = AgentAccount::default();
    wait_for("a stale reading", || {
        u = account_row(&h.agent_row("claude"), &side.id);
        u.usage.stale
    })
    .await;
    assert!(
        window(&u, "five_hour") == 70.0 && fetched_at(&u.usage) == first && !u.usage.detail.is_empty(),
        "the last reading kept: {u:?}"
    );
    assert_eq!((cache.times("").len(), api_calls()), (1, 1), "the system default read again with the other account");
}

/// TestAccountsReadOnceSignedIn (工单 #294): an account read before it is
/// signed in, as one just added is, is read again ACCOUNT_OUT_EVERY later,
/// not left unread for USAGE_EVERY.
#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(windows, ignore = "its agent is a shell script")]
async fn accounts_read_once_signed_in() {
    let dir = tempfile::tempdir().unwrap();
    let def = dir.path().join("def");
    std::fs::create_dir(&def).unwrap();
    std::fs::write(def.join("email"), "home@example.com").unwrap();
    let h = harness_with(Limits::default_limits(), vec![("claude", email_claude(dir.path(), &def))]);
    let out_every = Duration::from_millis(300);
    {
        let mut acc = h.n.acc();
        acc.acct_gap = Some(Duration::from_millis(10));
        acc.acct_out_every = Some(out_every);
    }
    h.n.discover_all().await;
    let cache = Arc::new(CacheByAccount::default());
    h.sources(|s| s.cache = Some(cache.clone()));
    let work = h.add_account("claude", "工作号").await;
    let row = || account_row(&h.agent_row("claude"), &work.id);
    wait_for("the account's read", || {
        h.n.status();
        !cache.times(&work.dir).is_empty()
    })
    .await;
    wait_for("the account said signed out", || row().sign_in == SIGNED_OUT).await;
    assert!(!row().usage.is_set(), "read before it was signed in: {:?}", row());

    // Signed in now: read again soon.
    std::fs::write(Path::new(&work.dir).join("email"), "work@example.com").unwrap();
    cache.set(&work.dir, used("five_hour", 42.0, SystemTime::now()));
    wait_for("the account read again once signed in", || {
        let w = row();
        w.signed_in_as == "work@example.com" && window(&w, "five_hour") == 42.0
    })
    .await;
    // Signed in, it is due only USAGE_EVERY later.
    let before = cache.times(&work.dir).len();
    for _ in 0..10 {
        h.n.status();
        tokio::time::sleep(2 * out_every / 10).await;
    }
    assert_eq!(cache.times(&work.dir).len(), before, "read again once signed in");
}

/// TestAccountsReadAcrossRestart (工单 #294): what an account showed is
/// kept: after a restart its name and last reading show at once, stale, and
/// it is not read again before it is due.
#[tokio::test]
#[cfg_attr(windows, ignore = "its agent is a shell script")]
async fn accounts_read_across_restart() {
    let dir = tempfile::tempdir().unwrap();
    let open = || {
        let claude = aide_provider::claude::Provider { binary: "/nonexistent/claude".into(), ..Default::default() };
        let mut ps = Providers::new();
        ps.insert("claude".into(), Arc::new(claude));
        let cfg = Config {
            data_dir: dir.path().to_path_buf(),
            log: Some(Arc::new(|_, _, _| {})),
            providers: ps,
            ..Default::default()
        };
        let n = Machine::open_for_test(cfg).unwrap().shared();
        n.load_agent_accounts();
        n
    };
    let n = open();
    let req = ChangeAgentAccountRequest {
        agent: "claude".into(),
        change: Some(Change::Add("副号".into())),
        ..Default::default()
    };
    let id = n.change_agent_account(&req).await.unwrap().account.id.clone();
    {
        let mut acc = n.acc();
        acc.acct_reads.clear();
        let seen =
            AccountSeen { sign_in: SIGNED_IN as i32, at: Some(SystemTime::now()), r#as: "side@example.com".into() };
        acc.accounts.get_mut("claude").unwrap().set_seen(&id, Some(seen));
        n.save_accounts_locked(&acc).unwrap();
    }
    let u: ClaudeUsage = usage_to_proto(&used("seven_day", 44.0, SystemTime::now() - Duration::from_secs(300)), None);
    let key = usage_key_of("claude", &account_key("claude", &id));
    n.st.set(&key, &buffa::Message::encode_to_vec(&u)).unwrap();
    n.close();

    let n = open();
    *n.m4_2.sources.lock().unwrap() = Sources { cache: Some(Arc::new(FakeCache::default())), ..Default::default() };
    let (row, due) = {
        let c = n.mu.lock().unwrap();
        let mut acc = n.acc();
        let x = acc.accounts["claude"].list[0].clone();
        let row = n.account_proto_locked(&c, &mut acc, "claude", &x);
        (row, n.next_account_locked(&c, &mut acc, SystemTime::now()).is_some())
    };
    assert!(
        row.signed_in_as == "side@example.com" && window(&row, "seven_day") == 44.0 && row.usage.stale,
        "after a restart: {row:?}"
    );
    assert!(!due, "due again at once");
    n.close();
}

/// `codexAccounts`: a Codex whose app server answers account/read and
/// account/rateLimits/read as the account in CODEX_HOME is: a file "email"
/// a ChatGPT sign-in with a week at the percent in "pct", "apikey" an API
/// key (no window), neither signed out; its normal folder is signed out.
const CODEX_ACCOUNTS: &str = r#"#!/bin/sh
d="$CODEX_HOME"
case "$d" in */accounts/codex/*) ;; *) d=/nonexistent;; esac
case "$1" in --version) echo "codex-cli 0.178.0"; exit;; login) if [ -f "$d/email" ]; then echo "Logged in using ChatGPT"; else echo "Not logged in"; fi; exit;; esac
while read req; do
  id=$(echo "$req" | sed 's/.*"id":\([0-9]*\).*/\1/')
  case "$req" in
  *'"account/read"'*)
    if [ -f "$d/email" ]; then echo '{"id":'$id',"result":{"account":{"type":"chatgpt","email":"'$(cat "$d/email")'","planType":"plus"},"requiresOpenaiAuth":true}}'
    elif [ -f "$d/apikey" ]; then echo '{"id":'$id',"result":{"account":{"type":"apiKey"},"requiresOpenaiAuth":true}}'
    else echo '{"id":'$id',"result":{"account":null,"requiresOpenaiAuth":true}}'; fi;;
  *'"account/rateLimits/read"'*)
    if [ -f "$d/pct" ]; then echo '{"id":'$id',"result":{"rateLimits":{"primary":{"usedPercent":'$(cat "$d/pct")',"windowDurationMins":10080,"resetsAt":1795678770},"secondary":null,"planType":"plus"}}}'
    else echo '{"id":'$id',"result":{"rateLimits":{"primary":null,"secondary":null}}}'; fi;;
  *) echo '{"id":'$id',"result":{}}';;
  esac
done
"#;

/// TestCodexAccountsReadEachTheirOwn (工单 #294): each Codex account not in
/// use says its own email and week, asked of Codex with its folder; one
/// signed in with an API key gives no usage, said so, and no name; the
/// system default, signed out, neither.
#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(windows, ignore = "its agent is a shell script")]
async fn codex_accounts_read_each_their_own() {
    let dir = tempfile::tempdir().unwrap();
    let codex =
        aide_provider::codex::Provider { binary: script(dir.path(), "codex", CODEX_ACCOUNTS), ..Default::default() };
    let h = harness_with(Limits::default_limits(), vec![("codex", Arc::new(codex))]);
    h.n.acc().acct_gap = Some(Duration::from_millis(10));
    let a1 = h.add_account("codex", "一号").await;
    let a2 = h.add_account("codex", "二号").await;
    let key = h.add_account("codex", "密钥").await;
    for (dir, file, v) in [
        (&a1.dir, "email", "one@example.com"),
        (&a1.dir, "pct", "12"),
        (&a2.dir, "email", "two@example.com"),
        (&a2.dir, "pct", "88"),
        (&key.dir, "apikey", ""),
    ] {
        std::fs::write(Path::new(dir).join(file), v).unwrap();
    }
    h.select_account("codex", &a1.id).await;
    // The machine reads plan usage.
    h.sources(|s| s.cache = Some(Arc::new(FakeCache::default())));
    let mut a = AgentStatus::default();
    wait_for("the accounts' readings", || {
        a = h.agent_row("codex");
        !a.checking
            && window(&account_row(&a, &a2.id), "seven_day") == 88.0
            && account_row(&a, &key.id).no_usage
            && account_row(&a, "").sign_in == SIGNED_OUT
    })
    .await;
    let (r2, rk, rd) = (account_row(&a, &a2.id), account_row(&a, &key.id), account_row(&a, ""));
    assert!(r2.signed_in_as == "two@example.com" && r2.usage.plan == "plus" && !r2.no_usage, "二号: {r2:?}");
    assert!(rk.signed_in_as.is_empty() && !rk.usage.is_set() && rk.sign_in == SIGNED_IN, "an API key: {rk:?}");
    assert!(!rd.usage.is_set() && rd.signed_in_as.is_empty() && !rd.no_usage, "the system default, signed out: {rd:?}");
    // The active one's usage: the agent's own, its check's (none asked
    // here); its name, which its check does not say, asked alone.
    let r1 = account_row(&a, &a1.id);
    assert!(
        window(&r1, "seven_day") != 88.0 && (!r1.usage.is_set() || r1.usage.source == "codex_check"),
        "another account's reading on the active one: {r1:?}"
    );
    wait_for("the active one's name", || account_row(&h.agent_row("codex"), &a1.id).signed_in_as == "one@example.com")
        .await;
}

/// TestAntigravityAccountsReadEachTheirOwn (工单 #294): each Antigravity
/// account not in use says its own plan usage, its server's /usage asked
/// with its folder; its server names no account, so none is said.
#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(windows, ignore = "its agent is a shell script")]
async fn antigravity_accounts_read_each_their_own() {
    let w = account_world(
        "export FAKE_ACP_AGENT_VERSION=1.5.2 FAKE_ACP_AGY_STORE=\"$GEMINI_HOME\" \
         FAKE_ACP_USAGE=\"$(cat \"$GEMINI_HOME/usage\" 2>/dev/null)\"",
    );
    let h = &w.h;
    h.n.acc().acct_gap = Some(Duration::from_millis(10));
    let one = h.add_account(AGY, "一号").await;
    let two = h.add_account(AGY, "二号").await;
    for (dir, left) in [(&one.dir, "90"), (&two.dir, "40")] {
        keep_sign_in(Path::new(dir), "oauth-personal");
        let usage =
            format!("### Quota Limits\n- **Gemini Models**\n  - **Weekly Limit Remaining:** {left}% remaining\n");
        std::fs::write(Path::new(dir).join("usage"), usage).unwrap();
    }
    h.n.discover_all().await;
    h.sources(|s| s.cache = Some(Arc::new(FakeCache::default()))); // the machine reads plan usage
    let mut a = AgentStatus::default();
    let both = |a: &AgentStatus| account_row(a, &one.id).usage.is_set() && account_row(a, &two.id).usage.is_set();
    let deadline = Instant::now() + Duration::from_secs(90);
    while !both(&a) {
        assert!(Instant::now() < deadline, "the accounts' readings: {:?}", a.accounts);
        tokio::time::sleep(Duration::from_millis(50)).await;
        a = h.agent_row(AGY);
    }
    let (r1, r2) = (account_row(&a, &one.id), account_row(&a, &two.id));
    assert!(r1.usage.windows.len() == 1 && r2.usage.windows.len() == 1, "{r1:?} {r2:?}");
    assert_ne!(r1.usage.windows[0].utilization, r2.usage.windows[0].utilization, "each its own");
    assert!(
        r1.usage.windows[0].label == "Gemini Models"
            && r1.signed_in_as.is_empty()
            && r2.signed_in_as.is_empty()
            && r1.sign_in == SIGNED_IN,
        "its rows: {r1:?} {r2:?}"
    );
}
