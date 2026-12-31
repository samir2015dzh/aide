//! Coding agents that speak the
//! Agent Client Protocol (JSON-RPC 2.0 over stdio, one message a line):
//! Gemini CLI, Cursor, Copilot, OpenCode, Qwen, Goose and the others of
//! [`AGENTS`], and any the owner adds.
//!
//! This is its first part (工单 #320 M2.4): the JSON-RPC framing, the
//! handshake (initialize, authenticate), sessions (session/new, /fork,
//! /resume, /load), turns (session/prompt and its content blocks,
//! session/cancel, session/close), the agent's updates (message and thought
//! chunks, tool calls and their results, usage, banners), permission
//! requests (the gate, and ACPAutoAllow's whitelist and owner questions),
//! elicitation forms, and modes and models (config options or the older
//! session/set_mode and session/set_model), with Discover by the
//! handshake.
//!
//! Its second part (M2.5): Antigravity's background tasks, DeepSeek
//! Harness's permission presets, the DSH desktop app's providers, its models
//! before its first session, its first turn sent again for a key not loaded
//! yet, its compactions read from its log, DSH Desktop's native sessions
//! (`_aide/turn`, `_aide/steer`, `_aide/set_title`) and its archived
//! sessions, with what they read of DSH's home (`dshnative`).
//!
//! Its third part (M2.6): Antigravity's own ways (its live gate, model
//! catalogs, sign-in state and plan usage), Kimi's models, desktop apps'
//! CLIs and their versions, ACP login and client names. The ACP registry
//! and the model catalog are the aide-catalog crate's.

mod agyusage;
mod antigravity;
mod apps;
mod autoallow;
mod banner;
mod classify;
mod config;
mod dsh;
pub mod dshnative;
mod handshake;
mod kimi;
mod login;
mod models;
mod session;
mod yaml;
// M5.3: DSH's sessions read as Aide's.
mod dshlock;
pub mod dshtranscript;

pub mod agents;

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime};

use aide_proto::aide::session::v1::FailureKind;
use async_trait::async_trait;
use serde_json::{Value, json};

pub use agents::{AGENTS, antigravity_dir, providers};
pub use autoallow::{PERM_ALLOW_ONCE, PERM_ALLOW_SESSION, PERM_DENY, classify_auto_allow};
pub use classify::{ToolCall, ToolContent, classify};
pub use config::normalize_models;
pub use config::{NamedModel, model_names};
pub use handshake::Greeting;
pub use login::NO_LOGOUT;
pub use models::{client_names, enrich_antigravity_model};
pub use session::AcpSession;

use crate::{
    ArchiveReader, Capabilities, Check, ConversationRollbacker, Error, Home, Homed, Info, Problem, StartSpec, Started,
    app_without_cli, exists, fail, look_path, probe, probe_env, search_path,
};

/// `Agent`: how to start one ACP agent.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Agent {
    /// The provider's name ("gemini").
    pub name: String,
    /// The program, looked up on PATH.
    pub command: String,
    /// Its arguments that serve ACP on stdio.
    pub args: Vec<String>,
    /// Other places it is installed; relative ones are under $HOME.
    pub paths: Vec<String>,
    /// Other forms of its program, looked for before paths: one found runs
    /// with its own args in place of the agent's.
    pub layouts: Vec<Layout>,
    /// The names its Windows installers list it by, for finding command
    /// where Windows says it is installed (windows_program).
    pub names: Vec<String>,
    /// Desktop apps whose own copy of the CLI is used when there is no
    /// other.
    pub apps: Vec<App>,
    /// The vendor's desktop apps that don't bring this CLI: installed
    /// without it, the agent says the CLI is what is missing.
    pub desktop_apps: Vec<String>,
    /// `authenticate` method ids in order of preference: the first one the
    /// agent offers is sent before any session call.
    pub auth: Vec<String>,
    /// Its modes are DeepSeek Harness's permission presets, chosen as a
    /// session's process starts (M2.5).
    pub dsh_presets: bool,
    /// The version its handshake names is not its own (DeepSeek Harness's
    /// bridge always says 0.0.1, 工单 #225): its CLI's --version is.
    pub version_not_in_handshake: bool,
    /// An agent the owner added on the machine: its command may be a path
    /// (relative to dir), and Discover needs only the handshake.
    pub custom: bool,
    /// Added to its environment ("NAME=value").
    pub env: Vec<String>,
    /// The folder its process starts in ("" the session's); the session's
    /// folder is the cwd it is given over ACP either way.
    pub dir: String,
}

