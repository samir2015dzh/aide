//! `agyusage.go`: Antigravity's plan usage (工单 #185), asked of its ACP
//! server's own /usage command, which the server answers itself — no model
//! turn, nothing spent — from its sign-in's quota summary. Aide sends
//! nothing to Google and reads none of its credentials. Asked when its
//! check is on purpose and it is signed in, on a process of its own, like
//! the model catalog; /usage needs a session, so one is opened in an empty
//! folder and, once the process is gone, its files are taken out of the
//! server's own folder again: that session id's, nothing else.

use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime};

use regex::Regex;
use serde::Deserialize;
use serde_json::json;
use tokio::sync::mpsc;

use super::session::{Conn, StopOnDrop};
use super::{CODE_AUTH_REQUIRED, CallError, Provider, lock};
use crate::{
    AccountReader, AccountReading, Check, Decision, EventKind, Gate, PlanUsage, Proc, USAGE_FAILED, USAGE_NONE,
    UsageWindow, exists, probe_env,
};

/// `usageWait`: bounds the whole ask: the server starts its harness for
/// the session.
const USAGE_WAIT: Duration = Duration::from_secs(45);

/// `firstWithUsage`: the first version of Antigravity's ACP server known
/// to answer /usage itself (its _version.py, read 2026-11-30).
const FIRST_WITH_USAGE: &str = "v1.5.2";

/// `offersWait`: how long after its session starts it may take to name its
/// commands (it does at once, after its answer).
pub(crate) const OFFERS_WAIT: Duration = Duration::from_secs(5);

impl Provider {
    /// `antigravityUsage`: its plan usage, version the one its check's
    /// handshake named.
    pub(crate) async fn antigravity_usage(
        &self,
        check: &Check,
        version: &str,
        bin: &str,
        pre: &[String],
        env: &[String],
    ) -> PlanUsage {
        let mut u = PlanUsage { at: Some(SystemTime::now()), ..Default::default() };
        // A server older than the first known with /usage is not asked at
        // all: nothing started.
        let v = format!("v{}", version.strip_prefix('v').unwrap_or(version));
        if !semver_valid(&v) || semver_compare(&v, FIRST_WITH_USAGE).is_lt() {
            u.unavailable = USAGE_NONE.into();
            let named = if version.is_empty() { "no version" } else { version };
            u.detail =
                format!("antigravity /usage: its server ({named}) is older than {FIRST_WITH_USAGE}, which has /usage");
            return u;
        }
        let check = check.within(USAGE_WAIT);
        let Ok(dir) = tempfile::Builder::new().prefix("aide-acp-usage-").tempdir() else {
            return failed(u, "no folder for its session");
        };
        let cwd = dir.path().to_string_lossy().into_owned();
        let Ok(proc) = Proc::start(bin, &self.args(bin, pre), &cwd, Some(env)) else {
            return failed(u, "not started");
        };
        let stop = StopOnDrop(Some(proc.clone()));
        let session_id = Arc::new(Mutex::new(String::new()));
        let r = self.ask_usage(&check, &proc, &cwd, &session_id, u).await;
        drop(stop); // stopped below, and waited for
        proc.stop(Duration::from_secs(3)).await;
        forget_acp_session(env, &lock(&session_id));
        r
    }

