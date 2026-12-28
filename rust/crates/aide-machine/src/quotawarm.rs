//! Automatic quota warm-up (quotawarm.go, 工单 #222, #278): with it on for
//! a coding agent, the machine sends the agent one tiny turn ("hi", its
//! cheapest model, no tools, no project, nothing kept) to start a usage
//! window the moment one may start, so the window counts from then.
//!
//! When: a window resets (the agent's own usage reading says when) and/or
//! at daily times the owner gives. A reset rests on a fresh reading only:
//! with none, it says why it waits and asks for one again (Codex's and
//! Antigravity's come from their checks), at most every QUOTA_WARM_REREAD,
//! longer after each that brings none. A daily time does not wait for it.
//! A window is warmed once: not when a real turn of the agent started it,
//! nor twice for the same reset; a reset passed while the computer slept
//! is caught up once. Failures back off and, three in a row, stop it until
//! the owner turns it off and on again. It and the prompt cache warm-up
//! (cachewarm.rs) never run at once for the same agent.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, SystemTime};

use aide_proto::aide::machine::v1::{
    AgentModel, AgentStatus, ClaudeUsage, QuotaWarmup, QuotaWarmupRecord, UsageWindow,
};
use buffa::MessageField;
use serde::{Deserialize, Serialize};
use tokio::sync::Notify;

use crate::Machine;
use crate::audit::AuditRecord;
use crate::checks::timestamp;
use crate::rooms::time_of;
use crate::sessionmeta::GoTime;

const K_QUOTA_WARMUP: &str = "agent_quota_warmup";
const QUOTA_WARM_PROMPT: &str = "hi";
const QUOTA_WARM_TIMEOUT: Duration = Duration::from_secs(90);
const QUOTA_WARM_LATE: Duration = Duration::from_secs(10 * 60);
const QUOTA_WARM_RETRY: Duration = Duration::from_secs(10 * 60);
const QUOTA_WARM_MAX_FAILURES: u32 = 3;
const QUOTA_WARM_RECORDS: usize = 20;
const QUOTA_WARM_REREAD: Duration = Duration::from_secs(15 * 60);
const QUOTA_WARM_REREAD_MAX: Duration = Duration::from_secs(3600);

/// The agents it is offered for.
pub(crate) const QUOTA_WARM_AGENTS: [&str; 3] = ["claude", "codex", "antigravity"];

fn quota_warm_agent(agent: &str) -> bool {
    QUOTA_WARM_AGENTS.contains(&agent)
}

static DAILY_TIME: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"^([01]\d|2[0-3]):([0-5]\d)$").unwrap());
static MINUTES_KEY: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"^window_(\d+)m$").unwrap());

fn is_false(b: &bool) -> bool {
    !*b
}
fn is_zero_u32(n: &u32) -> bool {
    *n == 0
}
fn is_zero_u64(n: &u64) -> bool {
    *n == 0
}
fn is_zero_f64(n: &f64) -> bool {
    *n == 0.0
}

/// `quotaWarmState`: one agent's setting and where it stands, kept as the
/// JSON Go's keeps.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct QwState {
    #[serde(default)]
    enabled: bool,
    #[serde(default)]
    on_reset: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty", deserialize_with = "crate::sessionmeta::nullable")]
    times: Vec<String>,
    /// The latest reset each window was seen with; the reset each was last
    /// warmed (or found warm) for. Keyed by window_id.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty", deserialize_with = "crate::sessionmeta::nullable")]
    seen: BTreeMap<String, GoTime>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty", deserialize_with = "crate::sessionmeta::nullable")]
    handled: BTreeMap<String, GoTime>,
    /// The day each daily time was last done for.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty", deserialize_with = "crate::sessionmeta::nullable")]
    daily_done: BTreeMap<String, String>,
    /// When a warm-up of each group of models last went through.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty", deserialize_with = "crate::sessionmeta::nullable")]
    warmed: BTreeMap<String, GoTime>,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    failures: u32,
    #[serde(default, skip_serializing_if = "GoTime::is_zero")]
    next_try: GoTime,
    #[serde(default, skip_serializing_if = "is_false")]
    stopped: bool,
    #[serde(default, skip_serializing_if = "String::is_empty", deserialize_with = "crate::sessionmeta::nullable")]
    detail: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty", deserialize_with = "crate::sessionmeta::nullable")]
    records: Vec<QwRecord>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct QwRecord {
    #[serde(default)]
    at: GoTime,
    #[serde(default)]
    trigger: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty", deserialize_with = "crate::sessionmeta::nullable")]
    windows: Vec<String>,
    #[serde(default, skip_serializing_if = "GoTime::is_zero")]
    reset_at: GoTime,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    model: String,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    r#in: u64,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    out: u64,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    cost_usd: f64,
    #[serde(default)]
    ok: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    error: String,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    millis: u32,
}

