//! `claudeusage.go`: Claude plan usage on this machine (docs/claude-usage.md):
//! the scheduler paces work by it. The reading is fetched in the
//! background, not while a status is served, because it reaches the network
//! and the token store; a status only carries the last reading. aided turns
//! it on (Config::claude_usage).
//!
//! Where it is read (工单 #86, #104), the first source with the plan's
//! windows giving the reading:
//!
//!  1. what this machine's Claude Code last read of it and keeps in its
//!     config (claude::CacheUsage), when that is fresher than a reading of
//!     our own would be (USAGE_EVERY); asks nothing of anyone;
//!  2. this machine's own Claude Code, signed in here, as its /usage tells
//!     it (claude::CliUsage). Where its sign-in does not read the plan it
//!     writes only that call's own totals (CLI_SESSION_ONLY): no reading,
//!     the next source is asked. A version without /usage outside a
//!     terminal is not asked again. Claude Code answering a plan's report
//!     without its rows is not asked past: the endpoint would be asked
//!     twice;
//!  3. the usage endpoint with the token found here (claude::UsageReader).
//!
//! What each source said on the way rides along in the reading's detail and
//! aided's log, so a machine without a reading says why at every source.
//! Whatever fails, the last reading stays, marked stale, with when it was
//! read — kept on disk, so a restart does not blank it either; a cache
//! older than that reading, but newer, takes its place.
//!
//! Asked when the agents are checked too (工单 #143): what a check answers
//! of its plan usage enters the same reading (Claude Code's) or is the
//! reading (Codex's, Antigravity's).

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use aide_proto::aide::machine::v1::{ClaudeUsage, UsageWindow};
use aide_provider::claude::{CLI_NO_READING, CLI_UNSUPPORTED, CacheUsage, CliUsage, HOME_VAR, Usage, UsageReader};
use aide_provider::{Info, PlanUsage, USAGE_FAILED, USAGE_NONE};
use buffa::{Message as _, MessageField};

use crate::Machine;
use crate::agentaccounts::{AccountCheck, account_now_locked, account_suffix, still_locked};
use crate::checks::timestamp;
use crate::m4_2_state::Acc;
use crate::rooms::time_of;

/// `usageEvery`: how often a fresh reading is fetched.
pub(crate) const USAGE_EVERY: Duration = Duration::from_secs(15 * 60);

/// `kClaudeUsage`: the last good reading (windows and when; no token).
pub(crate) const K_CLAUDE_USAGE: &str = "claude_usage";

/// `kAgentUsage`: an agent's last good reading but Claude Code's.
pub(crate) const K_AGENT_USAGE: &str = "agent_usage/";

/// A future of a source's reading.
pub(crate) type UsageFuture<'a> = Pin<Box<dyn Future<Output = Usage> + Send + 'a>>;

/// `usageSource`: reads a plan-usage snapshot from the usage endpoint.
pub(crate) trait UsageSource: Send + Sync {
    fn read(&self) -> UsageFuture<'_>;
}

/// `cacheUsageSource`: what Claude Code here cached of it, for the account
/// whose folder is account ("" the system default's).
pub(crate) trait CacheUsageSource: Send + Sync {
    fn read(&self, account: &str) -> Usage;
}

/// `cliUsageSource`: it read through Claude Code at bin, env added.
pub(crate) trait CliUsageSource: Send + Sync {
    fn read<'a>(&'a self, bin: &'a str, env: &'a [String]) -> UsageFuture<'a>;
}

impl UsageSource for UsageReader {
    fn read(&self) -> UsageFuture<'_> {
        Box::pin(UsageReader::read(self))
    }
}

/// `claudeCache`: Claude Code's own cache: an account Aide added has its
/// config in its folder, read alone (工单 #191).
pub(crate) struct ClaudeCache;

impl CacheUsageSource for ClaudeCache {
    fn read(&self, account: &str) -> Usage {
        CacheUsage { account: account.into(), ..Default::default() }.read()
    }
}