/// `Layout`: a program file (relative: under $HOME) and the arguments that
/// make it serve ACP on stdio.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Layout {
    pub path: String,
    pub args: Vec<String>,
}

/// `App`: a desktop app (Electron, macOS or Windows) that keeps the
/// agent's CLI as a script its executable runs as Node; paths are inside
/// the app's folder, looked for in the user's Applications (a Mac's) or
/// Programs (Windows), then the system's, then (Windows) wherever Windows
/// says it is installed (its uninstall entry, App Paths, the program
/// running now), with any of windows.exes as its executable.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct App {
    pub bundle: String,
    pub exec: String,
    pub script: String,
    pub windows: crate::WindowsApp,
}

/// `Provider`: an ACP agent on this machine.
#[derive(Debug, Default)]
pub struct Provider {
    pub agent: Agent,
    /// The PATH binaries are looked for on ("": the login shell's).
    pub path_env: String,
    /// Overrides discovery (tests run the fake agent).
    pub binary: String,
    /// The account's folder its checks and sessions run with (工单 #191).
    pub home: Home,
    /// How a session of DSH's is to run in DSH Desktop itself (工单
    /// #303); None: by a process of its own.
    pub native: Option<Arc<dyn NativeSessions>>,
    seen: Mutex<Seen>,
    greeted: Mutex<handshake::Kept>,
    /// What DSH's sessions here offer, found before any (工单 #166).
    probe: tokio::sync::Mutex<dsh::DshProbe>,
    /// How background tasks are followed (tests make it quick).
    pub(crate) timing: session::Timing,
    /// Antigravity's model catalogs, by context and scope (models.rs).
    catalogs: Arc<models::Catalogs>,
    /// The name Aide gives itself to the agent ("" its own, 工单 #187).
    client: Mutex<String>,
    /// The folders desktop apps are looked for in (empty: the system's;
    /// tests set their own).
    pub(crate) app_dirs: Vec<String>,
    /// Where Windows says an app is installed (None: as Windows says,
    /// windows_app_dirs; tests set their own).
    pub(crate) windows_dirs: Option<Vec<String>>,
    /// How long Antigravity's /usage waits for its commands (None:
    /// agyusage::OFFERS_WAIT).
    pub(crate) usage_offers_wait: Option<Duration>,
}

/// `Native`: a session the DSH Host in DSH Desktop runs as its own:
/// command speaks ACP on stdio for it (`aided dsh-bridge acp`), the agent
/// behind it the Host. Beyond ACP it takes _aide/steer and _aide/set_title,
/// and tells of turns begun in DSH Desktop (_aide/turn;
/// docs/dsh-takeover.md §2.4).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Native {
    pub command: Vec<String>,
    /// Names the workspace DSH makes for the session's folder, when it has
    /// none ("": DSH's own name for it).
    pub workspace_title: String,
}

/// How a session of DSH's is to run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DshRun {
    /// By a DSH of Aide's own (`dsh --profile acp`): it was never to run in
    /// DSH Desktop.
    Own,
    /// By one of Aide's own, as DSH Desktop can't take it now, and why.
    Instead(String),
    Desktop(Native),
}

/// `EventKind::RunsIn`: DSH Desktop's own Host runs the session; or a DSH of
/// Aide's own does, as DSH Desktop can't now.
pub const IN_DESKTOP: &str = "dsh_desktop";
pub const BY_ITSELF: &str = "dsh_by_itself";

