//! The Codex CLI driven through `codex app-server` (Go's
//! `internal/provider/codex`, 工单 #320 M2.3): JSON-RPC over stdio, one
//! JSON object a line, without the "jsonrpc" field. Finding the CLI and
//! checking it (its version, `codex login status`, on purpose its models
//! and configuration, and, signed in and asked, its account's plan usage
//! from account/rateLimits/read); sessions on a thread of its own
//! (thread/start, thread/resume, a copy when another Codex program has the
//! thread open); archiving threads; reading one of its accounts
//! (account/read); its updates (npm's latest, `codex update`).
//!
//! Its sessions run with approvalPolicy "never": Aide's gate only sees
//! their calls ([`crate::Gate`] decides, the call runs whatever it says).
//!
//! Not here: Windows' `WindowsProgram` lookup (winapps.go) is M6.1's; off
//! Windows it finds nothing, as here. The machine's use of Codex threads
//! (aide-machine) is the machine's.
//!
//! # From Go's goroutines
//!
//! Go reads stdout in one goroutine that handles each line in turn (an
//! answer to a call, a notification, a request of Codex's) and queues the
//! events for another that hands them to the reader, merging drafts that
//! follow one another so reading never waits for that reader. Here
//! [`Proc::lines`] reads stdout into an unbounded queue, one task handles
//! the lines in order (it awaits the gate), and another hands the events
//! over from a queue that merges drafts as Go's does.

mod session;

#[cfg(test)]
mod tests;

use std::any::Any;
use std::sync::LazyLock;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use aide_proto::aide::identity::v1::AgentSpeed;
use aide_proto::aide::session::v1::FailureKind;
use async_trait::async_trait;
use buffa::EnumValue;
use regex::Regex;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::{
    AccountReader, AccountReading, Archiver, Check, Error, Failure, Home, Homed, Info, Model, PlanUsage, Problem, Proc,
    Settings, StartSpec, Started, USAGE_FAILED, USAGE_NONE, Updater, UsageWindow, app_without_cli, classify, exists,
    from_http_status, look_path, probe, probe_env, search_path,
};

pub use session::CodexSession;

/// `HomeVar`: Codex keeps its sign-in and settings where CODEX_HOME says
/// (工单 #191).
pub const HOME_VAR: &str = "CODEX_HOME";

/// `Provider`: Codex on this machine.
#[derive(Debug, Default)]
pub struct Provider {
    /// The PATH used to find binaries ("": the login shell's).
    pub path_env: String,
    /// Overrides discovery (tests use a fake CLI).
    pub binary: String,
    /// The account's folder its checks, models and usage run with
    /// (工单 #191).
    pub home: Home,
}

impl Provider {
    /// A provider running bin.
    pub fn with_binary(bin: impl Into<String>) -> Provider {
        Provider { binary: bin.into(), ..Default::default() }
    }

    fn binary(&self) -> String {
        if !self.binary.is_empty() {
            return self.binary.clone();
        }
        let home = if cfg!(windows) { std::env::var("USERPROFILE") } else { std::env::var("HOME") }.unwrap_or_default();
        let join = |p: &str| std::path::Path::new(&home).join(p).to_string_lossy().into_owned();
        let extra = vec![
            "/opt/homebrew/bin/codex".to_string(),
            "/usr/local/bin/codex".to_string(),
            join(".local/bin/codex"),
            "/Applications/ChatGPT.app/Contents/Resources/codex-cli/bin/codex".to_string(),
            "/Applications/Codex.app/Contents/Resources/codex".to_string(),
            join("Applications/ChatGPT.app/Contents/Resources/codex-cli/bin/codex"),
            join("Applications/Codex.app/Contents/Resources/codex"),
        ];
        // Go then asks Windows where it is (WindowsProgram, M6.1): off
        // Windows it knows of none.
        look_path("codex", &search_path(&self.path_env), &extra)
    }
}

static VERSION_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[0-9]+\.[0-9]+\.[0-9]+[-0-9A-Za-z_.]*").expect("version regexp"));

