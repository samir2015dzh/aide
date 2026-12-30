//! `models.go`: Claude Code's models on this machine (工单 #99): it takes
//! aliases ("opus", "sonnet", …) and resolves each to a specific model for
//! the account it is signed in to. It says which, and which model it runs
//! unless told, to the initialize control request its SDK sends
//! (supportedModels): each model's value, display name, resolvedModel and
//! reasoning efforts. Nothing goes to a model for it, and no session is
//! kept.

use std::time::{Duration, Instant, SystemTime};

use serde::Deserialize;
use serde_json::Value;

use super::cliusage::{RateLimits, windows_from_rows};
use super::usage::windows_from_value;
use crate::{Model, PlanUsage, Proc, USAGE_FAILED, USAGE_NONE};

/// `modelsArgs`: Claude Code started to answer one initialize request: no
/// session saved, no MCP server started, no hook run (the owner's
/// SessionStart hooks run in every session that starts, this is none).
pub(super) const MODELS_ARGS: [&str; 12] = [
    "-p",
    "--input-format",
    "stream-json",
    "--output-format",
    "stream-json",
    "--verbose",
    "--no-session-persistence",
    "--strict-mcp-config",
    "--mcp-config",
    r#"{"mcpServers":{}}"#,
    "--settings",
    r#"{"disableAllHooks":true}"#,
];

const MODELS_REQUEST: &str =
    r#"{"type":"control_request","request_id":"aide-models","request":{"subtype":"initialize"}}"#;

/// `usageRequest`: the same process, once it answered initialize, asked
/// for the account's plan usage (工单 #143, after upstream 1c862bde):
/// get_usage, skip_behaviors so it reads only the plan's limits, not every
/// transcript.
const USAGE_REQUEST: &str =
    r#"{"type":"control_request","request_id":"aide-usage","request":{"subtype":"get_usage","skip_behaviors":true}}"#;

/// `modelsWait` bounds asking Claude Code for its models; `usageWait` is
/// what asking its usage adds.
pub(super) const MODELS_WAIT: Duration = Duration::from_secs(8);
pub(super) const USAGE_WAIT: Duration = Duration::from_secs(10);

fn failed_usage(asked: bool, detail: String) -> Option<PlanUsage> {
    asked.then(|| PlanUsage {
        at: Some(SystemTime::now()),
        unavailable: USAGE_FAILED.into(),
        detail,
        ..Default::default()
    })
}

/// Go's Duration.String for the waits: "10s", "300ms", "1.5s".
fn go_duration(d: Duration) -> String {
    if d < Duration::from_secs(1) {
        return format!("{}ms", d.as_millis());
    }
    let s = format!("{:.9}", d.as_secs_f64());
    format!("{}s", s.trim_end_matches('0').trim_end_matches('.'))
}