/// `Provider.Native`: how DSH's sessions run, the machine's to say (M5.3).
#[async_trait]
pub trait NativeSessions: Send + Sync {
    /// How the session spec starts runs. An error fails the start.
    async fn native(&self, spec: &StartSpec) -> Result<DshRun, Error>;

    /// Whether a session would run in DSH Desktop at all (Go's ModesFixed
    /// asks Native with an empty spec: neither None nor an error).
    fn in_desktop(&self) -> bool;
}

impl std::fmt::Debug for dyn NativeSessions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("NativeSessions")
    }
}

/// What handshakes observed (工单 #110).
#[derive(Debug, Default)]
struct Seen {
    caps: Option<Capabilities>,
    proto_ver: u32,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// `checkTimeout`: how long a check's start of the agent (its handshake)
/// may take. An ACP server's cold start took 15–20 s on a busy machine
/// (工单 #201), so 45 s leaves more than twice that.
const CHECK_TIMEOUT: Duration = Duration::from_secs(45);

/// `CheckTimeout`: CHECK_TIMEOUT, or what $AIDE_ACP_CHECK_TIMEOUT says
/// (tests: a check that times out without waiting 45 s).
pub fn check_timeout() -> Duration {
    match std::env::var("AIDE_ACP_CHECK_TIMEOUT").ok().map(|v| go_duration(&v)) {
        Some(Ok(d)) if !d.is_zero() => d,
        _ => CHECK_TIMEOUT,
    }
}

/// `protocolVersion`: the ACP protocol version Aide speaks: 1, the only
/// one whose messages it handles.
const PROTOCOL_VERSION: u32 = 1;

/// `aideClientName`: what Aide calls itself to an ACP agent.
const AIDE_CLIENT_NAME: &str = "aide";

/// `initializeParamsFor`: initialize's parameters for protocol version v,
/// Aide naming itself client.
fn initialize_params(proto_ver: u32, client: &str) -> Value {
    json!({
        "protocolVersion": proto_ver,
        "clientCapabilities": {
            "fs": {"readTextFile": false, "writeTextFile": false},
            "terminal": false,
            // Questions as forms (elicitation/create); agents without it
            // turn their ask-the-user tools off.
            "elicitation": {"form": {}},
        },
        "clientInfo": {"name": client, "version": "0.1.0"},
    })
}

impl Provider {
    /// A provider of agent, its binary looked up on path_env.
    pub fn new(agent: Agent, path_env: &str) -> Provider {
        Provider { agent, path_env: path_env.to_string(), ..Default::default() }
    }

    /// `HomeVar`: Antigravity's server keeps its sign-in where GEMINI_HOME
    /// says (工单 #191); the other ACP agents take no account folder.
    pub fn home_var(&self) -> &'static str {
        if self.agent.name == "antigravity" { "GEMINI_HOME" } else { "" }
    }

    /// `probeEnv`: the environment of what it runs on its own (its check):
    /// a new terminal's, with the account's folder.
    fn probe_env(&self) -> Vec<String> {
        self.home.with_home(&probe_env(&self.path_env), self.home_var())
    }

    fn record_handshake(&self, proto_ver: u32, caps: Capabilities) {
        let mut s = lock(&self.seen);
        s.caps = Some(caps);
        s.proto_ver = proto_ver;
    }

    /// `refineCapabilities`: what a session's configuration shows the agent
    /// offers to choose: reasoning efforts and modes.
    fn refine_capabilities(&self, efforts: bool, modes: bool) {
        if let Some(c) = lock(&self.seen).caps.as_mut() {
            c.select_effort = efforts;
            c.select_mode = modes;
        }
    }

