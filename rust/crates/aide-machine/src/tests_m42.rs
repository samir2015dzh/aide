//! M4.2's tests, after the Go ones (claudeusage_test.go,
//! agentaccounts_test.go, agentaccounts_race_test.go, accountusage_test.go).

use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use aide_proto::aide::machine::v1::{
    AgentAccountLabel, AgentAccountSignIn, ChangeAgentAccountRequest, change_agent_account_request::Change,
};
use aide_proto::aide::session::v1::FailureKind;
use aide_provider::claude::{CACHE_NONE, CLI_SESSION_ONLY, Usage, Window};
use aide_provider::{Home, Homed, Info, PlanUsage, Provider, StartSpec, Started, USAGE_FAILED, USAGE_NONE};

use crate::Machine;
use crate::agentaccounts::{account_dir, account_key, login_command};
use crate::claudeusage::{CacheUsageSource, CliUsageSource, Sources, UsageFuture, UsageSource, fetched_at};
use crate::machine::{Providers, test_machine, test_machine_with};

/// A coding agent that takes an account folder (Antigravity's, Codex's).
#[derive(Default)]
struct HomedAgent {
    name: String,
    home: Home,
    info: Mutex<Info>,
}

#[async_trait::async_trait]
impl Provider for HomedAgent {
    fn name(&self) -> String {
        self.name.clone()
    }
    async fn discover(&self, _c: aide_provider::Check) -> Info {
        self.info.lock().unwrap().clone()
    }
    async fn start(&self, _spec: StartSpec) -> Result<Started, aide_provider::Error> {
        Err(aide_provider::Error::new("not here"))
    }
    fn as_homed(&self) -> Option<&dyn Homed> {
        Some(self)
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

impl Homed for HomedAgent {
    fn home_var(&self) -> String {
        "GEMINI_HOME".into()
    }
    fn set_home(&self, dir: &str) {
        self.home.set_home(dir)
    }
    fn home_dir(&self) -> String {
        self.home.home_dir()
    }
}

fn agent(name: &str) -> Arc<HomedAgent> {
    let a = HomedAgent { name: name.into(), ..Default::default() };
    *a.info.lock().unwrap() = Info { name: name.into(), available: true, logged_in: true, ..Default::default() };
    Arc::new(a)
}

fn providers(a: &Arc<HomedAgent>) -> Providers {
    let mut p = Providers::new();
    p.insert(a.name.clone(), a.clone() as Arc<dyn Provider>);
    p
}

async fn change(
    n: &Arc<Machine>,
    agent: &str,
    c: Change,
) -> crate::Result<aide_proto::aide::machine::v1::AgentAccount> {
    let req = ChangeAgentAccountRequest { agent: agent.into(), change: Some(c), ..Default::default() };
    Ok(n.change_agent_account(&req).await?.account.into_option().unwrap_or_default())
}

fn reason_of(e: &crate::Error) -> String {
    aide_peer::reason::of(e)
}

// TestAccountsAreKept (工单 #191): an account is added with its own empty
// folder under the data folder, renamed, selected, and all of it is kept
// across a restart, the agent pointed at the active one's folder again; a
// label must be one short line, and an agent that takes no folder takes no
// accounts.
#[tokio::test]
async fn accounts_are_kept() {
    let a = agent("antigravity");
    let (dir, n) = test_machine_with(providers(&a));
    let x = change(&n, "antigravity", Change::Add("Work".into())).await.unwrap();
    assert_eq!(x.label, "Work");
    let folder = n.accounts_root().join("antigravity").join(&x.id);
    assert!(folder.is_dir(), "no folder for the account at {folder:?}");
    assert_eq!(x.dir, folder.to_string_lossy());
    let r = change(
        &n,
        "antigravity",
        Change::Rename(Box::new(AgentAccountLabel { id: x.id.clone(), label: "Job".into(), ..Default::default() })),
    )
    .await
    .unwrap();
    assert_eq!(r.label, "Job");
    for bad in ["", "   ", "two\nlines", &"x".repeat(41)] {
        let e = change(&n, "antigravity", Change::Add(bad.into())).await.unwrap_err();
        assert_eq!(reason_of(&e), "account_label", "{bad:?}");
    }
    let e = change(&n, "gemini", Change::Add("x".into())).await.unwrap_err();
    assert_eq!(reason_of(&e), "account_agent");

    change(&n, "antigravity", Change::Select(x.id.clone())).await.unwrap();
    assert_eq!(a.home_dir(), folder.to_string_lossy());
    assert_eq!(n.active_account("antigravity"), x.id);
    // The status lists the system default first, then the account, active.
    let st = n.status();
    let s = st.agents.iter().find(|s| s.name == "antigravity");
    if let Some(s) = s {
        assert_eq!(s.active_account, x.id);
        assert_eq!(s.account_variable, "GEMINI_HOME");
        assert_eq!(s.accounts.iter().map(|x| x.id.clone()).collect::<Vec<_>>(), ["".to_string(), x.id.clone()]);
    }
    n.close();

    // Kept across a restart: the agent pointed at its folder again.
    a.set_home("");
    let n2 = Machine::open_for_test(crate::Config {
        data_dir: dir.path().to_path_buf(),
        log: Some(Arc::new(|_, _, _| {})),
        providers: providers(&a),
        ..Default::default()
    })
    .unwrap()
    .shared();
    n2.load_agent_accounts();
    assert_eq!(n2.active_account("antigravity"), x.id);
    assert_eq!(a.home_dir(), folder.to_string_lossy());
    let acc = n2.acc();
    assert_eq!(acc.accounts["antigravity"].list[0].label, "Job");
}

// TestRemoveDeletesOnlyItsFolder (工单 #191): removing an account deletes
// the folder Aide made for it and nothing else (not what a link in it
// points to); the active one is not removed, nor a missing one.
#[tokio::test]
async fn remove_deletes_only_its_folder() {
    let a = agent("antigravity");
    let (_dir, n) = test_machine_with(providers(&a));
    let x = change(&n, "antigravity", Change::Add("Work".into())).await.unwrap();
    let y = change(&n, "antigravity", Change::Add("Home".into())).await.unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("keep"), "keep").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(outside.path(), std::path::Path::new(&x.dir).join("link")).unwrap();
    change(&n, "antigravity", Change::Select(y.id.clone())).await.unwrap();
    let e = change(&n, "antigravity", Change::Remove(y.id.clone())).await.unwrap_err();
    assert_eq!(reason_of(&e), "account_active");
    let e = change(&n, "antigravity", Change::Remove("0123456789abcdef".into())).await.unwrap_err();
    assert_eq!(reason_of(&e), "account_missing");
    let e = change(&n, "antigravity", Change::Remove("../../x".into())).await.unwrap_err();
    assert_eq!(reason_of(&e), "account_missing");
    change(&n, "antigravity", Change::Remove(x.id.clone())).await.unwrap();
    assert!(!std::path::Path::new(&x.dir).exists());
    assert!(outside.path().join("keep").exists(), "what a link in it points to was deleted");
    assert!(std::path::Path::new(&y.dir).is_dir());
}

// TestRemoveRefusedWhileSessionStarts (工单 #191): an account a process is
// starting with is not removed under it; once let go, it is, and a process
// of it is refused after: its folder went with it.
#[tokio::test]
async fn remove_refused_while_held() {
    let a = agent("antigravity");
    let (_dir, n) = test_machine_with(providers(&a));
    let x = change(&n, "antigravity", Change::Add("Work".into())).await.unwrap();
    let env = n.account_env("antigravity", &x.id).unwrap();
    assert_eq!(env.env, [format!("GEMINI_HOME={}", x.dir)]);
    let e = change(&n, "antigravity", Change::Remove(x.id.clone())).await.unwrap_err();
    assert_eq!(reason_of(&e), "account_in_use");
    drop(env);
    change(&n, "antigravity", Change::Remove(x.id.clone())).await.unwrap();
    let Err(e) = n.account_env("antigravity", &x.id) else { panic!("an account removed gave its folder") };
    assert_eq!(e.failure().map(|f| f.kind), Some(FailureKind::FAILURE_KIND_START_FAILED));
    // The system default takes nothing.
    assert!(n.account_env("antigravity", "").unwrap().env.is_empty());
}

// TestStaleCheckNotTakenForNewAccount (工单 #191): a check that began under
// one account and ended after another was selected (back to the same one
// included) is not taken.
#[tokio::test]
async fn stale_check_not_taken() {
    let a = agent("antigravity");
    let (_dir, n) = test_machine_with(providers(&a));
    let x = change(&n, "antigravity", Change::Add("Work".into())).await.unwrap();
    let c = n.account_now("antigravity");
    assert_eq!(c.key, "antigravity");
    assert!(n.still(&c));
    change(&n, "antigravity", Change::Select(x.id.clone())).await.unwrap();
    assert!(!n.still(&c));
    let c2 = n.account_now("antigravity");
    assert_eq!(c2.key, account_key("antigravity", &x.id));
    change(&n, "antigravity", Change::Select(String::new())).await.unwrap();
    assert!(!n.still(&c), "back to the same account: still another check's");
    assert!(!n.still(&c2));
}

#[test]
fn account_dirs_and_commands() {
    let root = std::path::Path::new("/data/accounts");
    assert!(account_dir(root, "codex", "0123456789abcdef").is_ok());
    for (agent, id) in [
        ("codex", "../x"),
        ("codex", "0123456789ABCDEF"),
        ("", "0123456789abcdef"),
        ("../x", "0123456789abcdef"),
        ("a.b", "0123456789abcdef"),
    ] {
        assert!(account_dir(root, agent, id).is_err(), "{agent} {id}");
    }
    assert_eq!(login_command("codex", "/a/b'c", "linux"), r"CODEX_HOME='/a/b'\''c' codex login");
    assert_eq!(login_command("codex", "C:\\a'b", "windows"), "$env:CODEX_HOME='C:\\a''b'; codex login");
    assert_eq!(login_command("claude", "/a", "linux"), "");
    assert_eq!(login_command("codex", "", "linux"), "");
}

/// The usage endpoint, answering in turn (the last one again after).
#[derive(Default)]
struct FakeUsage {
    out: Mutex<Vec<Usage>>,
    calls: Mutex<usize>,
}

impl UsageSource for FakeUsage {
    fn read(&self) -> UsageFuture<'_> {
        let mut c = self.calls.lock().unwrap();
        let out = self.out.lock().unwrap();
        let u = out.get(*c).or(out.last()).cloned().unwrap_or_default();
        *c += 1;
        Box::pin(async move { u })
    }
}