/// `listModels`: Claude Code at bin asked for its models, in an empty
/// folder so no project's settings count. own is the specific model it
/// runs unless told ("" when it did not say). None when it does not
/// answer so (one older than its models list). with_usage: it is then
/// asked its plan usage too (get_usage), before its input ends; the usage
/// is None when not asked. waits are Go's modelsWait and usageWait
/// (tests shorten them); deadline is the check's.
pub(super) async fn list_models(
    env: &[String],
    bin: &str,
    with_usage: bool,
    waits: (Duration, Duration),
    deadline: Option<Instant>,
) -> (Vec<Model>, String, Option<PlanUsage>) {
    let (models_wait, usage_wait) = waits;
    let fail = |e: String| (Vec::new(), String::new(), failed_usage(with_usage, format!("claude get_usage: {e}")));
    let dir = match tempfile::Builder::new().prefix("aide-claude-models-").tempdir() {
        Ok(d) => d,
        Err(e) => return fail(e.to_string()),
    };
    // It answers within a second or so; one that does not (stuck starting,
    // or not Claude Code) is stopped with all it started, so the check goes
    // on without its models and nothing is left running. Its usage, read
    // from Anthropic, gets a little longer.
    let wait = if with_usage { models_wait + usage_wait } else { models_wait };
    let mut until = Instant::now() + wait;
    if let Some(d) = deadline {
        until = until.min(d);
    }
    let args: Vec<String> = MODELS_ARGS.iter().map(|s| s.to_string()).collect();
    let proc = match Proc::start(bin, &args, &dir.path().to_string_lossy(), Some(env)) {
        Ok(p) => p,
        Err(e) => return fail(e.to_string()),
    };
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();
    let reader = proc.clone();
    tokio::spawn(async move {
        let _ = reader
            .lines(|l| {
                let _ = tx.send(l.to_vec());
            })
            .await;
    });
    let wrote = proc.write_line(MODELS_REQUEST.as_bytes()).await;
    if wrote.is_err() || !with_usage {
        // Only the models: its input ends with the one request; it exits
        // then, or is stopped once the wait is over.
        let p = proc.clone();
        let left = until.saturating_duration_since(Instant::now());
        tokio::spawn(async move { p.stop(left).await });
    }
    let r = read_answers(&proc, &mut rx, with_usage, until, usage_wait).await;
    // Done with it: whatever it still runs is stopped, its group with it.
    proc.stop(Duration::ZERO).await;
    drop(dir);
    r
}