    /// `binary`: the agent's program ("" none found).
    pub fn find_binary(&self) -> String {
        if !self.binary.is_empty() {
            return self.binary.clone();
        }
        let a = &self.agent;
        if a.custom && a.command.contains(['/', '\\']) {
            let mut c = a.command.clone();
            if !is_abs(&c) && !a.dir.is_empty() {
                c = aide_base::paths::join(&[&a.dir, &c]);
            }
            return look_path("", "", &[c]);
        }
        let home = home_dir();
        let mut extra = vec![
            format!("/opt/homebrew/bin/{}", a.command),
            format!("/usr/local/bin/{}", a.command),
            aide_base::paths::join(&[&home, ".local/bin", &a.command]),
        ];
        for l in &a.layouts {
            extra.push(aide_base::paths::join(&[&home, &from_slash(&l.path)]));
        }
        for x in &a.paths {
            extra.push(if is_abs(x) { x.clone() } else { aide_base::paths::join(&[&home, &from_slash(x)]) });
        }
        let bin = look_path(&a.command, &search_path(&self.path_env), &extra);
        if !bin.is_empty() {
            return bin;
        }
        let names: Vec<&str> = a.names.iter().map(String::as_str).collect();
        crate::windows_program(&a.command, &names)
    }

    /// `args`: what bin runs with after pre: its layout's arguments when
    /// bin is one of the agent's layouts (by its file name), else the
    /// agent's.
    fn args(&self, bin: &str, pre: &[String]) -> Vec<String> {
        let mut out = pre.to_vec();
        let file = base_name(bin);
        match self.agent.layouts.iter().find(|l| file.eq_ignore_ascii_case(l.path.rsplit('/').next().unwrap_or(""))) {
            Some(l) => out.extend(l.args.iter().cloned()),
            None => out.extend(self.agent.args.iter().cloned()),
        }
        out
    }

    /// `command`: how to start the CLI: its binary ("" none), the
    /// arguments ahead of the agent's own and extra environment: else a
    /// desktop app's own copy of it, run as Node.
    fn command(&self) -> (String, Vec<String>, Vec<String>) {
        let bin = self.find_binary();
        if !bin.is_empty() {
            return (bin, Vec::new(), Vec::new());
        }
        self.app_command().unwrap_or_default()
    }

    /// Discover's version from the handshake, or --version.
    async fn discover_inner(&self, check: Check) -> Info {
        let mut info = Info { name: self.agent.name.clone(), ..Default::default() };
        let (bin, pre, env) = self.command();
        if !exists(&bin) {
            info.problem = Problem::NotFound;
            info.detail = format!("{} not found", self.agent.command);
            let apps: Vec<&str> = self.agent.desktop_apps.iter().map(String::as_str).collect();
            let app = app_without_cli(&apps);
            if !app.is_empty() && self.binary.is_empty() {
                info.problem = Problem::AppWithoutCli;
                info.detail = app;
            } else {
                let dir = self.windows_app_without_cli();
                if !dir.is_empty() {
                    info.problem = Problem::AppWithoutCli;
                    info.detail = dir;
                }
            }
            return info;
        }
        info.binary = bin.clone();
        let outer = check; // the plan usage ask has a bound of its own (agyusage.rs)
        let check = check.within(check_timeout());
        let mut env_all = self.probe_env();
        env_all.extend(env);
        // With the agent's own environment, as its handshake and sessions
        // have it (Go's takes the process's).
        env_all.extend(self.agent.env.iter().cloned());
        // It answers ACP's initialize, which names its version (工单
        // #176). An ACP server need not take --version: it is read only for
        // a version the handshake did not give, and what it does is no
        // verdict.
        info = self.discover_by_handshake(&check, info).await;
        if self.agent.custom || !info.available {
            return info;
        }
        if self.agent.version_not_in_handshake {
            info.version.clear();
            if let Some(script) = pre.first() {
                info.version = apps::app_version(script); // run from its desktop app: the app's version
            }
        }
        if info.version.is_empty() {
            let mut args = pre.clone();
            args.push("--version".into());
            let (out, problem, _) = probe(&env_all, &bin, &args, check.deadline).await;
            if problem == Problem::None {
                info.version = version_of(&String::from_utf8_lossy(&out));
            }
        }
        // ACP has no way to ask for the sign-in before a session: not
        // confirmed (工单 #112), never a guess.
        info.login_unconfirmed = true;
        if self.agent.name == "antigravity" {
            // Its settings name how it signs in: configured, signed in;
            // emptied, signed out (never resurrected by a stale agent_signin
            // cache, 工单 #111); absent, unreadable or corrupt: unconfirmed,
            // a session decides (工单 #180 / #108).
            (info.logged_in, info.login_unconfirmed) = match antigravity::auth_state(&env_all) {
                antigravity::AuthState::Configured => (true, false),
                antigravity::AuthState::Unconfigured => (false, false),
                antigravity::AuthState::Unconfirmed => (false, true),
            };
            (info.modes, info.own.mode) = (antigravity::modes(), antigravity::DEFAULT_MODE.into());
            // Its models start it a second time: a bound of their own, not
            // what the handshake left of the check's (工单 #201).
            self.discover_models(&outer.within(check_timeout()), &bin, &pre, &env_all).await;
            // Its plan usage, when the check asks it on purpose and it is
            // signed in (工单 #185).
            if outer.ask_usage && outer.on_purpose && info.logged_in {
                info.plan_usage = Some(self.antigravity_usage(&outer, &info.version, &bin, &pre, &env_all).await);
            }
        }
        if self.agent.dsh_presets {
            dsh::discover_dsh(self, &check, &bin, &pre, &env_all, &mut info).await;
        }
        if self.agent.name == "kimi" && info.models.is_empty() {
            let (models, def) = kimi::discover_kimi_models();
            if !models.is_empty() {
                info.models = models;
                if !def.is_empty() {
                    info.own.model = def;
                }
            }
        }
        info
    }
}