    async fn ask_usage(
        &self,
        check: &Check,
        proc: &Proc,
        cwd: &str,
        session_id: &Mutex<String>,
        mut u: PlanUsage,
    ) -> PlanUsage {
        let gate = Gate::new(|_| Decision::deny("plan usage only"));
        let (conn, mut events) = Conn::open(self.agent.name.clone(), proc.clone(), Some(gate));
        // What it says, as drafts while "prompting".
        let said = Arc::new(Mutex::new(Said::default()));
        let s = said.clone();
        tokio::spawn(async move {
            while let Some(e) = events.recv().await {
                if e.kind == EventKind::AgentDraft || e.kind == EventKind::AgentMessage {
                    let mut s = lock(&s);
                    s.text.push_str(&e.text);
                    s.last = Some(Instant::now());
                }
            }
            lock(&s).closed = true;
        });
        // Whether it offers /usage: an older server, which has none, would
        // take it for a prompt and answer it with the model. Asked only once
        // it said.
        let (offers_tx, mut offers) = mpsc::channel::<bool>(1);
        conn.set_on_update(move |params| {
            #[derive(Deserialize, Default)]
            #[serde(default)]
            struct P {
                update: U,
            }
            #[derive(Deserialize, Default)]
            #[serde(default, rename_all = "camelCase")]
            struct U {
                #[serde(deserialize_with = "super::nul")]
                session_update: String,
                #[serde(deserialize_with = "super::nul")]
                available_commands: Vec<Cmd>,
            }
            #[derive(Deserialize, Default)]
            #[serde(default)]
            struct Cmd {
                #[serde(deserialize_with = "super::nul")]
                name: String,
            }
            let Ok(p) = serde_json::from_slice::<P>(params) else { return };
            if p.update.session_update != "available_commands_update" {
                return;
            }
            let _ = offers_tx.try_send(p.update.available_commands.iter().any(|c| c.name == "usage"));
        });
        let call = |method: &'static str, params: serde_json::Value| {
            let conn = conn.clone();
            async move {
                match check.run(conn.call(method, params)).await {
                    Some(r) => r.map_err(|e| rpc_why(Some(&e))),
                    None => Err(rpc_why(None)),
                }
            }
        };
        if let Err(why) =
            call("initialize", super::initialize_params(super::PROTOCOL_VERSION, &self.client_name())).await
        {
            return failed(u, &why);
        }
        let res = match call("session/new", json!({"cwd": cwd, "mcpServers": []})).await {
            Ok(r) => r,
            Err(why) => return failed(u, &why),
        };
        #[derive(Deserialize, Default)]
        #[serde(default, rename_all = "camelCase")]
        struct Created {
            #[serde(deserialize_with = "super::nul")]
            session_id: String,
            #[serde(rename = "_meta")]
            meta: Meta,
        }
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct Meta {
            antigravity: Agy,
        }
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct Agy {
            tier: Tier,
        }
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct Tier {
            #[serde(deserialize_with = "super::nul")]
            name: String,
            #[serde(deserialize_with = "super::nul")]
            id: String,
        }
        let created = match serde_json::from_slice::<Created>(&res) {
            Ok(c) if !c.session_id.is_empty() => c,
            _ => return failed(u, "no session"),
        };
        *lock(session_id) = created.session_id.clone();
        conn.set_session_id(&created.session_id);
        let tier = created.meta.antigravity.tier;
        u.plan = if tier.name.is_empty() { tier.id } else { tier.name };
        let wait = self.usage_offers_wait.unwrap_or(OFFERS_WAIT);
        let has = tokio::select! {
            has = offers.recv() => has,
            _ = tokio::time::sleep(wait) => {
                u.unavailable = USAGE_NONE.into();
                u.detail = "antigravity /usage: its server named no commands (an older version, without /usage)".into();
                return u;
            }
            _ = check.run(std::future::pending::<()>()) => return failed(u, "timed out"),
        };
        if has != Some(true) {
            u.unavailable = USAGE_NONE.into();
            u.detail = "antigravity /usage: this version of its server has no /usage".into();
            return u;
        }
        conn.set_prompting(true);
        let prompt = json!({"sessionId": created.session_id, "prompt": [{"type": "text", "text": "/usage"}]});
        if let Err(why) = call("session/prompt", prompt).await {
            return failed(u, &why);
        }
        // Its updates come before its answer; drain in-flight chunks and
        // wait briefly for multi-chunk output to go quiet so the quota
        // section is never cut after its first line.
        let deadline = Instant::now() + Duration::from_secs(1);
        loop {
            let (text, quiet, closed) = {
                let s = lock(&said);
                (s.text.clone(), s.last.is_some_and(|l| l.elapsed() >= Duration::from_millis(100)), s.closed)
            };
            if (text.contains("### Quota Limits") && quiet) || closed || Instant::now() > deadline {
                let (windows, why, none) = parse_agy_usage(&text);
                if none {
                    u.unavailable = USAGE_NONE.into();
                    u.detail = format!("antigravity /usage: {why}");
                } else if windows.is_empty() {
                    return failed(u, &why);
                }
                u.windows = windows;
                return u;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

#[derive(Default)]
struct Said {
    text: String,
    last: Option<Instant>,
    closed: bool,
}

fn failed(mut u: PlanUsage, why: &str) -> PlanUsage {
    u.unavailable = USAGE_FAILED.into();
    u.detail = format!("antigravity /usage: {why}");
    u
}

#[async_trait::async_trait]
impl AccountReader for Provider {
    /// `ReadAccount`: what Antigravity's check says of its active account,
    /// of the one whose folder is home ("" its normal one) (工单 #294):
    /// signed in as its settings name a way to, never whom (its server
    /// names no account), and, usage and signed in, its own /usage asked
    /// with that folder. The other ACP agents take no account.
    async fn read_account(&self, check: Check, home: &str, version: &str, usage: bool) -> AccountReading {
        let mut r = AccountReading::default();
        let (bin, pre, extra) = self.command();
        if self.home_var().is_empty() || !exists(&bin) {
            return r;
        }
        let mut env = probe_env(&self.path_env);
        if !home.is_empty() {
            env.push(format!("{}={home}", self.home_var()));
        }
        env.extend(extra);
        env.extend(self.agent.env.iter().cloned());
        match super::antigravity::auth_state(&env) {
            super::antigravity::AuthState::Configured => (r.signed_in, r.told) = (true, true),
            super::antigravity::AuthState::Unconfigured => r.told = true,
            super::antigravity::AuthState::Unconfirmed => {}
        }
        if usage && r.signed_in {
            r.usage = Some(self.antigravity_usage(&check, version, &bin, &pre, &env).await);
        }
        r
    }
}

/// `rpcWhy`: a failed call in a few words, never the server's own text (it
/// may carry credentials). None: it timed out.
fn rpc_why(err: Option<&CallError>) -> String {
    match err {
        None => "timed out".into(),
        Some(CallError::Rpc(e)) if e.code == CODE_AUTH_REQUIRED => "not signed in".into(),
        Some(CallError::Rpc(e)) => format!("refused (code {})", e.code),
        Some(CallError::Other(_)) => "no answer".into(),
    }
}

/// `sessionIDRE`: Antigravity's server names a session by a UUID; nothing
/// else is taken for one to remove.
static SESSION_ID: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$").expect("sessionIDRE")
});

/// `forgetACPSession`: takes the files of session id out of the server's
/// own folder (<GEMINI_HOME>/antigravity-acp): its conversation (and
/// SQLite's -wal/-shm), the .meta beside it, and the harness's brain/<id>.
/// Never the app's folder, never another session's.
pub(crate) fn forget_acp_session(env: &[String], id: &str) {
    if !SESSION_ID.is_match(id) {
        return;
    }
    let home = super::antigravity::gemini_home(env);
    if home.is_empty() {
        return;
    }
    let acp = aide_base::paths::join(&[&home, "antigravity-acp"]);
    let conv = aide_base::paths::join(&[&acp, "conversations", id]);
    for suffix in [".db", ".db-wal", ".db-shm", ".db-journal", ".meta"] {
        let _ = std::fs::remove_file(format!("{conv}{suffix}"));
    }
    let _ = std::fs::remove_dir_all(aide_base::paths::join(&[&acp, "brain", id]));
}

/// The lines of its answer read (its usage.py): a group, then its limits:
///
/// ```text
/// ### Quota Limits
/// - **Gemini Models**
///   - **Weekly Limit Remaining:** 91% remaining (resets Oct 02, 2026, 08:22 UTC)
/// ```
static GROUP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^- \*\*(.+)\*\*\s*$").expect("agyGroupRE"));
static BUCKET: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s+- \*\*(.+?):\*\* (\d+)% remaining(?: \(resets (.+)\))?\s*$").expect("agyBucketRE")
});