/// f within the deadline; None when it ran out first.
async fn until<T>(deadline: Option<Instant>, f: impl std::future::Future<Output = T>) -> Option<T> {
    match deadline {
        Some(d) => tokio::time::timeout_at(d.into(), f).await.ok(),
        None => Some(f.await),
    }
}

/// One request to an app server: its result, or the error it answered.
#[async_trait]
pub(crate) trait Call: Send {
    async fn call(&mut self, method: &str, params: Value) -> Result<Value, Error>;
}

/// `appServer`: a short-lived `codex app-server`, initialized, asked one
/// request after another. end stops it; dropped without, it is stopped
/// all the same.
struct AppServer {
    proc: Proc,
    lines: mpsc::UnboundedReceiver<Vec<u8>>,
    id: i64,
    deadline: Option<Instant>,
    ended: bool,
}

impl AppServer {
    async fn start(env: &[String], bin: &str, deadline: Option<Instant>) -> Result<AppServer, Error> {
        let proc = Proc::start(bin, &["app-server".to_string()], "", Some(env))?;
        let (tx, lines) = mpsc::unbounded_channel();
        let reader = proc.clone();
        tokio::spawn(async move {
            let _ = reader
                .lines(move |l| {
                    let _ = tx.send(l.to_vec());
                })
                .await;
        });
        let mut s = AppServer { proc, lines, id: 0, deadline, ended: false };
        if let Err(e) = s.call("initialize", json!({"clientInfo": {"name": "aide", "version": "0.1.0"}})).await {
            s.end().await;
            return Err(e);
        }
        Ok(s)
    }

    /// Go's deferred in.Close and wait: its input ends, and it exits; one
    /// that does not is stopped once the check's time is over.
    async fn end(&mut self) {
        self.ended = true;
        let grace = self.deadline.map_or(Duration::from_secs(10), |d| d.saturating_duration_since(Instant::now()));
        self.proc.stop(grace).await;
    }
}

impl Drop for AppServer {
    fn drop(&mut self) {
        if !self.ended
            && let Ok(h) = tokio::runtime::Handle::try_current()
        {
            let p = self.proc.clone();
            h.spawn(async move { p.stop(Duration::ZERO).await });
        }
    }
}

#[async_trait]
impl Call for AppServer {
    async fn call(&mut self, method: &str, params: Value) -> Result<Value, Error> {
        self.id += 1;
        let b = json!({"id": self.id, "method": method, "params": params}).to_string();
        let ended = || Error::new(format!("codex app-server ended before answering {method}"));
        until(self.deadline, self.proc.write_line(b.as_bytes())).await.ok_or_else(ended)??;
        loop {
            let Some(Some(line)) = until(self.deadline, self.lines.recv()).await else { return Err(ended()) };
            let Ok(m) = serde_json::from_slice::<Value>(&line) else { continue };
            if m.get("id").and_then(Value::as_i64) != Some(self.id) {
                continue;
            }
            if let Some(e) = m.get("error").filter(|e| !e.is_null()) {
                return Err(Error::new(e.get("message").and_then(Value::as_str).unwrap_or("")));
            }
            return Ok(m.get("result").cloned().unwrap_or(Value::Null));
        }
    }
}

/// `alreadySo`: Codex's answer to archiving an archived thread ("no rollout
/// found") or unarchiving one that is not ("no archived rollout found").
fn already_so(e: &Error) -> bool {
    e.text().contains("rollout found")
}

fn str_of<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

fn failed_usage(detail: String) -> PlanUsage {
    PlanUsage { at: Some(SystemTime::now()), unavailable: USAGE_FAILED.into(), detail, ..Default::default() }
}

