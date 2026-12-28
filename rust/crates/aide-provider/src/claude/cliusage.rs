//! `cliusage.go`: plan usage as this machine's Claude Code tells it
//! (工单 #86): the same reading /usage shows, asked of the command line
//! without a terminal:
//!
//! ```text
//! claude -p /usage --output-format stream-json --verbose --no-session-persistence
//! ```
//!
//! /usage is a command of Claude Code's own, not a prompt: it asks
//! Anthropic with Claude Code's own sign-in (which Claude Code keeps
//! renewed) and writes no session. Its answer carries the plan's usage rows
//! as a structured twin of the text (usage_report.rate_limits.limits,
//! Claude Code 2.1 and later); a version without them still writes the
//! text, whose percentages are read then ("Current session: 20% used").
//! Nothing of the sign-in passes through Aide.
//!
//! Only a sign-in that lets Claude Code read the plan gets the plan's rows
//! (a claude.ai plan sign-in, a token with the profile scope, not billed by
//! usage); any other writes this call's own totals instead ("Estimated
//! cost: $0.0000 … Usage: 0 input, 0 output …", 工单 #104). That report is
//! told apart ([`CLI_SESSION_ONLY`]) and never taken for a reading.

use std::collections::{BTreeMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, LazyLock};
use std::time::SystemTime;

use regex::Regex;
use serde::Deserialize;

use super::usage::{Usage, Window, WindowJson, parse_rfc3339, windows_from_response};

/// `CLIUsageArgs`: the arguments the reading is asked with.
pub const CLI_USAGE_ARGS: [&str; 6] =
    ["-p", "/usage", "--output-format", "stream-json", "--verbose", "--no-session-persistence"];

/// The command did not run to its end (not there, timed out, failed).
pub const CLI_FAILED: &str = "cli_failed";
/// It ran, but took /usage for something else than its usage command: a
/// version that does not know it. Asking again is no use.
pub const CLI_UNSUPPORTED: &str = "cli_unsupported";
/// It answered /usage as a plan's (it says the subscription powers its
/// usage) but without the plan's rows: its own reading failing (rate
/// limited, offline). The usage endpoint is not asked past it.
pub const CLI_NO_READING: &str = "cli_no_reading";
/// It answered /usage with only this call's own totals (cost, duration,
/// tokens) and no plan rows (工单 #104): what Claude Code writes when its
/// sign-in here does not let it read the plan. That is no reading; the
/// next source is asked.
pub const CLI_SESSION_ONLY: &str = "cli_session_only";

/// What runs the command line: bin and its arguments, what it printed or
/// why it failed.
pub type RunFn =
    Arc<dyn Fn(String, Vec<String>) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, String>> + Send>> + Send + Sync>;

/// `CLIUsage`: reads the plan usage through Claude Code.
#[derive(Clone, Default)]
pub struct CliUsage {
    /// Runs the command line (None: [`crate::run_command`], in a folder of
    /// no project's).
    pub run: Option<RunFn>,
    /// Overrides the clock (None: now).
    pub now: Option<Arc<dyn Fn() -> SystemTime + Send + Sync>>,
}

impl CliUsage {
    /// `Read`: Claude Code at bin asked for the usage once. env is added
    /// to its environment: the folder of the account in use (工单 #191).
    pub async fn read(&self, bin: &str, env: &[String]) -> Usage {
        let args: Vec<String> = CLI_USAGE_ARGS.iter().map(|s| s.to_string()).collect();
        let out = match &self.run {
            Some(run) => run(bin.to_string(), args).await,
            None => {
                let mut e = crate::probe_env("");
                e.extend(env.iter().cloned());
                let dir = std::env::temp_dir().to_string_lossy().into_owned();
                let r = crate::run_command(bin, &args, &dir, Some(&e)).await;
                r.result.map(|()| r.stdout).map_err(|e| e.to_string())
            }
        };
        let at = self.now.as_ref().map_or_else(SystemTime::now, |f| f());
        match out {
            Err(e) => Usage {
                unavailable: CLI_FAILED.into(),
                fetched_at: Some(at),
                detail: format!("claude -p /usage: {e}"),
                ..Default::default()
            },
            Ok(out) => Usage { fetched_at: Some(at), ..usage_from_cli(&out) },
        }
    }
}

/// `cliLine`: the part of a line of Claude Code's stream-json read.
#[derive(Default, Deserialize)]
#[serde(default)]
struct CliLine {
    local_command: Option<String>,
    local_command_run: Option<CommandRun>,
    usage_report: Option<UsageReport>,
    message: Option<Message>,
    result: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct CommandRun {
    command: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct UsageReport {
    rate_limits: Option<RateLimits>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub(super) struct RateLimits {
    pub limits: Option<Vec<CliLimit>>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Message {
    content: Option<Vec<Content>>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Content {
    r#type: Option<String>,
    text: Option<String>,
}

/// `cliLimit`: one of the plan's usage rows, as the usage endpoint sent it.
#[derive(Default, Deserialize)]
#[serde(default)]
pub(super) struct CliLimit {
    kind: Option<String>,
    percent: Option<f64>,
    resets_at: Option<String>,
    scope: Option<Scope>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Scope {
    model: Option<ScopeModel>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ScopeModel {
    display_name: Option<String>,
}

/// `planHeader`: the line /usage starts a plan's report with ("You are
/// currently using your subscription to power your Claude Code usage").
static PLAN_HEADER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"power your Claude Code usage").expect("plan header regexp"));

/// `sessionTotals`: a row of the report of this call's own totals, which
/// /usage writes in place of the plan's when it can't read the plan
/// ("Estimated cost:  $0.0000", "Total duration (API):  0s").
static SESSION_TOTALS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m)^[\t\n\f\r ]*(Estimated cost|Total cost|Total duration \(API\)):").expect("totals regexp")
});

/// `textRow`: a row of /usage's text: "Current week (all models): 59% used · resets …".
static TEXT_ROW: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m)^[\t\n\f\r ]*Current (session|week \(([^)]*)\)):[\t\n\f\r ]*([0-9.]+)% used").expect("row regexp")
});