async fn read_answers(
    proc: &Proc,
    rx: &mut tokio::sync::mpsc::UnboundedReceiver<Vec<u8>>,
    with_usage: bool,
    until: Instant,
    usage_wait: Duration,
) -> (Vec<Model>, String, Option<PlanUsage>) {
    let (mut models, mut own) = (Vec::new(), String::new());
    let mut got_models = false;
    // Its usage gets usage_wait from its models' answer: one that does not
    // answer get_usage (a version without it) is not waited on past that.
    let mut usage_by: Option<Instant> = None;
    loop {
        let line = tokio::select! {
            l = rx.recv() => l,
            _ = tokio::time::sleep_until(until.into()) => None,
            _ = tokio::time::sleep_until(usage_by.unwrap_or(until).into()), if usage_by.is_some() => {
                return (models, own, failed_usage(true, format!("claude get_usage: no answer in {}", go_duration(usage_wait))));
            }
        };
        let Some(line) = line else {
            if !got_models {
                (models, own) = (Vec::new(), String::new());
            }
            return (
                models,
                own,
                failed_usage(with_usage, "claude get_usage: no answer (this version may not take it)".into()),
            );
        };
        let has = |s: &[u8]| line.windows(s.len()).any(|w| w == s);
        if !got_models && has(br#""aide-models""#) {
            if let Some((ms, o)) = models_from(&line) {
                (models, own, got_models) = (ms, o, true);
                if !with_usage {
                    continue;
                }
                if let Err(e) = proc.write_line(USAGE_REQUEST.as_bytes()).await {
                    return (models, own, failed_usage(true, format!("claude get_usage: {e}")));
                }
                usage_by = Some(Instant::now() + usage_wait);
            }
            continue;
        }
        if with_usage
            && got_models
            && has(br#""aide-usage""#)
            && let Some(mut u) = usage_from(&line)
        {
            u.at = Some(SystemTime::now());
            return (models, own, Some(u));
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct UsageAnswer {
    r#type: Option<String>,
    response: Option<UsageResponse>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct UsageResponse {
    subtype: Option<String>,
    request_id: Option<String>,
    error: Option<String>,
    response: Option<UsageBody>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct UsageBody {
    subscription_type: Option<String>,
    rate_limits_available: Option<bool>,
    rate_limits: Option<Value>,
}

/// `usageFrom`: get_usage's answer read (Claude Code 2.1.330,
/// testdata/claude/claude-2.1.330-get-usage.json). Its rate_limits are the usage
/// endpoint's answer as it came (docs/claude-usage.md §3), with the plan's
/// rows in limits as /usage's structured twin has them (cliusage.rs), so
/// it reads into the same windows as the other sources of 工单 #86: the
/// rows first (they name a model's own week), else the endpoint's windows.
/// None: it is not the answer to get_usage (an error answer is one too, no
/// windows).
pub(super) fn usage_from(line: &[u8]) -> Option<PlanUsage> {
    let a: UsageAnswer = serde_json::from_slice(line).ok()?;
    let resp = a.response.unwrap_or_default();
    if a.r#type.as_deref() != Some("control_response") || resp.request_id.as_deref() != Some("aide-usage") {
        return None;
    }
    if resp.subtype.as_deref() != Some("success") {
        let why = format!("refused {}", resp.error.unwrap_or_default());
        return Some(PlanUsage {
            unavailable: USAGE_FAILED.into(),
            detail: format!("claude get_usage: {}", why.trim()),
            ..Default::default()
        });
    }
    let r = resp.response.unwrap_or_default();
    let mut u = PlanUsage { plan: r.subscription_type.unwrap_or_default(), ..Default::default() };
    if r.rate_limits_available.unwrap_or(false) {
        let raw = r.rate_limits.unwrap_or(Value::Null);
        if let Ok(rows) = serde_json::from_value::<RateLimits>(raw.clone()) {
            u.windows = windows_from_rows(rows.limits.as_deref().unwrap_or_default());
        }
        if u.windows.is_empty() {
            u.windows = windows_from_value(&raw).unwrap_or_default();
        }
    }
    if u.windows.is_empty() {
        (u.unavailable, u.detail) =
            (USAGE_NONE.into(), "claude get_usage: no plan windows (not a plan sign-in)".into());
    }
    Some(u)
}

/// `parseModels`: the answer to the initialize request read out of Claude
/// Code's stream-json lines.
#[cfg(test)]
pub(super) fn parse_models(out: &[u8]) -> (Vec<Model>, String) {
    for line in out.split(|&c| c == b'\n') {
        if let Some(r) = models_from(line.strip_suffix(b"\r").unwrap_or(line)) {
            return r;
        }
    }
    (Vec::new(), String::new())
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ModelsAnswer {
    r#type: Option<String>,
    response: Option<ModelsResponse>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ModelsResponse {
    request_id: Option<String>,
    response: Option<ModelsBody>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ModelsBody {
    models: Option<Vec<ModelEntry>>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct ModelEntry {
    value: Option<String>,
    display_name: Option<String>,
    resolved_model: Option<String>,
    supports_effort: Option<bool>,
    supported_effort_levels: Option<Vec<String>>,
}

/// `modelsFrom`: one line read as the answer to the initialize request;
/// None when it is not that answer.
pub(super) fn models_from(line: &[u8]) -> Option<(Vec<Model>, String)> {
    let l: ModelsAnswer = serde_json::from_slice(line).ok()?;
    let resp = l.response.unwrap_or_default();
    if l.r#type.as_deref() != Some("control_response") || resp.request_id.as_deref() != Some("aide-models") {
        return None;
    }
    let (mut models, mut own) = (Vec::new(), String::new());
    for m in resp.response.unwrap_or_default().models.unwrap_or_default() {
        let value = m.value.unwrap_or_default();
        let resolved = m.resolved_model.unwrap_or_default();
        if value == "default" {
            // What it runs unless told: no --model.
            own = resolved;
            continue;
        }
        if value.is_empty() {
            continue;
        }
        let mut x = Model {
            id: value,
            name: m.display_name.unwrap_or_default(),
            resolved: resolved.clone(),
            ..Default::default()
        };
        if x.resolved == x.id {
            x.resolved.clear();
        }
        if m.supports_effort.unwrap_or(false) {
            x.efforts = m.supported_effort_levels;
        }
        models.push(x);
    }
    Some((models, own))
}