impl CliUsageSource for CliUsage {
    fn read<'a>(&'a self, bin: &'a str, env: &'a [String]) -> UsageFuture<'a> {
        Box::pin(CliUsage::read(self, bin, env))
    }
}

/// The plan-usage sources (`usageSrc`, `usageCLI`, `usageCache`); none:
/// the machine reads no plan usage.
#[derive(Clone, Default)]
pub(crate) struct Sources {
    pub(crate) src: Option<Arc<dyn UsageSource>>,
    pub(crate) cli: Option<Arc<dyn CliUsageSource>>,
    pub(crate) cache: Option<Arc<dyn CacheUsageSource>>,
}

impl Sources {
    /// The real ones (Config::claude_usage).
    pub(crate) fn real() -> Sources {
        Sources {
            src: Some(Arc::new({
                let mut r = UsageReader::default();
                r.auto_renew = true;
                r
            })),
            cli: Some(Arc::new(CliUsage::default())),
            cache: Some(Arc::new(ClaudeCache)),
        }
    }

    fn on(&self) -> bool {
        self.src.is_some() || self.cli.is_some() || self.cache.is_some()
    }
}

/// `usageSources`: the agents whose plan usage this machine reads.
pub(crate) const USAGE_SOURCES: [&str; 3] = ["claude", "codex", "antigravity"];

/// `hasUsageSource`.
fn has_usage_source(agent: &str) -> bool {
    USAGE_SOURCES.contains(&agent)
}

/// `eventUsageCooldown`, `eventUsageSettleDelay`, `eventUsageTokenDelta`
/// (工单 #217).
pub(crate) const EVENT_USAGE_COOLDOWN: Duration = Duration::from_secs(60);
pub(crate) const EVENT_USAGE_SETTLE_DELAY: Duration = Duration::from_secs(2);
const EVENT_USAGE_TOKEN_DELTA: u64 = 25_000;

/// Go's zero time (0001-01-01T00:00:00Z).
pub(crate) fn go_zero_time() -> SystemTime {
    SystemTime::UNIX_EPOCH - Duration::from_secs(62_135_596_800)
}

/// How long ago t was (Go's time.Since of a zero time: forever).
fn since(t: Option<SystemTime>) -> Duration {
    match t {
        Some(t) => SystemTime::now().duration_since(t).unwrap_or_default(),
        None => Duration::MAX,
    }
}

/// Go's `Duration.Round(time.Minute)`.
fn round_minute(d: Duration) -> Duration {
    let m = (d.as_secs() + 30) / 60;
    Duration::from_secs(m * 60)
}