/// `usageFromCLI`: the windows read out of what `claude -p /usage` wrote.
pub(super) fn usage_from_cli(out: &[u8]) -> Usage {
    let mut usage = false; // it took /usage as its usage command
    let mut windows: Vec<Window> = Vec::new();
    let mut structured = false;
    let mut text = String::new();
    for line in out.split(|&c| c == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        let Ok(l) = serde_json::from_slice::<CliLine>(line) else { continue };
        if l.local_command.as_deref() == Some("usage")
            || l.local_command_run.as_ref().is_some_and(|r| r.command.as_deref() == Some("usage"))
        {
            usage = true;
        }
        if let Some(rl) = l.usage_report.as_ref().and_then(|r| r.rate_limits.as_ref())
            && !structured
        {
            structured = true;
            windows.extend(row_windows(rl.limits.as_deref().unwrap_or_default()));
        }
        if let Some(content) = l.message.as_ref().and_then(|m| m.content.as_ref()) {
            for c in content {
                if c.r#type.as_deref() == Some("text") {
                    text.push_str(c.text.as_deref().unwrap_or(""));
                    text.push('\n');
                }
            }
        }
        text.push_str(l.result.as_deref().unwrap_or(""));
        text.push('\n');
    }
    if !usage {
        return Usage {
            unavailable: CLI_UNSUPPORTED.into(),
            detail: "claude -p /usage: not its usage command in this version".into(),
            ..Default::default()
        };
    }
    if !structured {
        let mut seen = HashSet::new();
        for m in TEXT_ROW.captures_iter(&text) {
            let key = if &m[1] == "session" {
                "five_hour".to_string()
            } else {
                text_week_key(m.get(2).map_or("", |g| g.as_str()))
            };
            let Ok(v) = m[3].parse::<f64>() else { continue };
            if key.is_empty() || !seen.insert(key.clone()) {
                continue;
            }
            windows.push(Window { key, utilization: v, ..Default::default() });
        }
    }
    if windows.is_empty() {
        let (why, detail) = if PLAN_HEADER.is_match(&text) {
            (CLI_NO_READING, "claude -p /usage: a plan's report without its rows (its own reading failed)")
        } else if SESSION_TOTALS.is_match(&text) {
            (
                CLI_SESSION_ONLY,
                "claude -p /usage: only this call's own totals, no plan windows (its sign-in here does not read the plan)",
            )
        } else {
            (CLI_SESSION_ONLY, "claude -p /usage: no plan windows in its answer")
        };
        return Usage { unavailable: why.into(), detail: detail.into(), ..Default::default() };
    }
    Usage { windows: order_windows(windows), ..Default::default() }
}

/// `rowWindows`: the plan's usage rows read into windows; a row of another
/// kind, or without its percent, is left out.
fn row_windows(rows: &[CliLimit]) -> Vec<Window> {
    let mut out = Vec::new();
    for r in rows {
        let key = r.window_key();
        let Some(p) = r.percent else { continue };
        if key.is_empty() {
            continue;
        }
        out.push(Window {
            key,
            utilization: p,
            resets_at: r.resets_at.as_deref().and_then(parse_rfc3339),
            ..Default::default()
        });
    }
    out
}

/// `windowsFromRows`: the plan's usage rows read as every source reads
/// them (/usage's twin, get_usage's limits: 工单 #143): one window a key,
/// in the usage endpoint's order.
pub(super) fn windows_from_rows(rows: &[CliLimit]) -> Vec<Window> {
    order_windows(row_windows(rows))
}

/// `orderWindows`: the first window of each key, in the usage endpoint's
/// order.
fn order_windows(windows: Vec<Window>) -> Vec<Window> {
    let mut by_key = BTreeMap::new();
    for w in windows {
        by_key.entry(w.key.clone()).or_insert(Some(WindowJson { utilization: w.utilization, resets_at: w.resets_at }));
    }
    windows_from_response(&by_key)
}

impl CliLimit {
    /// `windowKey`: a usage row named as the usage endpoint's windows are
    /// (what the apps and the scheduler read): the session row five_hour,
    /// the week's seven_day, a model's week seven_day_<model>; a row of
    /// another kind is left out.
    fn window_key(&self) -> String {
        match self.kind.as_deref() {
            Some("session") => "five_hour".into(),
            Some("weekly_all") => "seven_day".into(),
            Some("weekly_scoped") => match self.scope.as_ref().and_then(|s| s.model.as_ref()) {
                Some(m) => model_week_key(m.display_name.as_deref().unwrap_or("")),
                None => String::new(),
            },
            _ => String::new(),
        }
    }
}

/// `textWeekKey`: a week row of the text named by what it is for: "all
/// models", "Sonnet only", "Opus".
fn text_week_key(what: &str) -> String {
    if what.trim().eq_ignore_ascii_case("all models") {
        return "seven_day".into();
    }
    let w = what.trim();
    model_week_key(w.strip_suffix(" only").unwrap_or(w))
}

static NOT_SLUG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^a-z0-9]+").expect("slug regexp"));

fn model_week_key(name: &str) -> String {
    let lower = name.to_lowercase();
    let slug = NOT_SLUG.replace_all(&lower, "_");
    let slug = slug.trim_matches('_');
    if slug.is_empty() { String::new() } else { format!("seven_day_{slug}") }
}