/// `catalog`: Codex's app server asked for the models it offers and the
/// configuration its sessions follow unless told otherwise and, with
/// usage, then its account's plan usage (account/rateLimits/read); the
/// usage is None when not asked.
async fn catalog(
    env: &[String],
    bin: &str,
    with_usage: bool,
    deadline: Option<Instant>,
) -> (Vec<Model>, Settings, Option<PlanUsage>, Result<(), Error>) {
    let (mut models, mut own, mut usage) = (Vec::new(), Settings::default(), None);
    let r = match AppServer::start(env, bin, deadline).await {
        Err(e) => Err(e),
        Ok(mut srv) => {
            let (m, o, err) = catalog_from(&mut srv).await;
            (models, own) = (m, o);
            let r = match err {
                Some(e) => Err(e),
                None => {
                    if with_usage {
                        usage = Some(usage_from(&mut srv).await);
                    }
                    Ok(())
                }
            };
            srv.end().await;
            r
        }
    };
    if with_usage && usage.is_none() {
        usage = Some(failed_usage("codex account/rateLimits/read: not asked (the app-server failed first)".into()));
    }
    (models, own, usage, r)
}

/// `catalogFrom`: model/list, then config/read: the models, and what a
/// session runs with unless told (its configuration's, else the default
/// model's). The models found stand when config/read fails.
pub(crate) async fn catalog_from(c: &mut dyn Call) -> (Vec<Model>, Settings, Option<Error>) {
    let mut own = Settings::default();
    let list = match c.call("model/list", json!({})).await {
        Ok(v) => v,
        Err(e) => return (Vec::new(), own, Some(e)),
    };
    let data: Vec<Value> = list.get("data").and_then(Value::as_array).cloned().unwrap_or_default();
    let mut models = Vec::new();
    for m in &data {
        let efforts: Vec<String> = m
            .get("supportedReasoningEfforts")
            .and_then(Value::as_array)
            .map(|es| es.iter().map(|e| str_of(e, "reasoningEffort").to_string()).collect())
            .unwrap_or_default();
        models.push(Model {
            id: str_of(m, "id").into(),
            name: str_of(m, "displayName").into(),
            efforts: (!efforts.is_empty()).then_some(efforts),
            ..Default::default()
        });
        if m.get("isDefault").and_then(Value::as_bool).unwrap_or(false) && own.model.is_empty() {
            (own.model, own.effort) = (str_of(m, "id").into(), str_of(m, "defaultReasoningEffort").into());
        }
    }
    let cfg = match c.call("config/read", json!({})).await {
        Ok(v) => v,
        Err(e) => return (models, own, Some(e)),
    };
    let cfg = cfg.get("config").cloned().unwrap_or(Value::Null);
    let model = str_of(&cfg, "model");
    if !model.is_empty() {
        (own.model, own.effort) = (model.into(), String::new());
        for m in &data {
            if str_of(m, "id") == model {
                own.effort = str_of(m, "defaultReasoningEffort").into();
            }
        }
    }
    let effort = str_of(&cfg, "model_reasoning_effort");
    if !effort.is_empty() {
        own.effort = effort.into();
    }
    own.speed = EnumValue::from(match str_of(&cfg, "service_tier") {
        "priority" | "fast" => AgentSpeed::AGENT_SPEED_FAST,
        _ => AgentSpeed::AGENT_SPEED_STANDARD,
    });
    (models, own, None)
}