#[derive(Default)]
struct FakeCache {
    out: Mutex<Usage>,
}

impl CacheUsageSource for FakeCache {
    fn read(&self, _account: &str) -> Usage {
        self.out.lock().unwrap().clone()
    }
}

#[derive(Default)]
struct FakeCli {
    out: Mutex<Usage>,
    calls: Mutex<usize>,
}

impl CliUsageSource for FakeCli {
    fn read<'a>(&'a self, _bin: &'a str, _env: &'a [String]) -> UsageFuture<'a> {
        *self.calls.lock().unwrap() += 1;
        let u = self.out.lock().unwrap().clone();
        Box::pin(async move { u })
    }
}

fn win(key: &str, u: f64) -> Window {
    Window { key: key.into(), utilization: u, ..Default::default() }
}

fn ago(d: Duration) -> SystemTime {
    let t = SystemTime::now() - d;
    // Go's Truncate(time.Millisecond): what a Timestamp keeps exactly.
    let ms = t.duration_since(SystemTime::UNIX_EPOCH).unwrap().as_millis() as u64;
    SystemTime::UNIX_EPOCH + Duration::from_millis(ms)
}

// TestUsageSourcesInOrder (工单 #86, #104): the cache when fresh, else
// Claude Code's /usage, else the endpoint; every source failing keeps the
// last reading, stale, saying why at each; a cache too old but newer than
// the last reading stands in for it.
#[tokio::test]
async fn usage_sources_in_order() {
    let (_dir, n) = test_machine();
    n.mu.lock().unwrap().infos.insert(
        "claude".into(),
        Info {
            name: "claude".into(),
            available: true,
            logged_in: true,
            binary: "/opt/claude".into(),
            version: "2.1.330".into(),
            ..Default::default()
        },
    );
    let cache = Arc::new(FakeCache::default());
    *cache.out.lock().unwrap() = Usage {
        unavailable: CACHE_NONE.into(),
        detail: "Claude Code cache: .claude.json keeps no plan usage (Claude Code here has not read it)".into(),
        ..Default::default()
    };
    let cli = Arc::new(FakeCli::default());
    *cli.out.lock().unwrap() = Usage {
        unavailable: CLI_SESSION_ONLY.into(),
        detail:
            "claude -p /usage: only this call's own totals, no plan windows (its sign-in here does not read the plan)"
                .into(),
        fetched_at: Some(SystemTime::now()),
        ..Default::default()
    };
    let api = Arc::new(FakeUsage::default());
    *api.out.lock().unwrap() = vec![
        Usage {
            windows: vec![win("five_hour", 33.0), win("seven_day", 61.0)],
            fetched_at: Some(SystemTime::now()),
            ..Default::default()
        },
        Usage {
            unavailable: "api_error".into(),
            detail: "usage endpoint: HTTP 429: rate_limit_error: Rate limited.".into(),
            fetched_at: Some(SystemTime::now()),
            ..Default::default()
        },
    ];
    *n.m4_2.sources.lock().unwrap() =
        Sources { src: Some(api.clone()), cli: Some(cli.clone()), cache: Some(cache.clone()) };
    let again = || async {
        n.acc().usage_fetch = true;
        n.refresh_usage().await;
        n.acc().usage.clone().unwrap()
    };

    // /usage gives only the call's own totals: not taken, the endpoint asked.
    let u = again().await;
    assert!(u.source == "api" && !u.stale && u.windows.len() == 2 && u.windows[0].utilization == 33.0, "{u:?}");
    assert_eq!((*cli.calls.lock().unwrap(), *api.calls.lock().unwrap()), (1, 1));
    assert!(u.detail.contains("keeps no plan usage") && u.detail.contains("own totals"), "{}", u.detail);

    // A fresh cache is the reading, with when Claude Code read it.
    let cached_at = ago(Duration::from_secs(120));
    *cache.out.lock().unwrap() = Usage {
        windows: vec![win("five_hour", 40.0), win("seven_day", 62.0)],
        fetched_at: Some(cached_at),
        ..Default::default()
    };
    let u = again().await;
    assert!(u.source == "claude_code_cache" && !u.stale && u.windows[0].utilization == 40.0, "{u:?}");
    assert_eq!(fetched_at(&u), cached_at);
    assert_eq!((*cli.calls.lock().unwrap(), *api.calls.lock().unwrap()), (1, 1));

    // Every source failing: the last reading, stale, and why at each.
    *cache.out.lock().unwrap() = Usage {
        unavailable: CACHE_NONE.into(),
        detail: "Claude Code cache: no config file of Claude Code's here".into(),
        ..Default::default()
    };
    let u = again().await;
    assert!(u.stale && u.windows[0].utilization == 40.0, "{u:?}");
    assert_eq!(fetched_at(&u), cached_at);
    for want in ["no config file", "own totals", "HTTP 429"] {
        assert!(u.detail.contains(want), "detail {:?} lacks {want:?}", u.detail);
    }

    // A cache too old to be the reading, but newer than the last reading,
    // stands in for it, stale; older than the last reading, it does not.
    n.acc().usage.as_mut().unwrap().fetched_at =
        buffa::MessageField::some(crate::checks::timestamp(SystemTime::now() - Duration::from_secs(3 * 3600)));
    let old_at = ago(Duration::from_secs(40 * 60));
    *cache.out.lock().unwrap() =
        Usage { windows: vec![win("five_hour", 55.0)], fetched_at: Some(old_at), ..Default::default() };
    let u = again().await;
    assert!(u.stale && u.windows[0].utilization == 55.0 && u.source == "claude_code_cache", "{u:?}");
    assert_eq!(fetched_at(&u), old_at);
    assert!(u.detail.contains("too old"), "{}", u.detail);
    *cache.out.lock().unwrap() = Usage {
        windows: vec![win("five_hour", 70.0)],
        fetched_at: Some(old_at - Duration::from_secs(3600)),
        ..Default::default()
    };
    let u = again().await;
    assert!(u.stale && u.windows[0].utilization == 55.0, "a cache older than the last reading: {u:?}");
}

