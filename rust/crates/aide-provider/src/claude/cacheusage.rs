//! `cacheusage.go`: plan usage as this machine's Claude Code last read it
//! (工单 #104). Claude Code keeps the usage endpoint's last answer in its
//! global config, ~/.claude.json (or $CLAUDE_CONFIG_DIR/.claude.json), so
//! that its own usage displays have figures before they ask again:
//!
//! ```text
//! "cachedUsageUtilization": {
//!   "fetchedAtMs": 1763640000000,
//!   "accountUuid": "…",
//!   "utilization": {"five_hour": {"utilization": 20, "resets_at": "…"}, "seven_day": {…}, …}
//! }
//! ```
//!
//! utilization is the endpoint's answer as it came (the shape
//! [`super::UsageReader`] reads); fetchedAtMs is when Claude Code read it;
//! accountUuid the account it read it for, which Claude Code drops the
//! cache over when another account signs in (oauthAccount.accountUuid).
//! Seen in Claude Code 2.1.330; a version that keeps no such cache leaves
//! the key out, and this source has nothing. Reading it asks nothing of
//! anyone and needs no token.

use std::path::Path;

use serde_json::Value;

use super::tokencache::ms_time;
use super::usage::{Usage, windows_from_value};

/// No config file, or no cached usage in it.
pub const CACHE_NONE: &str = "cache_none";
/// A cache, but for another account than the one signed in.
pub const CACHE_OTHER_ACCOUNT: &str = "cache_other_account";
/// A config file or cache that is not the JSON expected.
pub const CACHE_UNREADABLE: &str = "cache_unreadable";

/// `CacheUsage`: reads the plan usage Claude Code cached here.
#[derive(Clone, Debug, Default)]
pub struct CacheUsage {
    /// Override discovery ("": the user's home and $CLAUDE_CONFIG_DIR).
    pub home: String,
    pub config_dir: String,
    /// The folder of an account Aide added (工单 #191): its config alone
    /// is read, never the home's, which is another account's.
    pub account: String,
}

fn join(dir: &str, parts: &[&str]) -> String {
    let mut p = Path::new(dir).to_path_buf();
    for x in parts {
        p.push(x);
    }
    p.to_string_lossy().into_owned()
}

fn base(p: &str) -> String {
    Path::new(p).file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

impl CacheUsage {
    /// `configFiles`: where Claude Code keeps its global config, in the
    /// order it looks: $CLAUDE_CONFIG_DIR/.claude.json when that is set,
    /// else ~/.claude.json; ~/.claude/.config.json is an older version's.
    fn config_files(&self) -> Vec<String> {
        if !self.account.is_empty() {
            return vec![join(&self.account, &[".claude.json"])];
        }
        let home = if self.home.is_empty() { super::UserDirs::from_env().home } else { self.home.clone() };
        let dir = if self.config_dir.is_empty() {
            std::env::var(super::HOME_VAR).unwrap_or_default()
        } else {
            self.config_dir.clone()
        };
        let mut out = Vec::new();
        if !dir.is_empty() {
            out.push(join(&dir, &[".claude.json"]));
        }
        if !home.is_empty() {
            out.push(join(&home, &[".claude.json"]));
            out.push(join(&home, &[".claude", ".config.json"]));
        }
        out
    }

    /// `Read`: the cache read once. A reading carries when Claude Code read
    /// it (fetched_at), not now: how fresh it is, is the caller's to judge.
    pub fn read(&self) -> Usage {
        for f in self.config_files() {
            match std::fs::read(&f) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => {
                    // The error names the full path; the detail keeps to the
                    // file's name.
                    let why = if e.kind() == std::io::ErrorKind::PermissionDenied {
                        "may not be read"
                    } else {
                        "could not be read"
                    };
                    return unavailable(CACHE_UNREADABLE, format!("Claude Code cache: {} {why}", base(&f)));
                }
                Ok(b) => return usage_from_config(&b, &base(&f)),
            }
        }
        unavailable(CACHE_NONE, "Claude Code cache: no config file of Claude Code's here".into())
    }
}

fn unavailable(why: &str, detail: String) -> Usage {
    Usage { unavailable: why.into(), detail, ..Default::default() }
}

/// `usageFromConfig`: the cached usage read out of Claude Code's global
/// config.
pub(super) fn usage_from_config(b: &[u8], name: &str) -> Usage {
    let not_json = || unavailable(CACHE_UNREADABLE, format!("Claude Code cache: {name} is not JSON"));
    // Go's json into a struct: a key of another type than read fails it all.
    let top = match serde_json::from_slice::<Value>(b) {
        Ok(Value::Object(m)) => m,
        Ok(Value::Null) => serde_json::Map::new(),
        _ => return not_json(),
    };
    let cached = match top.get("cachedUsageUtilization") {
        None | Some(Value::Null) => None,
        Some(Value::Object(c)) => Some(c),
        Some(_) => return not_json(),
    };
    let str_of = |v: Option<&Value>| match v {
        None | Some(Value::Null) => Some(String::new()),
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => None,
    };
    let account = match top.get("oauthAccount") {
        None | Some(Value::Null) => None,
        Some(Value::Object(a)) => match str_of(a.get("accountUuid")) {
            Some(s) => Some(s),
            None => return not_json(),
        },
        Some(_) => return not_json(),
    };
    let Some(cached) = cached else {
        return unavailable(
            CACHE_NONE,
            format!("Claude Code cache: {name} keeps no plan usage (Claude Code here has not read it)"),
        );
    };
    let fetched = match cached.get("fetchedAtMs") {
        None | Some(Value::Null) => None,
        Some(v) => match v.as_f64() {
            Some(f) => Some(f),
            None => return not_json(),
        },
    };
    let Some(cached_account) = str_of(cached.get("accountUuid")) else { return not_json() };
    let utilization = cached.get("utilization");
    let (Some(fetched), Some(utilization)) = (fetched, utilization) else {
        return unavailable(CACHE_UNREADABLE, "Claude Code cache: its plan usage has no time or figures".into());
    };
    if let Some(a) = account
        && !cached_account.is_empty()
        && cached_account != a
    {
        return unavailable(
            CACHE_OTHER_ACCOUNT,
            "Claude Code cache: read for another account than the one signed in".into(),
        );
    }
    let Some(windows) = windows_from_value(utilization) else {
        return unavailable(
            CACHE_UNREADABLE,
            "Claude Code cache: its plan usage is not the usage endpoint's answer".into(),
        );
    };
    let at = ms_time(fetched as i64);
    if windows.is_empty() {
        return Usage {
            unavailable: CACHE_NONE.into(),
            fetched_at: at,
            detail: "Claude Code cache: no plan windows in it".into(),
            ..Default::default()
        };
    }
    Usage { windows, fetched_at: at, ..Default::default() }
}