/// `usageFrom`: account/rateLimits/read (工单 #143, after upstream
/// 1c862bde; Codex 0.171, testdata/codex-0.171-rate-limits-read.json): the
/// account's windows as account/rateLimits/updated tells them in a turn,
/// primary and secondary, either null, each how much of it is used (a
/// whole percent), how long it is and when it starts again (Unix seconds),
/// and the plan. A window is named as the Claude usage endpoint names its
/// own (工单 #86): five hours five_hour, a week seven_day, any other
/// window_<n>m.
pub(crate) async fn usage_from(c: &mut dyn Call) -> PlanUsage {
    let mut u = PlanUsage { at: Some(SystemTime::now()), ..Default::default() };
    let res = match c.call("account/rateLimits/read", Value::Null).await {
        Ok(v) => v,
        Err(e) => {
            (u.unavailable, u.detail) = (USAGE_FAILED.into(), format!("codex account/rateLimits/read: {e}"));
            return u;
        }
    };
    let rl = res.get("rateLimits").cloned().unwrap_or(Value::Null);
    u.plan = str_of(&rl, "planType").into();
    for w in [rl.get("primary"), rl.get("secondary")].into_iter().flatten() {
        let (Some(used), Some(mins)) = (
            w.get("usedPercent").and_then(Value::as_f64),
            w.get("windowDurationMins").and_then(Value::as_u64).and_then(|m| u32::try_from(m).ok()),
        ) else {
            continue;
        };
        if mins == 0 {
            continue;
        }
        let resets = w.get("resetsAt").and_then(Value::as_i64).unwrap_or(0);
        u.windows.push(UsageWindow {
            key: window_key(mins),
            utilization: used,
            resets_at: (resets > 0).then(|| UNIX_EPOCH + Duration::from_secs(resets as u64)),
            ..Default::default()
        });
    }
    u.windows.sort_by_key(|w| window_minutes(&w.key));
    if u.windows.is_empty() {
        (u.unavailable, u.detail) = (
            USAGE_NONE.into(),
            "codex account/rateLimits/read: no window (an API key, or a plan without limits)".into(),
        );
    }
    u
}

/// `windowKey`.
pub(crate) fn window_key(mins: u32) -> String {
    match mins {
        300 => "five_hour".into(),
        10_080 => "seven_day".into(),
        _ => format!("window_{mins}m"),
    }
}

/// `windowMinutes`: orders the windows the shortest first.
pub(crate) fn window_minutes(key: &str) -> u32 {
    match key {
        "five_hour" => 300,
        "seven_day" => 10_080,
        _ => {
            let digits: String =
                key.strip_prefix("window_").unwrap_or("").chars().take_while(char::is_ascii_digit).collect();
            digits.parse().unwrap_or(0)
        }
    }
}

/// `turnError`: the app-server's TurnError.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct TurnError {
    pub message: String,
    pub additional_details: String,
    pub codex_error_info: Value,
}

impl TurnError {
    /// Reads one from its JSON (missing or null fields empty).
    pub(crate) fn from_value(v: &Value) -> TurnError {
        TurnError {
            message: str_of(v, "message").into(),
            additional_details: str_of(v, "additionalDetails").into(),
            codex_error_info: v.get("codexErrorInfo").cloned().unwrap_or(Value::Null),
        }
    }

    /// `failure`: codexErrorInfo (a string code, or an object keyed by the
    /// code with an optional httpStatusCode) mapped to a failure kind; the
    /// message text decides when the code says nothing.
    pub(crate) fn failure(&self) -> Failure {
        let msg = format!("{} {}", self.message, self.additional_details).trim().to_string();
        let mut f = Failure::new(codex_failure_kind(&self.codex_error_info), msg);
        if let Value::Object(m) = &self.codex_error_info {
            for v in m.values() {
                f.http_status = http_status_code(v);
            }
        }
        if f.kind == FailureKind::FAILURE_KIND_UNSPECIFIED {
            f.kind = classify(&f.message);
        }
        f
    }
}

fn http_status_code(v: &Value) -> i32 {
    v.get("httpStatusCode").and_then(Value::as_i64).and_then(|n| i32::try_from(n).ok()).unwrap_or(0)
}