/// `quotaWarmResult`: what one warm-up turn came to.
#[derive(Clone, Debug, Default)]
pub(crate) struct QwResult {
    pub(crate) model: String,
    pub(crate) r#in: u64,
    pub(crate) out: u64,
    pub(crate) cost_usd: f64,
    pub(crate) err: Option<String>,
    pub(crate) millis: u32,
}

/// `quotaWarmView`: how the last look found an agent.
#[derive(Clone, Debug, Default)]
struct QwView {
    state: String,
    detail: String,
    reason: String,
    next: Option<SystemTime>,
    reread: Option<SystemTime>,
}

/// `quotaWarmRereads`.
#[derive(Clone, Debug, Default)]
struct QwRereads {
    at: Option<SystemTime>,
    misses: u32,
    running: bool,
    reason: String,
    detail: String,
}

pub(crate) type RunFn =
    Arc<dyn Fn(String, String, String) -> futures_util::future::BoxFuture<'static, QwResult> + Send + Sync>;

/// `quotaWarmer`.
#[derive(Default)]
pub(crate) struct Qw {
    states: BTreeMap<String, QwState>,
    running: HashSet<String>,
    view: HashMap<String, QwView>,
    reread: HashMap<String, QwRereads>,
    last_turn: HashMap<String, SystemTime>,
    /// The clock, the turn and the time zone (tests); sync: tick runs
    /// warm-ups in place.
    pub(crate) now: Option<Arc<dyn Fn() -> SystemTime + Send + Sync>>,
    pub(crate) run: Option<RunFn>,
    pub(crate) tz: Option<jiff::tz::TimeZone>,
    pub(crate) sync: bool,
    /// Wakes the loop at once (a setting changed).
    pub(crate) kick: Arc<Notify>,
}

impl Qw {
    fn clock(&self) -> SystemTime {
        self.now.as_ref().map_or_else(SystemTime::now, |f| f())
    }
}

/// `windowID`: its key, with its group of models when the agent has
/// several.
fn window_id(w: &UsageWindow) -> String {
    if w.label.is_empty() { w.key.clone() } else { format!("{} · {}", w.label, w.key) }
}

/// `windowLength`: how long a window runs.
fn window_length(key: &str) -> Duration {
    let h = |n: u64| Duration::from_secs(n * 3600);
    if key == "five_hour" {
        return h(5);
    }
    if key.starts_with("seven_day") {
        return h(7 * 24);
    }
    if key == "window_1440m" {
        return h(24);
    }
    if let Some(m) = MINUTES_KEY.captures(key)
        && let Ok(mins) = m[1].parse::<u64>()
        && mins > 0
    {
        return Duration::from_secs(mins * 60);
    }
    h(5)
}

/// `groupLength`: the shortest window of group g; 5 hours when none.
fn group_length(windows: &[UsageWindow], g: &str) -> Duration {
    windows
        .iter()
        .filter(|w| w.label == g)
        .map(|w| window_length(&w.key))
        .min()
        .unwrap_or(Duration::from_secs(5 * 3600))
}

/// `warmWindows`: Claude Code's 5-hour and weekly; every window of the
/// others.
fn warm_windows(agent: &str, r: Option<&ClaudeUsage>) -> Vec<UsageWindow> {
    r.map(|r| r.windows.as_slice())
        .unwrap_or_default()
        .iter()
        .filter(|w| agent != "claude" || w.key == "five_hour" || w.key == "seven_day")
        .cloned()
        .collect()
}

fn since(now: SystemTime, t: SystemTime) -> Duration {
    now.duration_since(t).unwrap_or_default()
}

/// `warmJob`: one warm-up turn to send.
#[derive(Clone, Debug)]
struct WarmJob {
    trigger: String,
    ids: Vec<String>,
    label: String,
    reset_at: Option<SystemTime>,
}

/// `cheapestModel`: the cheapest of models in label's group (its name's
/// makers), by input price when known, else one named as a small one.
pub(crate) fn cheapest_model(models: &[AgentModel], label: &str) -> Option<AgentModel> {
    let l = label.to_lowercase();
    let makers: Vec<&str> = ["gemini", "claude", "gpt"].into_iter().filter(|w| l.contains(w)).collect();
    let id = |m: &AgentModel| format!("{} {}", m.id, m.name).to_lowercase();
    let mut inn: Vec<AgentModel> =
        models.iter().filter(|m| makers.is_empty() || makers.iter().any(|w| id(m).contains(w))).cloned().collect();
    let small = |m: &AgentModel| {
        let id = id(m);
        ["haiku", "flash-lite", "nano", "mini", "flash", "low"].iter().position(|w| id.contains(w)).unwrap_or(99)
    };
    inn.sort_by(|a, b| {
        let (pa, pb) = (a.input_cost_per_million, b.input_cost_per_million);
        if pa > 0.0 && pb > 0.0 && pa != pb {
            return pa.partial_cmp(&pb).unwrap_or(std::cmp::Ordering::Equal);
        }
        if pa > 0.0 && pb == 0.0 {
            return std::cmp::Ordering::Less;
        }
        if pb > 0.0 && pa == 0.0 {
            return std::cmp::Ordering::Greater;
        }
        small(a).cmp(&small(b))
    });
    inn.into_iter().next()
}