// TestUsageStaleFallback: the endpoint failing keeps the last good windows,
// stale, with why the refresh failed; it outlives a restart (kept), stale.
#[tokio::test]
async fn usage_stale_fallback() {
    let (_dir, n) = test_machine();
    let api = Arc::new(FakeUsage::default());
    *api.out.lock().unwrap() = vec![
        Usage { windows: vec![win("five_hour", 42.0)], fetched_at: Some(SystemTime::now()), ..Default::default() },
        Usage {
            unavailable: "api_error".into(),
            detail: "usage endpoint: HTTP 500: overloaded".into(),
            fetched_at: Some(SystemTime::now()),
            ..Default::default()
        },
    ];
    *n.m4_2.sources.lock().unwrap() = Sources { src: Some(api), ..Default::default() };
    n.refresh_usage().await;
    let first = n.acc().usage.clone().unwrap();
    assert!(!first.stale && first.windows.len() == 1);
    n.refresh_usage().await;
    let u = n.acc().usage.clone().unwrap();
    assert!(u.stale && u.windows[0].utilization == 42.0, "{u:?}");
    assert_eq!(u.detail, "usage endpoint: HTTP 500: overloaded");
    // Kept: read again as stale.
    let kept = n.kept_usage(crate::claudeusage::K_CLAUDE_USAGE).unwrap();
    assert!(kept.stale && kept.windows[0].utilization == 42.0);
}