/// `parseAgyUsage`: the quota part of /usage's answer: each limit given as
/// a share left, as a window (how full, when it resets, its group); why
/// none came; none: it answered that there are no limits to show (another
/// way to sign in, no limits for the plan).
pub(crate) fn parse_agy_usage(text: &str) -> (Vec<UsageWindow>, String, bool) {
    let Some(i) = text.find("### Quota Limits") else {
        return (Vec::new(), "no quota section in its answer".into(), false);
    };
    let mut group = String::new();
    let mut windows = Vec::new();
    for line in text[i..].split('\n').skip(1) {
        let line = line.trim_end_matches('\r');
        for (prefix, why, none) in [
            ("- Unable to retrieve quota status", "it could not read its quota", false),
            ("- Not applicable", "not signed in with a Google account plan", true),
            ("- No quota limits reported", "no quota limits reported", true),
            ("- data not available yet", "its quota is not known yet", false),
        ] {
            if line.starts_with(prefix) {
                return (Vec::new(), why.into(), none);
            }
        }
        if let Some(m) = GROUP.captures(line) {
            group = m[1].trim().to_string();
            continue;
        }
        let Some(m) = BUCKET.captures(line) else { continue };
        let left: i64 = m[2].parse().unwrap_or(0);
        let mut w = UsageWindow {
            key: agy_window_key(&m[1]),
            utilization: (100 - left.clamp(0, 100)) as f64,
            label: group.clone(),
            ..Default::default()
        };
        if let Some(at) = m.get(3) {
            w.resets_at = parse_reset(at.as_str());
        }
        windows.push(w);
    }
    if windows.is_empty() {
        return (Vec::new(), "no limit with a share left in its answer".into(), false);
    }
    (windows, String::new(), false)
}