/// `usageToProto`: a reading as the status message. When no reading came
/// but there is a last good one, its windows are kept, with when they were
/// read, and marked stale, so a failure never blanks the figures (工单
/// #86); why the refresh failed and any renew outcome still show.
pub(crate) fn usage_to_proto(u: &Usage, prev: Option<&ClaudeUsage>) -> ClaudeUsage {
    let now = MessageField::some(timestamp(SystemTime::now()));
    if !u.unavailable.is_empty()
        && let Some(prev) = prev.filter(|p| !p.windows.is_empty())
    {
        let mut out = prev.clone();
        out.stale = true;
        out.renew = u.renew.clone();
        out.detail = u.detail.clone();
        out.last_attempt_at = now;
        return out;
    }
    ClaudeUsage {
        fetched_at: MessageField::some(timestamp(u.fetched_at.unwrap_or(go_zero_time()))),
        unavailable: u.unavailable.clone(),
        renew: u.renew.clone(),
        detail: u.detail.clone(),
        source: u.source.clone(),
        plan: u.plan.clone(),
        last_attempt_at: now,
        windows: u
            .windows
            .iter()
            .map(|w| UsageWindow {
                key: w.key.clone(),
                utilization: w.utilization,
                label: w.label.clone(),
                resets_at: w.resets_at.map(|t| MessageField::some(timestamp(t))).unwrap_or_default(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    }
}

/// A check's plan usage as a reading of source.
fn plan_reading(u: &PlanUsage, source: String) -> Usage {
    Usage { windows: u.windows.clone(), fetched_at: u.at, source, plan: u.plan.clone(), ..Default::default() }
}

/// When a reading was fetched (none: the zero time).
pub(crate) fn fetched_at(u: &ClaudeUsage) -> SystemTime {
    if u.fetched_at.is_set() { time_of(&u.fetched_at) } else { go_zero_time() }
}

impl Machine {
    /// The usage sources.
    pub(crate) fn sources(&self) -> Sources {
        self.m4_2.sources.lock().unwrap().clone()
    }

    /// `usageOn`: this machine reads plan usage (Config::claude_usage).
    pub(crate) fn usage_on(&self) -> bool {
        self.m4_2.sources.lock().unwrap().on()
    }

    /// `usageDue`: a fresh usage reading is owed; the fetch is claimed so
    /// only one runs at a time.
    pub(crate) fn usage_due(&self, c: &crate::machine::Core, acc: &mut Acc) -> bool {
        if !self.usage_on() || acc.usage_fetch {
            return false;
        }
        if acc.usage_at.is_some() && since(acc.usage_at) < USAGE_EVERY {
            return false;
        }
        if !c.infos.contains_key("claude") && c.pending.contains("claude") {
            // The account's check is under way (just selected, 工单 #191):
            // read once it says whether Claude Code is signed in to it.
            return false;
        }
        acc.usage_fetch = true;
        true
    }

    /// `refreshUsage`: fetches a reading and keeps it, falling back to the
    /// last good windows (marked stale) when the sources fail.
    pub(crate) async fn refresh_usage(&self) {
        // The account in use (工单 #191), its folder ("" the system
        // default) and its check, read together.
        let (c, account, info) = {
            let core = self.mu.lock().unwrap();
            let acc = self.acc();
            let c = account_now_locked(&acc, "claude");
            let account = self.homed("claude").map(|h| h.home_dir()).unwrap_or_default();
            (c, account, core.infos.get("claude").cloned().unwrap_or_default())
        };
        let (u, older) = tokio::time::timeout(Duration::from_secs(90), self.read_usage(&account, &info))
            .await
            .unwrap_or_else(|_| {
                (
                    Usage {
                        unavailable: "api_error".into(),
                        detail: "context deadline exceeded".into(),
                        fetched_at: Some(SystemTime::now()),
                        ..Default::default()
                    },
                    None,
                )
            });
        let (pb, prev) = {
            let mut acc = self.acc();
            if !still_locked(&acc, &c) {
                // Another account was selected meanwhile: this reading is
                // not its.
                acc.usage_fetch = false;
                return;
            }
            let prev = acc.usage.clone();
            let mut kept = prev.clone();
            if let Some(o) = &older
                && kept
                    .as_ref()
                    .is_none_or(|k| k.windows.is_empty() || fetched_at(k) < o.fetched_at.unwrap_or(go_zero_time()))
            {
                kept = Some(usage_to_proto(o, None));
            }
            let pb = usage_to_proto(&u, kept.as_ref());
            acc.usage = Some(pb.clone());
            acc.usage_at = Some(SystemTime::now());
            acc.usage_fetch = false;
            (pb, prev)
        };
        if u.unavailable.is_empty() {
            let _ = self.st.set(&format!("{K_CLAUDE_USAGE}{}", account_suffix(&c.key)), &pb.encode_to_vec());
        }
        self.log_usage(&pb, prev.as_ref());
    }

    /// `readUsage`: the usage read once, from the first source that has
    /// it, for the account whose folder is account ("" the system
    /// default), i what its check found of Claude Code. When none has,
    /// older is Claude Code's cache when it had windows too old to be the
    /// reading.
    pub(crate) async fn read_usage(&self, account: &str, i: &Info) -> (Usage, Option<Usage>) {
        let s = self.sources();
        let mut tried: Vec<String> = Vec::new();
        let mut older = None;
        // 1. Claude Code's cache.
        if let Some(cache) = &s.cache {
            let mut c = cache.read(account);
            c.source = "claude_code_cache".into();
            if !c.unavailable.is_empty() {
                tried.push(c.detail.clone());
            } else if since(c.fetched_at) < USAGE_EVERY {
                return (c, None);
            } else {
                tried.push(format!(
                    "Claude Code cache: read {} ago, too old to be the reading",
                    crate::sessions::go_duration(round_minute(since(c.fetched_at)))
                ));
                older = Some(c);
            }
        }
        // 2. Claude Code's /usage.
        if let Some(cli) = &s.cli {
            let key = format!("{}@{}", i.binary, i.version);
            let no_cli = self.acc().usage_no_cli.get(&key).copied().unwrap_or(false);
            if !i.available || !i.logged_in || i.binary.is_empty() {
                tried.push("claude -p /usage: not asked (no signed-in Claude Code found here)".into());
            } else if no_cli {
                tried.push("claude -p /usage: not asked (this version has no /usage outside a terminal)".into());
            } else {
                let env: Vec<String> =
                    if account.is_empty() { Vec::new() } else { vec![format!("{HOME_VAR}={account}")] };
                let mut u = cli.read(&i.binary, &env).await;
                match u.unavailable.as_str() {
                    "" => {
                        u.source = "claude_code".into();
                        u.detail = tried.join("; ");
                        return (u, older);
                    }
                    CLI_NO_READING => {
                        tried.push(u.detail.clone());
                        u.detail = tried.join("; ");
                        return (u, older);
                    }
                    CLI_UNSUPPORTED => {
                        self.acc().usage_no_cli.insert(key, true);
                        self.info(
                            "Claude Code here has no /usage outside a terminal; plan usage from the usage endpoint",
                            &[("version", i.version.clone())],
                        );
                    }
                    _ => {}
                }
                tried.push(u.detail.clone());
            }
        }
        // 3. The usage endpoint, with the token found here: the system
        // default's alone. An account Aide added keeps its token where
        // only Claude Code reads it (工单 #191): never read by Aide.
        if !account.is_empty() {
            tried.push(
                "usage endpoint: not asked (an account added in Aide is in use; Aide never reads its token)".into(),
            );
            let u = Usage {
                unavailable: "signed_out".into(),
                fetched_at: Some(SystemTime::now()),
                detail: tried.join("; "),
                ..Default::default()
            };
            return (u, older);
        }
        let Some(src) = &s.src else {
            let u = Usage {
                unavailable: "signed_out".into(),
                fetched_at: Some(SystemTime::now()),
                detail: tried.join("; "),
                ..Default::default()
            };
            return (u, older);
        };
        let mut u = src.read().await;
        if u.unavailable.is_empty() {
            u.source = "api".into();
        } else if !u.detail.starts_with("usage endpoint") {
            let d = format!("usage endpoint: {}; {}", u.unavailable, u.detail);
            u.detail = d.strip_suffix("; ").unwrap_or(&d).to_string();
        }
        if !u.detail.is_empty() {
            tried.push(u.detail.clone());
        }
        u.detail = tried.join("; ");
        (u, older)
    }

    /// `keptUsage`: the last good reading kept under key, as stale; None
    /// for none.
    pub(crate) fn kept_usage(&self, key: &str) -> Option<ClaudeUsage> {
        let b = self.st.get(key).ok().flatten().filter(|b| !b.is_empty())?;
        let mut u = ClaudeUsage::decode_from_slice(&b).ok()?;
        if u.windows.is_empty() {
            return None;
        }
        u.stale = true;
        Some(u)
    }

    /// `loadUsageSources`: every agent's last good reading kept (Claude
    /// Code's `loadUsage`, the others' `loadAgentUsage`).
    pub(crate) fn load_usage_sources(&self) {
        for agent in USAGE_SOURCES {
            let key = self.active_key(agent);
            if agent == "claude" {
                if let Some(u) = self.kept_usage(&format!("{K_CLAUDE_USAGE}{}", account_suffix(&key))) {
                    self.acc().usage = Some(u);
                }
            } else if let Some(u) = self.kept_usage(&format!("{K_AGENT_USAGE}{key}")) {
                self.acc().agent_usage.insert(agent.into(), u);
            }
        }
    }

    /// `logUsage`: notes a change worth the owner seeing: usage became
    /// unreadable, came back, or a renew happened or failed. The token
    /// never appears.
    pub(crate) fn log_usage(&self, now: &ClaudeUsage, prev: Option<&ClaudeUsage>) {
        let (pu, pr, pd) = prev.map_or(("", "", ""), |p| (p.unavailable.as_str(), p.renew.as_str(), p.detail.as_str()));
        if now.unavailable != pu || (!now.unavailable.is_empty() && now.detail != pd) {
            if now.unavailable.is_empty() {
                self.info(
                    "Claude plan usage readable again",
                    &[("source", now.source.clone()), ("detail", now.detail.clone())],
                );
            } else {
                self.info(
                    "Claude plan usage not readable",
                    &[("why", now.unavailable.clone()), ("detail", now.detail.clone())],
                );
            }
        }
        if !now.renew.is_empty() && now.renew != pr {
            self.info("Claude plan usage token auto-renew", &[("outcome", now.renew.clone())]);
        }
    }

    /// `noteCheckedUsage`: takes what an agent's check of the account key
    /// answered of its plan usage, when that account is the active one.
    pub(crate) fn note_checked_usage(&self, name: &str, key: &str, i: &Info) {
        let c = self.account_now(name);
        if c.key == key {
            self.checked_usage(&c, i);
        }
    }

    /// `checkedUsage`: takes what an agent's check under account c
    /// answered of its plan usage, into the reading of its usage source: a
    /// check that ran for another account than the one now active (工单
    /// #191) is not taken.
    pub(crate) fn checked_usage(&self, c: &AccountCheck, i: &Info) {
        let Some(u) = &i.plan_usage else { return };
        match c.agent.as_str() {
            "claude" => self.note_claude_checked(c, u),
            "codex" | "antigravity" => self.note_agent_checked(&c.agent.clone(), c, u),
            _ => {}
        }
    }

    fn note_claude_checked(&self, c: &AccountCheck, u: &PlanUsage) {
        if u.unavailable == USAGE_NONE {
            return; // Claude Code's check gave no plan usage; the usage sources stand
        }
        if !u.unavailable.is_empty() {
            {
                let mut acc = self.acc();
                if !still_locked(&acc, c) {
                    return;
                }
                let next = match acc.usage.as_ref().filter(|p| !p.windows.is_empty()) {
                    Some(prev) => usage_to_proto(
                        &Usage { unavailable: u.unavailable.clone(), detail: u.detail.clone(), ..Default::default() },
                        Some(prev),
                    ),
                    None => ClaudeUsage {
                        unavailable: "failed".into(),
                        detail: u.detail.clone(),
                        last_attempt_at: MessageField::some(timestamp(SystemTime::now())),
                        ..Default::default()
                    },
                };
                acc.usage = Some(next);
            }
            self.kick_status();
            return;
        }
        let (pb, prev) = {
            let mut acc = self.acc();
            if !still_locked(&acc, c) {
                return; // another account's now
            }
            let prev = acc.usage.clone();
            if let Some(p) = &prev
                && !p.windows.is_empty()
                && !p.stale
                && fetched_at(p) > u.at.unwrap_or(go_zero_time())
            {
                return; // a newer reading is held
            }
            let pb = usage_to_proto(&plan_reading(u, "claude_code_check".into()), None);
            acc.usage = Some(pb.clone());
            acc.usage_at = Some(SystemTime::now());
            (pb, prev)
        };
        // The account it is of, whichever is active by now.
        let _ = self.st.set(&format!("{K_CLAUDE_USAGE}{}", account_suffix(&c.key)), &pb.encode_to_vec());
        self.log_usage(&pb, prev.as_ref());
        self.kick_status();
    }

    fn note_agent_checked(&self, name: &str, c: &AccountCheck, u: &PlanUsage) {
        let pb = {
            let mut acc = self.acc();
            if !still_locked(&acc, c) {
                return; // another account's now
            }
            let prev = acc.agent_usage.get(name).cloned();
            if u.unavailable.is_empty() || u.unavailable == USAGE_NONE {
                // Its account's row says it gives none (工单 #294).
                acc.acct_no_usage.insert(c.key.clone(), u.unavailable == USAGE_NONE);
            }
            let pb = if u.unavailable.is_empty() {
                Some(usage_to_proto(&plan_reading(u, format!("{name}_check")), None))
            } else if u.unavailable == USAGE_FAILED {
                match prev.as_ref().filter(|p| !p.windows.is_empty()) {
                    Some(prev) => Some(usage_to_proto(
                        &Usage { unavailable: u.unavailable.clone(), detail: u.detail.clone(), ..Default::default() },
                        Some(prev),
                    )),
                    None => Some(ClaudeUsage {
                        unavailable: "failed".into(),
                        detail: u.detail.clone(),
                        last_attempt_at: MessageField::some(timestamp(SystemTime::now())),
                        ..Default::default()
                    }),
                }
            } else {
                None
            };
            if pb.is_none() && prev.is_none() {
                return;
            }
            match &pb {
                None => acc.agent_usage.remove(name),
                Some(p) => acc.agent_usage.insert(name.into(), p.clone()),
            };
            pb
        };
        let key = format!("{K_AGENT_USAGE}{}", c.key); // the account it is of, whichever is active by now
        match &pb {
            None => {
                let _ = self.st.set(&key, &[]); // cleared
            }
            Some(p) if u.unavailable.is_empty() => {
                let _ = self.st.set(&key, &p.encode_to_vec());
            }
            _ => {}
        }
        self.kick_status();
    }

    /// `noteSessionUsageActivity` (工单 #217): refreshes plan usage after
    /// a turn completes or >= 25,000 cumulative session tokens are
    /// consumed, rate-limited per agent with a cooldown and a short settle
    /// delay.
    pub(crate) fn note_session_usage_activity(
        self: &Arc<Self>,
        session_id: &str,
        agent: &str,
        total_tokens: u64,
        turn_completed: bool,
    ) {
        if !has_usage_source(agent) || !self.usage_on() {
            return;
        }
        let mut acc = self.acc();
        if acc.usage_closed {
            return;
        }
        let prev = acc.session_usage_tokens.get(session_id).copied().unwrap_or(0);
        let delta = total_tokens >= prev + EVENT_USAGE_TOKEN_DELTA;
        if !turn_completed && !delta {
            return;
        }
        if total_tokens > prev {
            acc.session_usage_tokens.insert(session_id.into(), total_tokens);
        }
        if acc.event_usage_at.get(agent).is_some_and(|t| since(Some(*t)) < EVENT_USAGE_COOLDOWN) {
            return;
        }
        if acc.event_usage_timers.contains_key(agent) {
            return; // already armed to fire shortly
        }
        let n = self.clone();
        let a = agent.to_string();
        let t = tokio::spawn(async move {
            tokio::time::sleep(EVENT_USAGE_SETTLE_DELAY).await;
            n.run_event_usage_refresh(&a).await;
        });
        acc.event_usage_timers.insert(agent.into(), t.abort_handle());
    }

    pub(crate) async fn run_event_usage_refresh(self: &Arc<Self>, agent: &str) {
        {
            let mut acc = self.acc();
            acc.event_usage_timers.remove(agent);
            if acc.usage_closed {
                return;
            }
            if acc.event_usage_at.get(agent).is_some_and(|t| since(Some(*t)) < EVENT_USAGE_COOLDOWN) {
                return;
            }
            acc.event_usage_at.insert(agent.into(), SystemTime::now());
        }
        let run = async {
            if agent == "claude" {
                self.refresh_claude_usage_local().await;
                return;
            }
            let Some(p) = self.cfg.providers.get(agent).cloned() else { return };
            let c = self.account_now(agent);
            let info = p.discover(aide_provider::Check::default().on_purpose().ask_usage()).await;
            if !self.still(&c) {
                return;
            }
            self.checked_usage(&c, &info);
        };
        let _ = tokio::time::timeout(Duration::from_secs(45), run).await;
    }

    /// `refreshClaudeUsageLocal`: Claude usage read strictly from the local
    /// cache or the local CLI, never the usage endpoint (工单 #217).
    async fn refresh_claude_usage_local(&self) {
        let (c, account, info) = {
            let core = self.mu.lock().unwrap();
            let acc = self.acc();
            let c = account_now_locked(&acc, "claude");
            let account = self.homed("claude").map(|h| h.home_dir()).unwrap_or_default();
            (c, account, core.infos.get("claude").cloned().unwrap_or_default())
        };
        let s = self.sources();
        let mut found = None;
        if let Some(cache) = &s.cache {
            let mut cu = cache.read(&account);
            cu.source = "claude_code_cache".into();
            if cu.unavailable.is_empty() && since(cu.fetched_at) < EVENT_USAGE_COOLDOWN {
                found = Some(cu);
            }
        }
        if found.is_none()
            && let Some(cli) = &s.cli
            && info.available
            && info.logged_in
            && !info.binary.is_empty()
        {
            let key = format!("{}@{}", info.binary, info.version);
            let no_cli = self.acc().usage_no_cli.get(&key).copied().unwrap_or(false);
            if !no_cli {
                let env: Vec<String> =
                    if account.is_empty() { Vec::new() } else { vec![format!("{HOME_VAR}={account}")] };
                let mut cu = cli.read(&info.binary, &env).await;
                match cu.unavailable.as_str() {
                    "" => {
                        cu.source = "claude_code".into();
                        found = Some(cu);
                    }
                    CLI_UNSUPPORTED => {
                        self.acc().usage_no_cli.insert(key, true);
                    }
                    _ => {}
                }
            }
        }
        let Some(u) = found else { return };
        let (pb, prev) = {
            let mut acc = self.acc();
            if !still_locked(&acc, &c) || acc.usage_closed {
                return;
            }
            let prev = acc.usage.clone();
            let pb = usage_to_proto(&u, prev.as_ref());
            acc.usage = Some(pb.clone());
            acc.usage_at = Some(SystemTime::now());
            (pb, prev)
        };
        let _ = self.st.set(&format!("{K_CLAUDE_USAGE}{}", account_suffix(&c.key)), &pb.encode_to_vec());
        self.log_usage(&pb, prev.as_ref());
        self.kick_status();
    }

    /// `stopEventUsageTimers`: the machine closes; no more readings.
    pub(crate) fn stop_event_usage_timers(&self) {
        let mut acc = self.acc();
        acc.usage_closed = true;
        for (_, t) in acc.event_usage_timers.drain() {
            t.abort();
        }
    }

    /// `swapUsageLocked` (agentaccounts.go): puts in place the plan usage
    /// kept for agent's account now active: none read for it yet shows
    /// none, not the last account's.
    pub(crate) fn swap_usage_locked(&self, acc: &mut Acc, agent: &str) {
        let key = crate::agentaccounts::account_key(agent, &crate::agentaccounts::active_id(acc, agent));
        if agent == "claude" {
            acc.usage = self.kept_usage(&format!("{K_CLAUDE_USAGE}{}", account_suffix(&key)));
            acc.usage_at = None; // a fresh reading is due
            return;
        }
        acc.agent_usage.remove(agent);
        if let Some(u) = self.kept_usage(&format!("{K_AGENT_USAGE}{key}")) {
            acc.agent_usage.insert(agent.into(), u);
        }
    }
}