// TestUsageDisabledByDefault: no sources, no reading, nothing due.
#[tokio::test]
async fn usage_disabled_by_default() {
    let (_dir, n) = test_machine();
    assert!(!n.usage_on());
    let st = n.status();
    assert!(st.agents.iter().all(|a| !a.usage.is_set()));
    assert!(!n.acc().usage_fetch);
}

// What Codex's check answers of its plan usage is its reading: kept, a
// failure keeping the last one stale, an answer with no window clearing
// it and saying so on its account's row (工单 #143, #294).
#[tokio::test]
async fn agent_checked_usage() {
    let (_dir, n) = test_machine();
    let c = n.account_now("codex");
    let good = PlanUsage {
        windows: vec![aide_provider::UsageWindow { key: "primary".into(), utilization: 12.0, ..Default::default() }],
        at: Some(SystemTime::now()),
        plan: "pro".into(),
        ..Default::default()
    };
    n.checked_usage(&c, &Info { plan_usage: Some(good), ..Default::default() });
    let u = n.acc().agent_usage["codex"].clone();
    assert_eq!((u.source.as_str(), u.plan.as_str(), u.stale), ("codex_check", "pro", false));
    let failed = PlanUsage { unavailable: USAGE_FAILED.into(), detail: "no answer".into(), ..Default::default() };
    n.checked_usage(&c, &Info { plan_usage: Some(failed), ..Default::default() });
    let u = n.acc().agent_usage["codex"].clone();
    assert!(u.stale && u.windows.len() == 1 && u.detail == "no answer", "{u:?}");
    let none = PlanUsage { unavailable: USAGE_NONE.into(), ..Default::default() };
    n.checked_usage(&c, &Info { plan_usage: Some(none), ..Default::default() });
    assert!(!n.acc().agent_usage.contains_key("codex"));
    assert_eq!(n.acc().acct_no_usage.get("codex"), Some(&true));
    assert!(n.kept_usage("agent_usage/codex").is_none());
}

// TestTestAgentSignInKeptForItsAccount (工单 #191): what a session showed
// of an account's sign-in is kept for that account, not the agent's.
#[tokio::test]
async fn sign_in_kept_for_its_account() {
    let a = agent("antigravity");
    let (_dir, n) = test_machine_with(providers(&a));
    let x = change(&n, "antigravity", Change::Add("Work".into())).await.unwrap();
    n.session_signed_in("antigravity", &x.id, false, "not signed in");
    let seen = n.sign_in_kept(&account_key("antigravity", &x.id)).unwrap();
    assert!(!seen.signed_in && seen.why == "not signed in" && seen.at.is_some());
    assert!(n.sign_in_kept("antigravity").is_none());
    let acc = n.acc();
    let s = acc.accounts["antigravity"].list[0].seen.clone().unwrap();
    assert_eq!(s.sign_in, AgentAccountSignIn::AGENT_ACCOUNT_SIGN_IN_SIGNED_OUT as i32);
}