/// Go's time.Parse("Jan 02, 2006, 15:04 MST", s): a zone it does not know
/// is taken at offset zero, as Go takes one.
fn parse_reset(s: &str) -> Option<SystemTime> {
    static AT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^([A-Z][a-z]{2}) (\d{2}), (\d{4}), (\d{2}):(\d{2}) ([A-Za-z]{3,}|[+-]\d{2,4})$").expect("reset")
    });
    let m = AT.captures(s)?;
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let month = MONTHS.iter().position(|x| *x == &m[1])? as i64 + 1;
    let (day, year, hour, min): (i64, i64, i64, i64) =
        (m[2].parse().ok()?, m[3].parse().ok()?, m[4].parse().ok()?, m[5].parse().ok()?);
    if !(1..=31).contains(&day) || hour > 23 || min > 59 {
        return None;
    }
    let secs = days_from_civil(year, month, day) * 86_400 + hour * 3_600 + min * 60;
    (secs >= 0).then(|| aide_base::unixtime::from_unix(secs, 0))
}

/// Days since 1970-01-01 of a proleptic Gregorian date.
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// `agyWindowKey`: a limit named as the Claude usage endpoint names its
/// windows: a week seven_day, five hours five_hour, a day window_1440m;
/// another by its own name.
fn agy_window_key(name: &str) -> String {
    let n = name.to_lowercase();
    if n.contains("week") {
        return "seven_day".into();
    }
    if n.contains("5-hour") || n.contains("5 hour") || n.contains("five") {
        return "five_hour".into();
    }
    if n.contains("daily") || n.contains("day") {
        return "window_1440m".into();
    }
    let words: Vec<&str> =
        n.split(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit())).filter(|w| !w.is_empty()).collect();
    format!("agy_{}", words.join("_"))
}

/// `semver.IsValid`: vMAJOR[.MINOR[.PATCH]][-PRERELEASE][+BUILD], as Go's
/// golang.org/x/mod/semver reads it (the short forms are vMAJOR.0.0 and
/// vMAJOR.MINOR.0, without a prerelease or build).
fn semver_valid(v: &str) -> bool {
    semver_parse(v).is_some()
}

struct Semver {
    nums: [String; 3],
    pre: String,
}

fn semver_parse(v: &str) -> Option<Semver> {
    let rest = v.strip_prefix('v')?;
    let num = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) && (s == "0" || !s.starts_with('0'));
    let (core, tail) = match rest.find(['-', '+']) {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    let parts: Vec<&str> = core.split('.').collect();
    if parts.len() > 3 || !parts.iter().all(|p| num(p)) || (parts.len() < 3 && !tail.is_empty()) {
        return None;
    }
    let (pre, build) = match tail.strip_prefix('-') {
        Some(t) => match t.find('+') {
            Some(i) => (&t[..i], &t[i..]),
            None => (t, ""),
        },
        None => ("", tail),
    };
    let ident = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    if tail.starts_with('-')
        && !pre
            .split('.')
            .all(|p| ident(p) && !(p.len() > 1 && p.starts_with('0') && p.bytes().all(|b| b.is_ascii_digit())))
    {
        return None;
    }
    if let Some(b) = build.strip_prefix('+')
        && !b.split('.').all(ident)
    {
        return None;
    }
    let get = |i: usize| parts.get(i).map_or("0".to_string(), |s| s.to_string());
    Some(Semver { nums: [get(0), get(1), get(2)], pre: pre.to_string() })
}

/// `semver.Compare` of two valid versions.
fn semver_compare(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let (Some(a), Some(b)) = (semver_parse(a), semver_parse(b)) else { return Ordering::Equal };
    let n = |x: &String, y: &String| x.len().cmp(&y.len()).then_with(|| x.cmp(y));
    for i in 0..3 {
        let o = n(&a.nums[i], &b.nums[i]);
        if o != Ordering::Equal {
            return o;
        }
    }
    match (a.pre.is_empty(), b.pre.is_empty()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        (false, false) => {
            let (xs, ys): (Vec<&str>, Vec<&str>) = (a.pre.split('.').collect(), b.pre.split('.').collect());
            for (x, y) in xs.iter().zip(ys.iter()) {
                let (dx, dy) = (x.bytes().all(|c| c.is_ascii_digit()), y.bytes().all(|c| c.is_ascii_digit()));
                let o = match (dx, dy) {
                    (true, true) => x.len().cmp(&y.len()).then_with(|| x.cmp(y)),
                    (true, false) => Ordering::Less,
                    (false, true) => Ordering::Greater,
                    (false, false) => x.cmp(y),
                };
                if o != Ordering::Equal {
                    return o;
                }
            }
            xs.len().cmp(&ys.len())
        }
    }
}

#[cfg(all(test, unix))] // its agents are shell scripts, reached by links
mod tests;