/// `leastEffort`.
pub(crate) fn least_effort(efforts: &[String]) -> String {
    ["minimal", "none", "low"]
        .iter()
        .find(|e| efforts.iter().any(|x| x == *e))
        .map(|e| e.to_string())
        .unwrap_or_default()
}

fn kick(qw: &Qw) {
    qw.kick.notify_one();
}

impl Machine {
    /// `loadQuotaWarmup`.
    pub(crate) fn load_quota_warmup(&self) {
        let m: BTreeMap<String, Option<QwState>> = self
            .st
            .get(K_QUOTA_WARMUP)
            .ok()
            .flatten()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        self.m4_1.qw.lock().unwrap().states = m.into_iter().filter_map(|(k, v)| v.map(|v| (k, v))).collect();
    }

    fn save_quota_warmup_locked(&self, qw: &Qw) {
        let Ok(b) = serde_json::to_vec(&qw.states) else { return };
        if let Err(e) = self.st.set(K_QUOTA_WARMUP, &b) {
            self.warn("keeping the quota warm-up state", &[("err", crate::go_text(&e))]);
        }
    }

    /// `setQuotaWarmup`: an agent's warm-up as the owner sets it; on again
    /// starts afresh after a stop.
    pub(crate) fn set_quota_warmup(&self, c: &aide_identity::pb::SetAgentQuotaWarmup) -> Result<(), String> {
        if c.agent.trim().is_empty() {
            return Err("which coding agent?".into());
        }
        if !quota_warm_agent(&c.agent) {
            return Err(format!(
                "{} has no automatic quota warm-up (only Claude Code, Codex and Antigravity do)",
                c.agent
            ));
        }
        let mut times: Vec<String> = Vec::new();
        for t in &c.daily_times {
            let t = t.trim();
            if !DAILY_TIME.is_match(t) {
                return Err(format!("{} is not a time of day (HH:MM)", aide_base::goquote::quote(t)));
            }
            if !times.iter().any(|x| x == t) {
                times.push(t.into());
            }
        }
        times.sort();
        if times.len() > 12 {
            return Err("at most 12 daily times".into());
        }
        if c.enabled && !c.on_reset && times.is_empty() {
            return Err("say when to warm it: at a window's reset, at daily times, or both".into());
        }
        {
            let mut qw = self.m4_1.qw.lock().unwrap();
            let now = qw.clock();
            let qw = &mut *qw;
            let s = qw.states.entry(c.agent.clone()).or_default();
            let was_on = s.enabled;
            s.enabled = c.enabled;
            s.on_reset = c.on_reset;
            s.times = times;
            if c.enabled && !was_on {
                // On again: what stopped it is forgotten, and resets
                // already past are not warmed for.
                s.stopped = false;
                s.failures = 0;
                s.next_try = GoTime(None);
                s.detail.clear();
                qw.view.remove(&c.agent);
                let past: Vec<(String, GoTime)> = s
                    .seen
                    .iter()
                    .filter(|(_, at)| at.0.is_some_and(|t| t <= now))
                    .map(|(k, v)| (k.clone(), *v))
                    .collect();
                s.handled.extend(past);
                s.daily_done.clear();
            }
            self.save_quota_warmup_locked(qw);
            kick(qw);
        }
        self.audit_log(AuditRecord {
            kind: "quota_warmup".into(),
            subject: c.agent.clone(),
            decision: if c.enabled { "on" } else { "off" }.into(),
            ..Default::default()
        });
        self.kick_status();
        Ok(())
    }

    /// `noteRealTurn`: a real session of agent ended a turn (it starts a
    /// window as well as a warm-up would).
    pub(crate) fn note_real_turn(&self, agent: &str) {
        if !quota_warm_agent(agent) {
            return;
        }
        let mut qw = self.m4_1.qw.lock().unwrap();
        let now = qw.clock();
        qw.last_turn.insert(agent.into(), now);
    }

    /// `quotaWarming`: a warm-up of agent runs now.
    pub(crate) fn quota_warming(&self, agent: &str) -> bool {
        self.m4_1.qw.lock().unwrap().running.contains(agent)
    }