/// `CodexFailureKind`: a codexErrorInfo value's failure kind (UNSPECIFIED:
/// it says none).
pub fn codex_failure_kind(info: &Value) -> FailureKind {
    use FailureKind::*;
    match info {
        Value::String(code) => match code.as_str() {
            "contextWindowExceeded" => FAILURE_KIND_CONTEXT_OVERFLOW,
            "sessionBudgetExceeded" => FAILURE_KIND_LIMIT_REACHED,
            "usageLimitExceeded" => FAILURE_KIND_QUOTA,
            "rateLimitExceeded" | "serverOverloaded" | "flexUnavailable" => FAILURE_KIND_RATE_LIMIT,
            "cyberPolicy" | "misalignmentPolicyViolation" | "tooManyDenials" => FAILURE_KIND_REFUSED,
            "internalServerError" => FAILURE_KIND_PROVIDER_ERROR,
            "unauthorized" => FAILURE_KIND_AUTH,
            "badRequest" => FAILURE_KIND_INVALID_REQUEST,
            _ => FAILURE_KIND_UNSPECIFIED,
        },
        // Go decodes it as a map of objects: any other value says nothing.
        Value::Object(m) if m.values().all(|v| v.is_object() || v.is_null()) => {
            for (k, v) in m {
                match k.as_str() {
                    "httpConnectionFailed"
                    | "responseStreamConnectionFailed"
                    | "responseStreamDisconnected"
                    | "responseTooManyFailedAttempts" => {
                        let kind = from_http_status(http_status_code(v), "");
                        return if kind != FAILURE_KIND_UNSPECIFIED { kind } else { FAILURE_KIND_NETWORK };
                    }
                    "activeTurnNotSteerable" => return FAILURE_KIND_INVALID_REQUEST,
                    _ => {}
                }
            }
            FAILURE_KIND_UNSPECIFIED
        }
        _ => FAILURE_KIND_UNSPECIFIED,
    }
}

#[async_trait]
impl crate::Provider for Provider {
    fn name(&self) -> String {
        "codex".into()
    }

    async fn discover(&self, check: Check) -> Info {
        let mut info = Info { name: "codex".into(), ..Default::default() };
        let bin = self.binary();
        if !exists(&bin) {
            (info.problem, info.detail) = (Problem::NotFound, "codex not found".into());
            if self.binary.is_empty() {
                let app = app_without_cli(&["Codex.app", "ChatGPT.app"]);
                if !app.is_empty() {
                    (info.problem, info.detail) = (Problem::AppWithoutCli, app);
                }
            }
            return info;
        }
        info.binary = bin.clone();
        let check = check.within(Duration::from_secs(20));
        let env = self.home.with_home(&probe_env(&self.path_env), HOME_VAR);
        // Its --version is a reading of its version, no verdict on whether
        // it runs (工单 #176): one that fails as a program does (an exit,
        // what it printed) leaves its version unknown, and what its
        // sessions do says the rest. What tells why it can't run is kept:
        // a runtime missing, no processes left, a launcher with no agent,
        // no answer.
        let (out, problem, detail) = probe(&env, &bin, &["--version".into()], check.deadline).await;
        match problem {
            Problem::None => {
                info.version = VERSION_RE.find(&String::from_utf8_lossy(&out)).map_or("", |m| m.as_str()).to_string();
            }
            Problem::Failed => {}
            _ => {
                (info.problem, info.detail) = (problem, detail);
                return info;
            }
        }
        info.available = true;
        let login_args = ["login".to_string(), "status".to_string()];
        let login = crate::run_command(&bin, &login_args, "", Some(&env));
        if let Some(r) = until(check.deadline, login).await
            && r.result.is_ok()
            && (String::from_utf8_lossy(&r.stdout).contains("Logged in")
                || String::from_utf8_lossy(&r.stderr).contains("Logged in"))
        {
            info.logged_in = true;
        }
        // Its models come from a `codex app-server` it starts: only on
        // purpose (工单 #112), else an earlier list stands. Signed in, the
        // same app-server is asked its account's plan usage too, when the
        // machine reads plan usage (工单 #143).
        if check.on_purpose {
            let with_usage = check.ask_usage && info.logged_in;
            (info.models, info.own, info.plan_usage, _) = catalog(&env, &bin, with_usage, check.deadline).await;
        } else {
            info.models_skipped = true;
        }
        info.all_models = !info.models.is_empty();
        info
    }

    async fn start(&self, spec: StartSpec) -> Result<Started, Error> {
        let bin = self.binary();
        if bin.is_empty() {
            return Err(Error::new("codex not found"));
        }
        session::start(&bin, spec).await
    }