/// `versionRE`'s match: the first version number in s.
fn version_of(s: &str) -> String {
    static RE: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"\d+\.\d+\.\d+[-\w.]*").expect("versionRE"));
    RE.find(s).map(|m| m.as_str().to_string()).unwrap_or_default()
}

#[async_trait]
impl crate::Provider for Provider {
    fn name(&self) -> String {
        self.agent.name.clone()
    }

    async fn discover(&self, check: Check) -> Info {
        self.discover_inner(check).await
    }

    async fn start(&self, spec: StartSpec) -> Result<Started, Error> {
        session::start(self, spec).await
    }

    /// `ObservedCapabilities`: the capabilities and protocol version the
    /// latest handshake negotiated (工单 #110).
    fn observed_capabilities(&self) -> Option<(Capabilities, u32)> {
        let s = lock(&self.seen);
        s.caps.clone().map(|c| (c, s.proto_ver))
    }

    /// `ModesFixed`: DSH's preset is chosen as its process starts and stays,
    /// a resumed session's too (工单 #170); one DSH Desktop runs takes
    /// another.
    /// `ModelCatalogs` (models.rs).
    fn model_catalogs(&self) -> Vec<crate::ModelCatalog> {
        self.catalogs()
    }

    /// `ScopedModels`: Antigravity's models are per account and workspace.
    fn scoped_models(&self) -> bool {
        self.agent.name == "antigravity"
    }

    /// `ReadAccount` (agyusage.rs): every ACP agent's, answering for
    /// Antigravity alone.
    fn as_account_reader(&self) -> Option<&dyn crate::AccountReader> {
        Some(self)
    }

    fn modes_fixed(&self) -> bool {
        match &self.native {
            Some(n) if self.agent.dsh_presets => !n.in_desktop(),
            _ => self.agent.dsh_presets,
        }
    }

    fn as_archive_reader(&self) -> Option<&dyn ArchiveReader> {
        Some(self)
    }

    fn as_rollbacker(&self) -> Option<&dyn ConversationRollbacker> {
        Some(self)
    }