    /// `quotaWarmLoop`: the scheduler, at each minute by the wall clock, or
    /// at once when kicked, until the machine stops.
    pub(crate) async fn quota_warm_loop(self: Arc<Self>, run: tokio_util::sync::CancellationToken) {
        let k = self.m4_1.qw.lock().unwrap().kick.clone();
        let mut kicked = false;
        loop {
            self.quota_warm_tick().await;
            if kicked {
                self.kick_status();
                kicked = false;
            }
            let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default();
            let into = Duration::from_millis((now.as_millis() % 60_000) as u64);
            let wait = (Duration::from_secs(60) - into + Duration::from_millis(50)).max(Duration::from_secs(1));
            tokio::select! {
                _ = run.cancelled() => return,
                _ = tokio::time::sleep(wait) => {}
                _ = k.notified() => kicked = true,
            }
        }
    }

    /// `quotaWarmTick`: each agent looked at once.
    pub(crate) async fn quota_warm_tick(self: &Arc<Self>) {
        for agent in QUOTA_WARM_AGENTS {
            self.quota_warm_agent_tick(agent).await;
        }
    }

    /// `quotaWarmWaitingLocked`: why agent waits for a reading and whether
    /// to reread it now.
    fn quota_warm_waiting_locked(
        qw: &mut Qw,
        agent: &str,
        r: Option<&ClaudeUsage>,
        usage_on: bool,
        now: SystemTime,
    ) -> (QwView, bool) {
        let mut v = QwView { state: "waiting_reading".into(), ..Default::default() };
        match r {
            None => v.reason = "no_reading".into(),
            Some(r) if r.windows.is_empty() && r.unavailable.is_empty() => v.reason = "no_reading".into(),
            Some(r) if r.windows.is_empty() => (v.reason, v.detail) = ("read_failed".into(), r.detail.clone()),
            Some(r) if r.detail.is_empty() => v.reason = "not_reread".into(),
            Some(r) => (v.reason, v.detail) = ("refresh_failed".into(), r.detail.clone()),
        }
        if agent == "claude" || !usage_on {
            return (v, false);
        }
        let rr = qw.reread.entry(agent.into()).or_default();
        if !rr.reason.is_empty() {
            v.reason = rr.reason.clone();
            v.detail = rr.detail.clone();
        }
        if rr.running {
            v.reason = "rereading".into();
            return (v, false);
        }
        let wait = (QUOTA_WARM_REREAD * (1u32 << rr.misses.min(4))).min(QUOTA_WARM_REREAD_MAX);
        if let Some(at) = rr.at
            && since(now, at) < wait
        {
            v.reread = Some(at + wait);
            return (v, false);
        }
        rr.at = Some(now);
        rr.running = true;
        v.reason = "rereading".into();
        (v, true)
    }

    /// `quotaWarmRereadNow`: agent's check asked for its plan usage once,
    /// and why it brought none noted when the reading will not say.
    async fn quota_warm_reread_now(self: &Arc<Self>, agent: &str) {
        let (mut reason, mut detail, mut got) = (String::new(), String::new(), false);
        if let Some(p) = self.cfg.providers.get(agent).cloned() {
            let c = self.account_now(agent);
            let check = aide_provider::Check::default().on_purpose().ask_usage().within(Duration::from_secs(120));
            let info = p.discover(check).await;
            if self.still(&c) {
                self.checked_usage(&c, &info);
                let u = info.plan_usage.as_ref();
                if !info.available {
                    (reason, detail) = ("agent_missing".into(), info.detail.clone());
                } else if u.is_none() && info.login_unconfirmed {
                    reason = "signin_unknown".into();
                } else if u.is_none() && !info.logged_in {
                    reason = "signed_out".into();
                } else if let Some(u) = u {
                    if u.unavailable == aide_provider::USAGE_NONE {
                        (reason, detail) = ("no_usage".into(), u.detail.clone());
                    } else if u.unavailable.is_empty() {
                        got = true;
                    }
                } else {
                    reason = "not_asked".into();
                }
            }
        } else {
            reason = "agent_missing".into();
        }
        let mut qw = self.m4_1.qw.lock().unwrap();
        let rr = qw.reread.entry(agent.into()).or_default();
        rr.running = false;
        rr.reason = reason;
        rr.detail = detail;
        if got {
            rr.misses = 0;
        } else {
            rr.misses += 1;
        }
        kick(&qw);
    }