    fn as_archiver(&self) -> Option<&dyn Archiver> {
        Some(self)
    }

    fn as_homed(&self) -> Option<&dyn Homed> {
        Some(self)
    }

    fn as_account_reader(&self) -> Option<&dyn AccountReader> {
        Some(self)
    }

    fn as_updater(&self) -> Option<&dyn Updater> {
        Some(self)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

impl Homed for Provider {
    /// Codex keeps its sign-in and settings where CODEX_HOME says.
    fn home_var(&self) -> String {
        HOME_VAR.into()
    }

    fn set_home(&self, dir: &str) {
        self.home.set_home(dir)
    }

    fn home_dir(&self) -> String {
        self.home.home_dir()
    }
}

#[async_trait]
impl Archiver for Provider {
    /// `Archive`: a session's thread archived (or unarchived) in Codex, so
    /// the Codex apps list only the threads of sessions still in use. Codex
    /// refuses to archive a thread twice, or to unarchive one that is not
    /// archived: either way the thread is already as asked. It asks the
    /// Codex of the thread's account (env), not the one active now:
    /// another's has no such thread, and would answer that it is already
    /// so.
    async fn archive(&self, r#ref: &str, archived: bool, env: Option<Vec<String>>) -> Result<(), Error> {
        let bin = self.binary();
        if bin.is_empty() {
            return Err(Error::new("codex not found"));
        }
        let method = if archived { "thread/archive" } else { "thread/unarchive" };
        let mut e = probe_env(&self.path_env);
        e.extend(env.unwrap_or_default());
        let mut srv = AppServer::start(&e, &bin, None).await?;
        let r = srv.call(method, json!({"threadId": r#ref})).await;
        srv.end().await;
        match r {
            Err(e) if !already_so(&e) => Err(e),
            _ => Ok(()),
        }
    }
}

#[async_trait]
impl AccountReader for Provider {
    /// `ReadAccount`: a `codex app-server` started with CODEX_HOME at home
    /// ("" its normal folder) asked its account/read (工单 #294: Codex
    /// 0.178's schema, a ChatGPT sign-in's email, none for an API key, null
    /// signed out) and, with usage and signed in, its
    /// account/rateLimits/read, as a check asks the active account's.
    async fn read_account(&self, check: Check, home: &str, _version: &str, usage: bool) -> AccountReading {
        let mut r = AccountReading::default();
        let bin = self.binary();
        if !exists(&bin) {
            return r;
        }
        let check = check.within(Duration::from_secs(20));
        let mut env = probe_env(&self.path_env);
        if !home.is_empty() {
            env.push(format!("{HOME_VAR}={home}"));
        }
        let res = match AppServer::start(&env, &bin, check.deadline).await {
            Err(e) => Err(e),
            Ok(mut srv) => {
                let res = srv.call("account/read", json!({"refreshToken": false})).await;
                if let Ok(v) = &res {
                    let account = v.get("account").filter(|a| !a.is_null());
                    (r.told, r.signed_in) = (true, account.is_some());
                    if let Some(a) = account {
                        r.r#as = str_of(a, "email").into();
                    }
                    if usage && r.signed_in {
                        r.usage = Some(usage_from(&mut srv).await);
                    }
                }
                srv.end().await;
                res
            }
        };
        if usage
            && !r.told
            && let Err(e) = res
        {
            r.usage = Some(failed_usage(format!("codex account/read: {e}")));
        }
        r
    }
}

#[async_trait]
impl Updater for Provider {
    /// `LatestRelease`: Codex's newest release, as npm tags it latest
    /// (工单 #178).
    async fn latest_release(&self) -> Result<String, Error> {
        crate::npm_latest("@openai/codex").await
    }

    /// `UpdateCommand`: `codex update`, Codex's own updater (工单 #178).
    fn update_command(&self) -> (String, Vec<String>) {
        (self.binary(), vec!["update".into()])
    }
}
