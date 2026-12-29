//! Coding agents signed in, tested and updated from Aide: agentlogin_test.go,
//! acplogin_test.go, relogin_test.go, testsignin_test.go,
//! agentupdate_test.go and agentupdatestop_test.go.

use std::path::Path;
use std::sync::atomic::AtomicUsize;

use aide_identity::pb::AgentDefaults;
use aide_proto::aide::machine::v1::{AgentLogin, AgentLoginState as State, AgentStatus, AgentUpdate, AgentUpdateState};

use super::accounts_tests::{account_world, script};
use super::*;
use crate::agentlogin::{LOGIN_NO_URL, LOGIN_URL_WAIT_MS};

const AGY: &str = "antigravity";
const WAITING_LOGIN: State = State::AGENT_LOGIN_STATE_WAITING;
const SUCCEEDED: State = State::AGENT_LOGIN_STATE_SUCCEEDED;
const FAILED: State = State::AGENT_LOGIN_STATE_FAILED;
const CANCELLED: State = State::AGENT_LOGIN_STATE_CANCELLED;

/// The address the stand-in prints (a placeholder host).
const LOGIN_ADDRESS: &str = "https://sign-in.example/oauth/authorize?code=true&client_id=x&state=abc";

/// A stand-in Claude Code (工单 #118): signed in while signed-in is beside
/// it, as the account in email (工单 #238); `auth logout` signs it out
/// (failing while logout-fails is there), noted in log; `auth login` does
/// what mode says: "url" prints its address as the real one does when no
/// browser opens, then reads the code and signs in only with "good-code";
/// "silent" prints nothing and waits, as one whose browser opened on a
/// desktop nobody sees; "ok" signs in at once, as the account in
/// next-email.
const FAKE_CLAUDE: &str = r#"#!/bin/sh
cd "$(dirname "$0")" || exit 1
case "$*" in
--version) echo '2.1.330 (Claude Code)' ;;
'auth status')
  in=false; [ -f signed-in ] && in=true
  printf '{"loggedIn":%s,"authMethod":"claude.ai","email":"%s"}\n' "$in" "$(cat email 2>/dev/null)" ;;
'auth logout')
  if [ -f logout-fails ]; then echo "Couldn't log out: network unreachable" >&2; exit 1; fi
  rm -f signed-in; echo "$*" >> log ;;
'auth login')
  echo "$*" >> log
  case "$(cat mode)" in
  ok) mv next-email email; : > signed-in ;;
  url)
    printf "Opening browser to sign in…\nBrowser didn't open? Use the url below to sign in (c to copy)\n\n"
    printf '%s\n\nPaste code here if prompted > ' 'ADDRESS'
    read -r code
    if [ "$code" != good-code ]; then echo 'OAuth error: Invalid code' >&2; exit 1; fi
    : > signed-in; echo 'Login successful.' ;;
  silent) exec sleep 60 ;;
  esac ;;
esac
"#;

/// A machine with the stand-in, in its folder.
struct Claude {
    h: Harness,
    dir: tempfile::TempDir,
}

impl Claude {
    fn new() -> Claude {
        let dir = tempfile::tempdir().unwrap();
        let binary = script(dir.path(), "claude", &FAKE_CLAUDE.replace("ADDRESS", LOGIN_ADDRESS));
        let p = aide_provider::claude::Provider { binary, ..Default::default() };
        let h =
            harness_with(Limits::default_limits(), vec![("claude", Arc::new(p) as Arc<dyn aide_provider::Provider>)]);
        Claude { h, dir }
    }

    fn file(&self, name: &str, text: &str) {
        std::fs::write(self.dir.path().join(name), text).unwrap();
    }

    fn remove(&self, name: &str) {
        std::fs::remove_file(self.dir.path().join(name)).unwrap();
    }
}

impl Harness {
    async fn login(&self, agent: &str, cancel: bool, code: &str, relogin: bool) -> Result<AgentLogin> {
        Ok(self.n.start_agent_login_to(agent, "", cancel, code, relogin).await?.unwrap_or_default())
    }