    async fn quota_warm_agent_tick(self: &Arc<Self>, agent: &str) {
        {
            let qw = self.m4_1.qw.lock().unwrap();
            if !qw.states.get(agent).is_some_and(|s| s.enabled) || qw.running.contains(agent) {
                return;
            }
        }
        let reading = self.usage_of(agent);
        let busy = self.sessions.agent_busy(agent);
        let paused = self.sessions.agent_paused_until(agent).0;
        let machine_paused = self.is_paused();
        let usage_on = self.usage_on();

        let mut reread = false;
        let jobs = {
            let mut g = self.m4_1.qw.lock().unwrap();
            let qw = &mut *g;
            if !qw.states.get(agent).is_some_and(|s| s.enabled) || qw.running.contains(agent) {
                return;
            }
            let now = qw.clock();
            let tz = qw.tz.clone().unwrap_or_else(jiff::tz::TimeZone::system);
            let rereading = qw.reread.get(agent).is_some_and(|r| r.running);
            let s = qw.states.get(agent).cloned().unwrap_or_default();
            if s.stopped {
                qw.view
                    .insert(agent.into(), QwView { state: "stopped".into(), detail: s.detail, ..Default::default() });
                return;
            }
            let fresh = reading.as_ref().is_some_and(|r| !r.windows.is_empty() && !r.stale);
            if !fresh {
                let (v, rr) = Self::quota_warm_waiting_locked(qw, agent, reading.as_ref(), usage_on, now);
                qw.view.insert(agent.into(), v);
                reread = rr;
            } else if !rereading {
                qw.reread.remove(agent); // read again: the next wait starts afresh
            }
            let s = qw.states.get_mut(agent).expect("enabled above");
            let out = if !fresh && s.times.is_empty() {
                None
            } else {
                let r = Self::quota_warm_plan(
                    s,
                    agent,
                    reading.as_ref(),
                    fresh,
                    now,
                    &tz,
                    qw.last_turn.get(agent).copied(),
                );
                Some(r)
            };
            match out {
                None => None,
                Some((changed, view, due, daily_due, daily_day)) => {
                    if let Some(v) = view {
                        qw.view.insert(agent.into(), v);
                    }
                    let s = qw.states.get_mut(agent).expect("enabled above");
                    let mut changed = changed;
                    let mut jobs = None;
                    // Not now: a session of it is at work, it or the
                    // machine is paused, or the last failure's wait is not
                    // over. The next minute looks again.
                    let waiting = s.next_try.0.is_some_and(|t| now < t);
                    if !due.is_empty() && !(busy || paused || machine_paused || waiting) {
                        for t in &daily_due {
                            s.daily_done.insert(t.clone(), daily_day.clone());
                            changed = true;
                        }
                        let mut js: Vec<WarmJob> = due.into_values().collect();
                        for j in &mut js {
                            // Late for a reset not tried yet: the machine
                            // slept (a retry after a failure is still the
                            // reset's).
                            if j.trigger == "reset"
                                && j.reset_at.is_some_and(|r| since(now, r) > QUOTA_WARM_LATE)
                                && s.failures == 0
                            {
                                j.trigger = "catch_up".into();
                            }
                        }
                        js.sort_by(|a, b| a.label.cmp(&b.label));
                        jobs = Some(js);
                    }
                    if changed {
                        self.save_quota_warmup_locked(qw);
                    }
                    if jobs.is_some() {
                        qw.running.insert(agent.into());
                    }
                    jobs
                }
            }
        };
        let sync = self.m4_1.qw.lock().unwrap().sync;
        if reread {
            if sync {
                self.quota_warm_reread_now(agent).await;
            } else {
                let (n, a) = (self.clone(), agent.to_string());
                crate::sessions::go(async move { n.quota_warm_reread_now(&a).await });
            }
        }
        if let Some(jobs) = jobs {
            if sync {
                self.run_quota_warm_jobs(agent, jobs).await;
            } else {
                let (n, a) = (self.clone(), agent.to_string());
                crate::sessions::go(async move { n.run_quota_warm_jobs(&a, jobs).await });
            }
        }
    }