    fn as_homed(&self) -> Option<&dyn Homed> {
        Some(self)
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

impl ConversationRollbacker for Provider {
    /// `CanRollbackConversation`: an ACP agent's session rolls back as
    /// Claude's and Codex's do (审计 F, 工单 #113): Aide resets the worktree
    /// to the turn's snapshot and the next turn starts a fresh conversation
    /// told what was discarded; ACP needs no rewind of its own for that.
    fn can_rollback_conversation(&self) -> (bool, String) {
        (true, String::new())
    }
}

impl ArchiveReader for Provider {
    /// `Archived`: whether DSH Desktop's sidebar has each of these sessions
    /// archived (工单 #67); None for another agent, or without DSH Desktop's
    /// state. It only reads DSH's workspace file: archiving a session there
    /// goes the other way through the Aide plugin in DSH Desktop (the
    /// machine's), never by writing that file.
    fn archived(&self, refs: &[String]) -> Option<std::collections::HashMap<String, bool>> {
        if self.agent.name != "deepseek" {
            return None;
        }
        let home = dshnative::home(&aide_proc::shellenv::environ()).ok()?;
        let ids = dshnative::archived_state(&home)?;
        Some(refs.iter().map(|r| (r.clone(), ids.get(r).copied().unwrap_or(false))).collect())
    }
}

impl Homed for Provider {
    fn home_var(&self) -> String {
        Provider::home_var(self).to_string()
    }

    fn set_home(&self, dir: &str) {
        self.home.set_home(dir);
    }

    fn home_dir(&self) -> String {
        self.home.home_dir()
    }
}

/// An error an agent answered a request with (`rpcError`).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct RpcError {
    pub code: i64,
    pub message: String,
    pub data: Option<Value>,
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} (code {})", self.message, self.code)
    }
}

/// Why a call came back without a result: the agent's error, or another.
#[derive(Clone, Debug)]
pub(crate) enum CallError {
    Rpc(RpcError),
    Other(Error),
}

impl CallError {
    fn error(&self) -> Error {
        match self {
            CallError::Rpc(r) => Error::new(r.to_string()),
            CallError::Other(e) => e.clone(),
        }
    }
}

impl std::fmt::Display for CallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CallError::Rpc(r) => r.fmt(f),
            CallError::Other(e) => e.fmt(f),
        }
    }
}

impl From<Error> for CallError {
    fn from(e: Error) -> CallError {
        CallError::Other(e)
    }
}

/// ACP error codes (agentclientprotocol.com/protocol/schema#errorcode).
const CODE_AUTH_REQUIRED: i64 = -32000;
const CODE_RESOURCE_NOT_FOUND: i64 = -32002;
const CODE_QUOTA_EXCEEDED: i64 = -32003;

/// `classified`: an agent error with its failure kind: auth_required and
/// quota exceeded by code, else by its text, else fallback.
fn classified(err: &CallError, fallback: FailureKind) -> Error {
    if let CallError::Rpc(re) = err {
        if re.code == CODE_AUTH_REQUIRED {
            return fail(FailureKind::FAILURE_KIND_AUTH, re.to_string());
        }
        if re.code == CODE_QUOTA_EXCEEDED {
            return Error::from_failure(crate::Failure {
                kind: FailureKind::FAILURE_KIND_QUOTA,
                message: re.to_string(),
                retry_after: quota_reset_in(re.data.as_ref()),
                ..Default::default()
            });
        }
    }
    Error::from_failure(crate::failure_of(&err.error(), fallback))
}

/// `quotaResetIn`: how long until a refused quota resets, as the data of
/// ACP's -32003 says it: resetsAt, RFC 3339 (claude-agent-acp's and
/// codex-acp's, 工单 #292); zero when it names none, or one past.
fn quota_reset_in(data: Option<&Value>) -> Duration {
    let Some(at) = data.and_then(|d| d.get("resetsAt")).and_then(Value::as_str).and_then(parse_rfc3339) else {
        return Duration::ZERO;
    };
    match at.duration_since(time_now()) {
        // Whole seconds, not before it.
        Ok(d) if !d.is_zero() => Duration::from_secs(d.as_secs() + u64::from(d.subsec_nanos() > 0)),
        _ => Duration::ZERO,
    }
}