    /// `loginUntil`: waits for agent's sign-in from Aide to be as ok says.
    async fn login_until(&self, agent: &str, what: &str, ok: impl Fn(&AgentLogin) -> bool) -> AgentLogin {
        let mut last = None;
        let deadline = Instant::now() + Duration::from_secs(60);
        while Instant::now() < deadline {
            last = Machine::login_of_locked(&self.n.acc(), agent);
            if let Some(l) = last.as_ref().filter(|l| ok(l)) {
                return l.clone();
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("{what}: {last:?}");
    }

    /// agent's row as another client sees it.
    fn clients_row(&self, agent: &str) -> AgentStatus {
        self.n.status_for(Some(&self.p)).agents.into_iter().find(|a| a.name == agent).unwrap()
    }

    fn default_model(&self, agent: &str, model: &str) {
        let d = AgentDefaults { agent: agent.into(), model: model.into(), ..Default::default() };
        self.n.mu.lock().unwrap().defaults.insert(agent.into(), d);
    }
}

/// TestClaudeLoginByAddress (工单 #118): a sign-in from Aide never claims a
/// browser it cannot see. It hands the owner the address Claude Code
/// printed (only the owner: an agent's view of the machine has none), takes
/// back the code the page showed, gives it to the sign-in, and is signed in
/// only when Claude Code then says so; a wrong code fails, said why; one
/// that prints no address is stopped and failed in time, said why, not left
/// waiting; a code with no sign-in under way is refused.
#[tokio::test]
async fn claude_login_by_address() {
    let c = Claude::new();
    let h = &c.h;
    crate::wait_checked(h.n.check_agents_on_purpose()).await;
    h.login("claude", false, "good-code", false).await.expect_err("a code with no sign-in under way was taken");

    // A wrong code: failed, in its own words.
    c.file("mode", "url");
    h.login("claude", false, "", false).await.unwrap();
    let l = h.login_until("claude", "its address", |l| !l.url.is_empty()).await;
    assert!(l.state == WAITING_LOGIN && l.url == LOGIN_ADDRESS && !l.code_sent, "waiting for the owner: {l:?}");
    // The owner's alone: an agent's view of the machine carries no sign-in.
    let mine = h.agent_row("claude");
    assert_eq!(mine.login.url, LOGIN_ADDRESS, "the owner's view");
    let theirs = h.clients_row("claude");
    assert!(!theirs.login.is_set(), "a client sees the sign-in: {theirs:?}");
    assert!(h.login("claude", false, "bad-code", false).await.unwrap().code_sent, "code given");
    h.login_until("claude", "failed", |l| l.state == FAILED && l.detail.contains("Invalid code")).await;

    // The right code: signed in, as Claude Code itself then says.
    h.login("claude", false, "", false).await.unwrap();
    h.login_until("claude", "its address again", |l| l.state == WAITING_LOGIN && !l.url.is_empty()).await;
    h.login("claude", false, "  good-code \n", false).await.unwrap();
    h.login_until("claude", "signed in", |l| l.state == SUCCEEDED && l.url.is_empty()).await;
    assert!(h.n.discover_all().await["claude"].logged_in, "not signed in after the sign-in succeeded");

    // No address printed: stopped and failed within its wait, said why.
    c.remove("signed-in");
    c.file("mode", "silent");
    let was = LOGIN_URL_WAIT_MS.swap(1000, AtomicOrdering::SeqCst);
    let started = h.login("claude", false, "", false).await;
    LOGIN_URL_WAIT_MS.store(was, AtomicOrdering::SeqCst);
    started.unwrap();
    h.login_until("claude", "failed without an address", |l| l.state == FAILED && l.detail == LOGIN_NO_URL).await;

    // Cancelled while it waits for the code: cancelled, the process ended.
    c.file("mode", "url");
    h.login("claude", false, "", false).await.unwrap();
    h.login_until("claude", "its address to cancel", |l| l.state == WAITING_LOGIN && !l.url.is_empty()).await;
    h.login("claude", true, "", false).await.unwrap();
    h.login_until("claude", "cancelled", |l| l.state == CANCELLED).await;
}

/// TestClaudeRelogin (工单 #238): Claude Code's entry says the account it is
/// signed in to, as `claude auth status` says it (the owner's devices
/// only); a relogin signs it out (`claude auth logout`) and in afresh, and
/// once it is, its models are read again and the machine's default model,
/// no longer offered, is said gone at once. A sign-out that fails starts no
/// sign-in and leaves it as it was, said why.
#[tokio::test]
async fn claude_relogin() {
    let c = Claude::new();
    let h = &c.h;
    c.file("signed-in", "");
    c.file("email", "first@example.com");
    c.file("mode", "ok");
    crate::wait_checked(h.n.check_agents_on_purpose()).await;
    let a = h.agent_row("claude");
    assert!(
        a.signed_in_as == "first@example.com" && a.capabilities.relogin,
        "the owner's view: {:?}, {:?}",
        a.signed_in_as,
        a.capabilities
    );
    assert_eq!(h.clients_row("claude").signed_in_as, "", "a client sees the owner's account");

    // Its sign-out fails: nothing started, still signed in, said why.
    c.file("logout-fails", "");
    let e = h.login("claude", false, "", true).await.expect_err("a sign-out that failed");
    assert!(
        aide_peer::reason::of(&e) == "logout_failed" && crate::text(&e).contains("network unreachable"),
        "a sign-out that failed: {e:?}"
    );
    assert!(c.dir.path().join("signed-in").exists(), "signed out by a sign-out that failed");
    c.remove("logout-fails");

    h.default_model("claude", "claude-retired-9");
    c.file("next-email", "second@example.com");
    let st = h.login("claude", false, "", true).await.unwrap();
    assert!(st.state == WAITING_LOGIN && st.relogin, "relogin started: {st:?}");
    let l = h.login_until("claude", "signed in again", |l| l.state == SUCCEEDED).await;
    assert!(l.relogin && l.model_gone == "claude-retired-9" && !l.models_stale, "after the relogin: {l:?}");
    let log = std::fs::read_to_string(c.dir.path().join("log")).unwrap();
    assert_eq!(log, "auth logout\nauth login\n", "ran");
    let a = h.agent_row("claude");
    assert!(a.signed_in_as == "second@example.com" && a.logged_in, "after the relogin: {a:?}");

    // A default the new account still offers is not said gone.
    h.default_model("claude", "opus");
    c.file("next-email", "third@example.com");
    h.login("claude", false, "", true).await.unwrap();
    let all_there = |l: &AgentLogin| l.state == SUCCEEDED && l.model_gone.is_empty() && !l.models_stale;
    h.login_until("claude", "signed in a third time", all_there).await;
}

/// The stand-in Antigravity server's settings, read as it starts: the file
/// env beside it.
const FROM_ENV: &str = r#"d=$(dirname "$0"); [ -f "$d/env" ] && . "$d/env""#;

fn running(pid: i32) -> bool {
    unsafe { libc::kill(pid, 0) == 0 }
}

/// TestAntigravityLoginFromAide (工单 #183): Antigravity's ACP server signs
/// in from Aide: the address it prints goes to the owner's devices, it
/// takes no code (it finishes in the browser), it can be cancelled, and
/// once its server took the sign-in the agent is signed in.
#[tokio::test]
async fn antigravity_login_from_aide() {
    let w = account_world(FROM_ENV);
    let h = &w.h;
    let env = |text: &str| std::fs::write(w._dir.path().join("env"), text).unwrap();
    // Prints its address, then waits for the owner.
    env("echo $$ >>\"$d/pids\"\nexport FAKE_ACP_AUTH_WAIT=1\n");
    crate::wait_checked(h.n.check_agents(false, crate::AGENTS_ONCE)).await;

    let st = h.login(AGY, false, "", false).await.unwrap();
    assert!(st.state == WAITING_LOGIN && st.no_code, "start: {st:?}");
    h.login_until(AGY, "its address", |l| l.url == "https://example.test/login").await;
    let e = h.login(AGY, false, "a-code", false).await.expect_err("a code");
    assert_eq!((&*aide_peer::reason::of(&e), e.code), ("login_no_code", ErrorCode::FailedPrecondition), "{e:?}");
    let pids = std::fs::read_to_string(w._dir.path().join("pids")).unwrap();
    let server: i32 = pids.lines().last().unwrap().parse().unwrap();
    assert!(running(server), "its server");
    h.login(AGY, true, "", false).await.unwrap();
    h.login_until(AGY, "cancelled", |l| l.state == CANCELLED).await;
    assert!(!running(server), "cancelled, its server still running");

    env("export FAKE_ACP_AUTH_WAIT=0\n"); // the owner signs in at once
    h.login(AGY, false, "", false).await.unwrap();
    h.login_until(AGY, "signed in", |l| l.state == SUCCEEDED).await;
    {
        let c = h.n.mu.lock().unwrap();
        let i = &c.infos[AGY];
        assert!(i.logged_in && !i.login_unconfirmed, "after signing in: {i:?}");
    }
    let a = h.agent_row(AGY);
    assert!(a.login.state == SUCCEEDED && a.capabilities.login_in_aide, "its status: {a:?}");
}

/// TestAntigravityRelogin (工单 #238): Antigravity's ACP server names no
/// account (signed_in_as stays ""); a relogin signs it out with ACP's
/// logout and in afresh with authenticate, then reads the models the new
/// account offers from a session that is never prompted and is taken out of
/// the server's records again; the machine's default model no longer
/// offered is said gone. A server that offers no logout is not claimed to
/// relogin, and one asked to anyway fails, said why, still signed in.
/// (Here in an account of its own, so that where its server keeps its
/// records is told to it and to Aide alike.)
#[tokio::test]
async fn antigravity_relogin() {
    let w = account_world(&format!(
        "{FROM_ENV}\nexport FAKE_ACP_AUTH_WAIT=0 FAKE_ACP_CONFIG=1 FAKE_ACP_AGY_STORE=\"$GEMINI_HOME\" FAKE_ACP_LOG=\"$d/methods.log\""
    ));
    let h = &w.h;
    let env = |text: &str| std::fs::write(w._dir.path().join("env"), text).unwrap();
    let log = w._dir.path().join("methods.log");
    env("export FAKE_ACP_MODELS=gemini-neon,gemini-hydrogen FAKE_ACP_LOGOUT=1\n");
    crate::wait_checked(h.n.check_agents(false, crate::AGENTS_ONCE)).await;
    let work = h.add_account(AGY, "work").await;
    h.select_account(AGY, &work.id).await;
    h.agent_status(AGY).await;
    h.login(AGY, false, "", false).await.unwrap();
    h.login_until(AGY, "signed in", |l| l.state == SUCCEEDED).await;
    let a = h.agent_row(AGY);
    assert!(
        a.logged_in && a.signed_in_as.is_empty() && a.capabilities.relogin,
        "signed in as {:?}, {:?}",
        a.signed_in_as,
        a.capabilities
    );

    // Another account, which offers hydrogen alone (neon taken away).
    h.default_model(AGY, "gemini-neon");
    env("export FAKE_ACP_MODELS=gemini-hydrogen FAKE_ACP_LOGOUT=1\n");
    let _ = std::fs::remove_file(&log);
    let st = h.login(AGY, false, "", true).await.unwrap();
    assert!(st.relogin && st.no_code, "relogin started: {st:?}");
    let l = h.login_until(AGY, "signed in again", |l| l.state == SUCCEEDED).await;
    assert!(l.relogin && l.model_gone == "gemini-neon" && !l.models_stale, "after the relogin: {l:?}");
    // Its check follows (initialize again); nothing is ever prompted.
    let ran = std::fs::read_to_string(&log).unwrap().split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        ran.starts_with("initialize logout authenticate session/new") && !ran.contains("prompt"),
        "its methods: {ran:?}"
    );
    let known = h.agent_row(AGY).model_catalogs.into_iter().rfind(|c| c.state == "known").expect("known models");
    assert_eq!(known.models.iter().map(|m| &*m.id).collect::<Vec<_>>(), ["gemini-hydrogen"], "the models read again");
    let kept = Path::new(&work.dir).join("antigravity-acp/conversations");
    let left: Vec<_> = std::fs::read_dir(&kept).into_iter().flatten().flatten().map(|e| e.path()).collect();
    assert!(left.is_empty(), "the session the models were read from left in its records: {left:?}");

    // Its server offers no logout: not claimed, and refused if asked.
    env("export FAKE_ACP_MODELS=gemini-hydrogen\n");
    crate::wait_checked(h.n.check_agents_on_purpose()).await;
    let caps = h.agent_row(AGY).capabilities;
    assert!(!caps.relogin, "relogin claimed without a logout: {caps:?}");
    h.login(AGY, false, "", true).await.unwrap();
    let no_logout = |l: &AgentLogin| l.state == FAILED && l.detail.contains(aide_provider::acp::NO_LOGOUT);
    h.login_until(AGY, "failed without a logout", no_logout).await;
    assert!(h.agent_row(AGY).logged_in, "signed out by a relogin its server could not do");
    // Codex has no relogin from Aide.
    let e = h.login("codex", false, "", true).await.expect_err("codex");
    assert_eq!(e.code, ErrorCode::Unimplemented);
}

/// `testTurn`: an ACP-like agent (its check cannot tell its sign-in) whose
/// test turn answers, or fails as not logged in.
struct TestTurn {
    signed_out: bool,
}

#[async_trait::async_trait]
impl aide_provider::Provider for TestTurn {
    fn name(&self) -> String {
        "acplike".into()
    }
    async fn discover(&self, _: aide_provider::Check) -> aide_provider::Info {
        aide_provider::Info {
            name: "acplike".into(),
            available: true,
            version: "1.0.0".into(),
            login_unconfirmed: true,
            ..Default::default()
        }
    }
    async fn start(
        &self,
        mut spec: aide_provider::StartSpec,
    ) -> std::result::Result<aide_provider::Started, aide_provider::Error> {
        if self.signed_out {
            return Err(aide_provider::fail(FailureKind::FAILURE_KIND_AUTH, "authenticate: not logged in"));
        }
        spec.prompt = "say 4".into();
        aide_provider::fake::Provider.start(spec).await
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// TestRunTestShowsSignIn (工单 #180): Run Test is a turn too, so what it
/// shows of an ACP agent's sign-in stands as a session's does (one that
/// answered makes it signed in, one that failed "not logged in" signed
/// out), not "unconfirmed" until a real task runs.
#[tokio::test]
async fn run_test_shows_sign_in() {
    for signed_out in [false, true] {
        let agent = Arc::new(TestTurn { signed_out }) as Arc<dyn aide_provider::Provider>;
        let h = harness_with(Limits::default_limits(), vec![("acplike", agent)]);
        crate::wait_checked(h.n.check_agents(true, Duration::ZERO)).await;
        h.n.test_agent("acplike").await.unwrap();
        crate::wait_checked(h.n.check_agents(true, Duration::ZERO)).await; // and through the next check
        let i = h.n.mu.lock().unwrap().infos["acplike"].clone();
        assert!(i.logged_in != signed_out && !i.login_unconfirmed, "signed out {signed_out}: after Run Test {i:?}");
    }
}

/// `updatingAgent`: an agent whose CLI, a script in its folder, updates
/// itself; what its release channel says is the test's.
struct Updating {
    dir: tempfile::TempDir,
    latest: StdMutex<std::result::Result<String, String>>,
    asked: AtomicUsize,
}

impl Updating {
    fn new(version: &str, latest: &str, text: &str) -> Arc<Updating> {
        let dir = tempfile::tempdir().unwrap();
        script(dir.path(), "agent", text);
        std::fs::write(dir.path().join("version"), version).unwrap();
        Arc::new(Updating { dir, latest: StdMutex::new(Ok(latest.into())), asked: AtomicUsize::new(0) })
    }

    fn script(&self) -> String {
        self.dir.path().join("agent").to_string_lossy().into_owned()
    }

    fn channel(&self, says: std::result::Result<&str, &str>) {
        *self.latest.lock().unwrap() = says.map(Into::into).map_err(Into::into);
    }
}

#[async_trait::async_trait]
impl aide_provider::Provider for Updating {
    fn name(&self) -> String {
        "codex".into()
    }
    async fn discover(&self, _: aide_provider::Check) -> aide_provider::Info {
        let version = std::fs::read_to_string(self.dir.path().join("version")).unwrap();
        aide_provider::Info {
            name: "codex".into(),
            available: true,
            version: version.trim().into(),
            logged_in: true,
            ..Default::default()
        }
    }
    async fn start(
        &self,
        _: aide_provider::StartSpec,
    ) -> std::result::Result<aide_provider::Started, aide_provider::Error> {
        unreachable!()
    }
    fn as_updater(&self) -> Option<&dyn aide_provider::Updater> {
        Some(self)
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

#[async_trait::async_trait]
impl aide_provider::Updater for Updating {
    async fn latest_release(&self) -> std::result::Result<String, aide_provider::Error> {
        self.asked.fetch_add(1, AtomicOrdering::SeqCst);
        self.latest.lock().unwrap().clone().map_err(aide_provider::Error::new)
    }
    fn update_command(&self) -> (String, Vec<String>) {
        (self.script(), vec!["update".into()])
    }
}

/// TestAgentUpdate (工单 #178): an agent's status says whether a newer
/// release is out, unknown when its channel cannot tell; its own updater is
/// run, its exit code and output passed through, and its version read back.
#[tokio::test]
async fn agent_update() {
    let a = Updating::new(
        "2.1.300\n",
        "2.1.330",
        r#"#!/bin/sh
d=$(dirname "$0")
echo "Checking for updates…"
echo "warning: a slow mirror" >&2
code=$(cat "$d/exit")
[ "$code" = 0 ] && echo 2.1.330 > "$d/version" && echo "Updated to 2.1.330"
exit "$code"
"#,
    );
    let exit = |code: &str| std::fs::write(a.dir.path().join("exit"), code).unwrap();
    let h = harness_with(Limits::default_limits(), vec![("codex", a.clone() as Arc<dyn aide_provider::Provider>)]);
    let n = &h.n;
    let update = || -> AgentUpdate { h.agent_row("codex").update.into_option().unwrap_or_default() };
    let check = async || crate::wait_checked(n.check_agents(true, Duration::ZERO)).await;
    let on_purpose = async || crate::wait_checked(n.check_agents_on_purpose()).await;

    check().await;
    let u = update();
    assert!(u.state == AgentUpdateState::AGENT_UPDATE_STATE_AVAILABLE && u.latest == "2.1.330", "a newer one: {u:?}");
    check().await; // passive, asked within RELEASE_EVERY: not asked again
    assert_eq!(a.asked.load(AtomicOrdering::SeqCst), 1, "channel asked");
    a.channel(Err("npm registry: dial tcp: no route to host"));
    on_purpose().await;
    let u = update();
    assert!(
        u.state == AgentUpdateState::AGENT_UPDATE_STATE_UNKNOWN && u.detail.contains("no route to host"),
        "the channel down: {u:?}"
    );
    a.channel(Ok("<html>"));
    on_purpose().await;
    let u = update();
    assert!(
        u.state == AgentUpdateState::AGENT_UPDATE_STATE_UNKNOWN && u.detail.contains("unrecognized release"),
        "an unreadable release: {u:?}"
    );
    a.channel(Ok("2.1.330"));
    on_purpose().await;

    // A failed update: its exit code said, its output passed through, the version as it was.
    exit("3");
    let res = n.update_agent("codex").await.unwrap();
    assert!(
        !res.succeeded
            && res.message.ends_with("update exited with code 3")
            && res.output.contains("Checking for updates…")
            && res.output.contains("warning: a slow mirror")
            && res.version.is_empty(),
        "a failed update: {res:?}"
    );
    assert_eq!(update().state, AgentUpdateState::AGENT_UPDATE_STATE_AVAILABLE, "after a failed update");

    // One that succeeds: the new version read back, and nothing newer out.
    exit("0");
    let res = n.update_agent("codex").await.unwrap();
    assert!(
        res.succeeded
            && res.version == "2.1.330"
            && res.output.contains("Updated to 2.1.330")
            && res.command == a.script() + " update",
        "an update: {res:?}"
    );
    let row = h.agent_row("codex");
    assert!(
        row.version == "2.1.330" && row.update.state == AgentUpdateState::AGENT_UPDATE_STATE_CURRENT,
        "after the update: {row:?}"
    );

    // An agent with no updater of its own: none run, and no update check.
    n.update_agent("deepseek").await.expect_err("updated an agent with no updater");
}

/// TestM02UpdateStopsWholeAndOutlivesItsCaller: an updater past its time
/// stops with everything it started (an installer holding its output open),
/// and the agent is no longer said to be updating; a caller that goes away
/// leaves the update to finish, not killed half way (工单 #239 M-02).
#[tokio::test]
async fn update_stops_whole_and_outlives_its_caller() {
    let a = Updating::new(
        "1.0.0\n",
        "1.0.1",
        r#"#!/bin/sh
d=$(dirname "$0")
echo downloading
if [ -f "$d/slow" ]; then sleep 60 & wait; fi
sleep 1
echo 1.0.1 > "$d/version"
echo installed
"#,
    );
    let h = harness_with(Limits::default_limits(), vec![("codex", a.clone() as Arc<dyn aide_provider::Provider>)]);
    crate::wait_checked(h.n.check_agents(true, Duration::ZERO)).await;

    // Past its time, an installer child holding the output.
    std::fs::write(a.dir.path().join("slow"), "").unwrap();
    h.n.acc().update_timeout = Some(Duration::from_millis(500));
    let at = Instant::now();
    let res = h.n.update_agent("codex").await.unwrap();
    assert!(
        !res.succeeded && res.message.contains("stopped after") && at.elapsed() < Duration::from_secs(30),
        "after {:?}: {res:?}",
        at.elapsed()
    );
    assert!(h.n.acc().updating.is_empty(), "still said to be updating");

    // The caller gives up half way: the update goes on to its end.
    std::fs::remove_file(a.dir.path().join("slow")).unwrap();
    h.n.acc().update_timeout = None;
    let gone = tokio::time::timeout(Duration::from_millis(300), h.n.update_agent("codex")).await;
    assert!(gone.is_err(), "the caller did not give up: {gone:?}");
    wait_for("the update's end", || h.agent_row("codex").version == "1.0.1").await;
}