    /// What one look finds due for an agent: whether its state changed,
    /// the view to show (None: the one said already), the jobs by group,
    /// the daily times they are for and the day.
    #[allow(clippy::type_complexity)]
    fn quota_warm_plan(
        s: &mut QwState,
        agent: &str,
        reading: Option<&ClaudeUsage>,
        fresh: bool,
        now: SystemTime,
        tz: &jiff::tz::TimeZone,
        last_turn: Option<SystemTime>,
    ) -> (bool, Option<QwView>, BTreeMap<String, WarmJob>, Vec<String>, String) {
        let mut changed = false;
        let windows = warm_windows(agent, reading);
        for w in &windows {
            if w.resets_at.is_set() {
                let at = time_of(&w.resets_at);
                let id = window_id(w);
                if s.seen.get(&id).and_then(|t| t.0).is_none_or(|t| at > t) {
                    s.seen.insert(id, GoTime(Some(at)));
                    changed = true;
                }
            }
        }
        let mut next: Option<SystemTime> = None;
        let mut known = false;
        let mut due: BTreeMap<String, WarmJob> = BTreeMap::new();
        for w in &windows {
            let id = window_id(w);
            let Some(at) = s.seen.get(&id).and_then(|t| t.0) else { continue };
            if !fresh {
                continue;
            }
            known = true;
            if now < at {
                if next.is_none_or(|n| at < n) {
                    next = Some(at);
                }
                continue;
            }
            if s.handled.get(&id).and_then(|t| t.0).is_some_and(|h| h >= at) {
                continue; // warmed (or found warm) for this reset
            }
            // Too old to act on, or a real turn started it.
            if since(now, at) >= window_length(&w.key) || last_turn.is_some_and(|t| t > at) {
                s.handled.insert(id, GoTime(Some(at)));
                changed = true;
                continue;
            }
            if !s.on_reset {
                continue;
            }
            let j = due.entry(w.label.clone()).or_insert_with(|| WarmJob {
                trigger: "reset".into(),
                ids: Vec::new(),
                label: w.label.clone(),
                reset_at: Some(at),
            });
            j.ids.push(id);
            if j.reset_at.is_none_or(|r| at > r) {
                j.reset_at = Some(at);
            }
        }
        // Daily times: once a day each, on time, and not when its windows
        // are already running.
        let mut daily_due = Vec::new();
        let mut daily_day = String::new();
        if !s.times.is_empty() {
            let local = jiff::Timestamp::try_from(now).unwrap_or_default().to_zoned(tz.clone());
            let day = local.strftime("%Y-%m-%d").to_string();
            daily_day = day.clone();
            for t in s.times.clone() {
                let (hh, mm) =
                    t.split_once(':').map_or((0, 0), |(h, m)| (h.parse().unwrap_or(0), m.parse().unwrap_or(0)));
                let at = local
                    .date()
                    .at(hh, mm, 0, 0)
                    .to_zoned(tz.clone())
                    .ok()
                    .map(|z| SystemTime::from(z.timestamp()))
                    .unwrap_or(now);
                if s.daily_done.get(&t) == Some(&day) || now < at {
                    continue;
                }
                if since(now, at) > QUOTA_WARM_LATE {
                    s.daily_done.insert(t, day.clone());
                    changed = true;
                    continue;
                }
                let mut groups: HashSet<String> = HashSet::new();
                let mut running: HashSet<String> = HashSet::new();
                for w in &windows {
                    groups.insert(w.label.clone());
                    if s.seen.get(&window_id(w)).and_then(|t| t.0).is_some_and(|a| a > now) {
                        running.insert(w.label.clone());
                    }
                }
                if !fresh {
                    if groups.is_empty() {
                        groups.insert(String::new());
                    }
                    for g in &groups {
                        if s.warmed
                            .get(g)
                            .and_then(|t| t.0)
                            .is_some_and(|at| since(now, at) < group_length(&windows, g))
                        {
                            running.insert(g.clone());
                        }
                    }
                }
                let mut added = false;
                let mut gs: Vec<&String> = groups.iter().collect();
                gs.sort();
                for g in gs {
                    if running.contains(g) || due.contains_key(g) {
                        continue;
                    }
                    due.insert(
                        g.clone(),
                        WarmJob { trigger: "daily".into(), ids: Vec::new(), label: g.clone(), reset_at: None },
                    );
                    added = true;
                }
                if added {
                    daily_due.push(t);
                } else if !groups.is_empty() {
                    s.daily_done.insert(t, day.clone());
                    changed = true;
                }
            }
        }
        let view = if !fresh {
            None // said above
        } else if !known && due.is_empty() {
            Some(QwView {
                state: "waiting_reading".into(),
                reason: "no_resets".into(),
                detail: "its usage reading does not say when its windows reset".into(),
                ..Default::default()
            })
        } else {
            Some(QwView { state: "watching".into(), next, ..Default::default() })
        };
        (changed, view, due, daily_due, daily_day)
    }