/// `resumeError`: a session/load or /resume error: only a not-found code
/// or wording is a refused resume (not a timeout, a sign-in or an MCP
/// server out of reach).
fn resume_error(err: &CallError) -> Error {
    if let CallError::Rpc(re) = err
        && (re.code == CODE_RESOURCE_NOT_FOUND || crate::is_resume_rejected(&re.message))
    {
        return fail(FailureKind::FAILURE_KIND_RESUME_REJECTED, re.to_string());
    }
    classified(err, FailureKind::FAILURE_KIND_START_FAILED)
}

// Small things Go has in its standard library.

/// `filepath.IsAbs`.
pub(crate) fn is_abs(p: &str) -> bool {
    std::path::Path::new(p).is_absolute()
}

/// `filepath.Base`.
pub(crate) fn base_name(p: &str) -> String {
    let seps: &[char] = if cfg!(windows) { &['/', '\\'] } else { &['/'] };
    let t = p.trim_end_matches(seps);
    if t.is_empty() {
        return if p.is_empty() { ".".into() } else { std::path::MAIN_SEPARATOR.to_string() };
    }
    t.rsplit(seps).next().unwrap_or(t).to_string()
}

/// `filepath.FromSlash`.
fn from_slash(p: &str) -> String {
    if cfg!(windows) { p.replace('/', "\\") } else { p.to_string() }
}

/// `hasWindowsDrivePrefix`: "C:…" (or a volume name, on Windows).
pub(crate) fn has_windows_drive_prefix(p: &str) -> bool {
    let b = p.as_bytes();
    (cfg!(windows) && (p.starts_with("\\\\") || p.starts_with("//")))
        || (b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':')
}

/// `os.UserHomeDir` ("" when it is not known).
fn home_dir() -> String {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var(var).unwrap_or_default()
}

/// The first of ss that is not empty.
pub(crate) fn first_non_empty<'a>(ss: &[&'a str]) -> &'a str {
    ss.iter().copied().find(|s| !s.is_empty()).unwrap_or("")
}

/// Go's `%q` (strconv.Quote) for the texts quoted here.
pub(crate) fn go_quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{7}' => out.push_str("\\a"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\u{b}' => out.push_str("\\v"),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => out.push_str(&format!("\\x{:02x}", c as u32)),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Go's `time.ParseDuration` ("1h30m", "90s", "1.5h", "300ms").
pub(crate) fn go_duration(s: &str) -> Result<Duration, ()> {
    let mut rest = s;
    let neg = rest.starts_with('-');
    if let Some(r) = rest.strip_prefix(['-', '+']) {
        rest = r;
    }
    if rest == "0" {
        return Ok(Duration::ZERO);
    }
    if rest.is_empty() {
        return Err(());
    }
    let mut total = 0f64;
    while !rest.is_empty() {
        let n = rest.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(rest.len());
        let num = &rest[..n];
        if num.is_empty() || num == "." || num.matches('.').count() > 1 {
            return Err(());
        }
        rest = &rest[n..];
        let u = rest.find(|c: char| c.is_ascii_digit() || c == '.').unwrap_or(rest.len());
        let unit = match &rest[..u] {
            "ns" => 1e-9,
            "us" | "µs" | "μs" => 1e-6,
            "ms" => 1e-3,
            "s" => 1.0,
            "m" => 60.0,
            "h" => 3600.0,
            _ => return Err(()),
        };
        rest = &rest[u..];
        total += num.parse::<f64>().map_err(|_| ())? * unit;
    }
    if neg {
        return Err(()); // no negative durations here
    }
    Ok(Duration::from_secs_f64(total))
}

/// Go's Duration.String of whole seconds ("45s", "1m30s", "1h0m0s").
pub(crate) fn go_seconds(d: Duration) -> String {
    let s = d.as_secs();
    match s {
        0 => "0s".into(),
        s if s < 60 => format!("{s}s"),
        s if s < 3600 => format!("{}m{}s", s / 60, s % 60),
        s => format!("{}h{}m{}s", s / 3600, s / 60 % 60, s % 60),
    }
}

/// Standard base64 with padding.
pub(crate) fn base64(b: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(b.len().div_ceil(3) * 4);
    for c in b.chunks(3) {
        let n =
            (u32::from(c[0]) << 16) | (u32::from(*c.get(1).unwrap_or(&0)) << 8) | u32::from(*c.get(2).unwrap_or(&0));
        for (i, shift) in [18, 12, 6, 0].into_iter().enumerate() {
            out.push(if i <= c.len() { T[(n >> shift & 63) as usize] as char } else { '=' });
        }
    }
    out
}

/// `fileURI`: a file:// URI for an absolute path (C:\x is file:///C:/x),
/// escaped as Go's url.URL escapes a path.
pub(crate) fn file_uri(path: &str) -> String {
    let mut p = path.replace(std::path::MAIN_SEPARATOR, "/");
    if !p.starts_with('/') {
        p.insert(0, '/');
    }
    let mut out = String::from("file://");
    for b in p.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~$&+,/:;=@".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Days from 1970-01-01 to a civil date (Howard Hinnant's).
pub(crate) fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = if m > 2 { m - 3 } else { m + 9 } as i64;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Go's `time.Parse(time.RFC3339, s)`.
pub(crate) fn parse_rfc3339(s: &str) -> Option<SystemTime> {
    let b = s.as_bytes();
    if b.len() < 20 || b[4] != b'-' || b[7] != b'-' || !matches!(b[10], b'T' | b't') || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let num = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    let (y, mo, d, h, mi, se) = (num(0..4)?, num(5..7)?, num(8..10)?, num(11..13)?, num(14..16)?, num(17..19)?);
    let mut rest = &s[19..];
    let mut nanos = 0u64;
    if let Some(f) = rest.strip_prefix('.') {
        let n = f.bytes().take_while(u8::is_ascii_digit).count();
        if n == 0 {
            return None;
        }
        let digits = &f[..n.min(9)];
        nanos = digits.parse::<u64>().ok()? * 10u64.pow(9 - digits.len() as u32);
        rest = &f[n..];
    }
    let off = match rest {
        "Z" | "z" => 0,
        o if o.len() == 6 && (o.starts_with('+') || o.starts_with('-')) && o.as_bytes()[3] == b':' => {
            let v = o[1..3].parse::<i64>().ok()? * 3600 + o[4..6].parse::<i64>().ok()? * 60;
            if o.starts_with('-') { -v } else { v }
        }
        _ => return None,
    };
    let secs = days_from_civil(y, mo as u32, d as u32) * 86_400 + h * 3600 + mi * 60 + se - off;
    (secs >= 0).then(|| aide_base::unixtime::from_unix(secs, nanos as u32))
}

thread_local! {
    static NOW: std::cell::Cell<Option<SystemTime>> = const { std::cell::Cell::new(None) };
}

/// `timeNow`: the time, or the one a test of this thread set.
pub(crate) fn time_now() -> SystemTime {
    NOW.with(|n| n.get()).unwrap_or_else(SystemTime::now)
}

/// Sets the time time_now gives on this thread (None: the clock's).
#[cfg(test)]
pub(crate) fn set_time_now(t: Option<SystemTime>) {
    NOW.with(|n| n.set(t));
}

#[allow(dead_code)]
fn _assert_send_sync() {
    fn f<T: Send + Sync>() {}
    f::<Provider>();
    f::<Arc<AcpSession>>();
}

#[cfg(all(test, unix))] // its agents are shell scripts, reached by links
mod tests;

/// A field as Go decodes it: a JSON null leaves it its zero value.
pub(crate) fn nul<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::Deserialize<'de> + Default,
{
    Ok(<Option<T> as serde::Deserialize>::deserialize(d)?.unwrap_or_default())
}