    /// `runQuotaWarmJobs`: one look's warm-ups, one after another, each
    /// recorded.
    async fn run_quota_warm_jobs(self: &Arc<Self>, agent: &str, jobs: Vec<WarmJob>) {
        struct Done<'a>(&'a Machine, &'a str);
        impl Drop for Done<'_> {
            fn drop(&mut self) {
                self.0.m4_1.qw.lock().unwrap().running.remove(self.1);
                self.0.kick_status();
            }
        }
        let _done = Done(self, agent);
        let mut any_ok = false;
        for j in jobs {
            let (model, effort) = self.quota_warm_model(agent, &j.label);
            let run = self.m4_1.qw.lock().unwrap().run.clone();
            let res = match run {
                Some(f) => f(agent.into(), model.clone(), effort).await,
                None => self.quota_warm_turn(agent, &model, &effort).await,
            };
            let mut qw = self.m4_1.qw.lock().unwrap();
            let now = qw.clock();
            let rec = QwRecord {
                at: GoTime(Some(now)),
                trigger: j.trigger.clone(),
                windows: j.ids.clone(),
                reset_at: GoTime(j.reset_at),
                model: if res.model.is_empty() { model.clone() } else { res.model.clone() },
                r#in: res.r#in,
                out: res.out,
                cost_usd: res.cost_usd,
                ok: res.err.is_none(),
                error: res.err.clone().unwrap_or_default(),
                millis: res.millis,
            };
            let Some(s) = qw.states.get_mut(agent).filter(|s| s.enabled) else { return };
            s.records.insert(0, rec.clone());
            s.records.truncate(QUOTA_WARM_RECORDS);
            if res.err.is_none() {
                any_ok = true;
                s.failures = 0;
                s.next_try = GoTime(None);
                s.detail.clear();
                s.warmed.insert(j.label.clone(), GoTime(Some(now)));
                for id in &j.ids {
                    let seen = s.seen.get(id).copied().unwrap_or_default();
                    s.handled.insert(id.clone(), seen);
                }
            } else {
                s.failures += 1;
                s.next_try = GoTime(Some(now + QUOTA_WARM_RETRY));
                s.detail = rec.error.clone();
                if s.failures >= QUOTA_WARM_MAX_FAILURES {
                    s.stopped = true;
                    s.detail = format!("stopped after {} failed warm-ups in a row: {}", s.failures, rec.error);
                    self.warn("quota warm-up stopped", &[("agent", agent.into()), ("err", rec.error.clone())]);
                }
            }
            let stopped = s.stopped;
            self.save_quota_warmup_locked(&qw);
            drop(qw);
            self.audit_log(AuditRecord {
                kind: "quota_warmup".into(),
                subject: agent.into(),
                decision: if rec.ok { "sent" } else { "failed" }.into(),
                reason: format!("{} {} {}", j.trigger, rec.model, rec.error),
                ..Default::default()
            });
            if !rec.ok || stopped {
                break; // the next look tries again, after its wait
            }
        }
        if any_ok {
            // The window it started, read back: its reset is then the next.
            let (n, a) = (self.clone(), agent.to_string());
            crate::sessions::go(async move { n.run_event_usage_refresh(&a).await });
        }
    }

    /// `quotaWarmModel`: the model (and least effort) a warm-up of agent's
    /// group of models is sent with: the cheapest.
    fn quota_warm_model(&self, agent: &str, label: &str) -> (String, String) {
        if agent == "claude" {
            return ("haiku".into(), String::new());
        }
        let mut a = AgentStatus { name: agent.into(), ..Default::default() };
        {
            let c = self.mu.lock().unwrap();
            let i = c.infos.get(agent).cloned().unwrap_or_default();
            self.agent_models(&c, &mut a, &i);
        }
        let mut models = a.models.clone();
        for c in &a.model_catalogs {
            for m in &c.models {
                if !models.iter().any(|x| x.id == m.id) {
                    models.push(m.clone());
                }
            }
        }
        match cheapest_model(&models, label) {
            Some(m) => (m.id.clone(), least_effort(&m.efforts)),
            None => (String::new(), String::new()),
        }
    }

    /// `quotaWarmTurn`: the warm-up turn: the agent's own sign-in here, in
    /// a folder of its own that goes after, no tools, nothing kept.
    async fn quota_warm_turn(&self, agent: &str, model: &str, effort: &str) -> QwResult {
        let start = std::time::Instant::now();
        let mut res = QwResult { model: model.into(), ..Default::default() };
        let done = |mut res: QwResult, err: Option<String>| {
            res.err = err;
            res.millis = start.elapsed().as_millis() as u32;
            res
        };
        let Some(p) = self.cfg.providers.get(agent).cloned() else {
            return done(res, Some(format!("no {agent} here")));
        };
        // `os.MkdirTemp("", "aide-warm-")`, removed after.
        struct TempDir(std::path::PathBuf);
        impl Drop for TempDir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let mut b = [0u8; 6];
        rand_core::RngCore::fill_bytes(&mut rand_core::OsRng, &mut b);
        let path = std::env::temp_dir().join(format!("aide-warm-{}", crate::rooms::hex(&b)));
        if let Err(e) = std::fs::create_dir(&path) {
            return done(res, Some(e.to_string()));
        }
        let dir = TempDir(path);
        let dir_s = dir.0.to_string_lossy().into_owned();
        let tmp = dir.0.join("tmp");
        let _ = std::fs::create_dir(&tmp);
        let tmp_s = tmp.to_string_lossy().into_owned();
        let acct = match self.account_env(agent, &self.active_account(agent)) {
            Ok(a) => a,
            Err(e) => return done(res, Some(e.to_string())),
        };
        let mut env = aide_proc::shellenv::env(&tmp_s);
        env.extend(acct.env.iter().cloned());
        let spec = aide_provider::StartSpec {
            work_dir: dir_s,
            temp_dir: tmp_s,
            prompt: QUOTA_WARM_PROMPT.into(),
            model: model.into(),
            effort: effort.into(),
            env: env.clone(),
            ephemeral: true,
            title: "Aide quota warm-up".into(),
            gate: Some(aide_provider::Gate::new(|_| aide_provider::Decision {
                allow: false,
                reason: "a quota warm-up uses no tools".into(),
            })),
            ..Default::default()
        };
        let deadline = tokio::time::sleep(QUOTA_WARM_TIMEOUT);
        tokio::pin!(deadline);
        let started = tokio::select! {
            r = p.start(spec) => r,
            _ = &mut deadline => return done(res, Some("no answer in time".into())),
        };
        let started = match started {
            Ok(s) => s,
            Err(e) => return done(res, Some(e.to_string())),
        };
        let (sess, mut events) = (started.session.clone(), started.events);
        let mut r#ref = String::new();
        let done_sig = sess.done();
        let err: Option<String> = loop {
            tokio::select! {
                _ = &mut deadline => break Some("no answer in time".into()),
                e = events.recv() => {
                    let Some(e) = e else {
                        done_sig.wait().await;
                        let why = sess.err().map(|e| e.to_string()).filter(|e| !e.contains("file already closed"));
                        break Some(why.unwrap_or_else(|| "it stopped before answering".into()));
                    };
                    match e.kind {
                        aide_provider::EventKind::Ref => {
                            if !e.r#ref.is_empty() {
                                r#ref = e.r#ref.clone();
                            }
                            if !e.model.is_empty() {
                                res.model = e.model.clone();
                            }
                        }
                        aide_provider::EventKind::Error => {
                            let t = e.text.trim();
                            break Some(if t.is_empty() { "it failed".into() } else { t.into() });
                        }
                        aide_provider::EventKind::TurnCompleted => {
                            res.r#in = e.usage.input_tokens;
                            res.out = e.usage.output_tokens;
                            res.cost_usd = e.usage.cost_usd;
                            if res.cost_usd == 0.0 {
                                res.cost_usd = self.estimate_turn_cost(agent, &res.model, res.r#in, res.out).unwrap_or(0.0);
                            }
                            if e.is_error || crate::setup::NOT_SIGNED_IN_REPLY.is_match(&e.text) {
                                let t = e.text.trim();
                                break Some(if t.is_empty() { "its turn failed".into() } else { t.into() });
                            }
                            break None;
                        }
                        _ => {}
                    }
                }
            }
        };
        let _ = sess.close().await;
        // Codex lists every thread in its apps: this one is archived.
        if agent == "codex"
            && !r#ref.is_empty()
            && let Some(a) = p.as_archiver()
        {
            let _ = tokio::time::timeout(Duration::from_secs(20), a.archive(&r#ref, true, Some(env))).await;
        }
        drop(acct);
        drop(dir);
        done(res, err)
    }

    /// `quotaWarmInStatus`: each agent's warm-up in the machine's status.
    pub(crate) fn quota_warm_in_status(&self, agents: &mut [AgentStatus]) {
        let qw = self.m4_1.qw.lock().unwrap();
        for a in agents.iter_mut() {
            if !quota_warm_agent(&a.name) {
                continue;
            }
            let mut w = QuotaWarmup::default();
            let s = qw.states.get(&a.name);
            if let Some(s) = s {
                w.enabled = s.enabled;
                w.on_reset = s.on_reset;
                w.daily_times = s.times.clone();
                for r in &s.records {
                    w.records.push(QuotaWarmupRecord {
                        at: r.at.0.map(|t| MessageField::some(timestamp(t))).unwrap_or_default(),
                        trigger: r.trigger.clone(),
                        windows: r.windows.clone(),
                        window_reset_at: r.reset_at.0.map(|t| MessageField::some(timestamp(t))).unwrap_or_default(),
                        model: r.model.clone(),
                        input_tokens: r.r#in as i64,
                        output_tokens: r.out as i64,
                        cost_usd: r.cost_usd,
                        ok: r.ok,
                        error: r.error.clone(),
                        millis: r.millis,
                        ..Default::default()
                    });
                }
            }
            if let Some(s) = s.filter(|s| s.enabled) {
                let v = qw.view.get(&a.name).cloned().unwrap_or_default();
                w.state = v.state;
                w.detail = v.detail;
                w.reason = v.reason;
                if let Some(t) = v.reread {
                    w.reread_at = MessageField::some(timestamp(t));
                }
                if s.stopped {
                    w.state = "stopped".into();
                    w.detail = s.detail.clone();
                } else if qw.running.contains(&a.name) {
                    w.state = "running".into();
                } else if w.state.is_empty() {
                    w.state = "watching".into();
                }
                if let Some(t) = v.next {
                    w.next_reset_at = MessageField::some(timestamp(t));
                }
            }
            a.quota_warmup = MessageField::some(w);
        }
    }
}
