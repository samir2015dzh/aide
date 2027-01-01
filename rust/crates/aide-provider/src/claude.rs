//! Claude Code in headless stream-json mode (工单 #320 M2.1 and M2.2): finding the CLI and checking it, the
//! stream-json protocol (`claude -p --input-format stream-json
//! --output-format stream-json`), its process (an aide-provider [`Proc`]),
//! Aide as its permission host (PreToolUse hooks for Aide's gate,
//! can_use_tool for AskUserQuestion and for what Claude Code asks in one of
//! its own modes), resume, titles, the background work it leaves running,
//! and the record the Claude desktop app lists a new session by; its plan
//! usage (the usage endpoint with the token found here, Claude Code's own
//! cache of it, `claude -p /usage`, get_usage at a check), the models it
//! lists, archiving in the desktop app, and the sessions the desktop app
//! lists (read only).
//!
//! Not here: the machine's choice between the plan usage sources
//! and its service of the desktop app's sessions
//! are aide-machine's. Windows' running programs and
//! Store packages are winapps.rs' (none off Windows).
//!
//! # From Go's goroutines
//!
//! Go reads stdout in one goroutine that handles each line in turn (a
//! hook's decision, a write back) and queues the events for another that
//! hands them to the reader. Here [`Proc::lines`] reads stdout into an
//! unbounded queue (reading never waits for anyone, 工单 #239 P-L03), one
//! task handles the lines in order (it may await the gate and its writes),
//! and another forwards the events to the session's [`Events`], also after
//! the process ended, until the last one was taken.

mod archive;
mod background;
mod cacheusage;
mod cliusage;
mod desktop;
mod find;
mod models;
mod modes;
mod native;
mod oscrypt;
mod session;
mod titles;
mod tokencache;
mod usage;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_native;
#[cfg(test)]
mod tests_usage;

use std::any::Any;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use aide_proto::aide::session::v1::FailureKind;
use async_trait::async_trait;
use regex::Regex;
use serde_json::{Value, json};

use crate::{
    AccountReader, AccountReading, ArchiveReader, Archiver, Check, Error, Home, Homed, Info, Model, Problem, Proc,
    StartSpec, Started, Updater, exists, fail, probe, probe_env,
};

pub use cacheusage::{CACHE_NONE, CACHE_OTHER_ACCOUNT, CACHE_UNREADABLE, CacheUsage};
pub use cliusage::{CLI_FAILED, CLI_NO_READING, CLI_SESSION_ONLY, CLI_UNSUPPORTED, CLI_USAGE_ARGS, CliUsage, RunFn};
pub use desktop::DesktopRecord;
pub use find::UserDirs;
pub use modes::{
    MODE_ACCEPT_EDITS, MODE_AUTO, MODE_BYPASS, MODE_DONT_ASK, MODE_MANUAL, MODE_PLAN, PERM_ALLOW, PERM_DENY, is_native,
    modes, native_modes, tier, within,
};
pub use native::{ERR_NO_SESSION, Places, Skip, list, places_for, read, repo_of};
pub use oscrypt::KeyFn;
pub use session::{ClaudeSession, Line, classify, result_failure};
pub use usage::{Usage, UsageReader, Window};

/// `HomeVar`: Claude Code keeps its sign-in and settings where
/// CLAUDE_CONFIG_DIR says (工单 #191).
pub const HOME_VAR: &str = "CLAUDE_CONFIG_DIR";

/// `DefaultMode`: a Claude Code session's mode when none is chosen: full
/// access, as its sessions always ran here (工单 #180 C keeps them so).
pub const DEFAULT_MODE: &str = crate::PRESET_FULL_ACCESS;

/// `WindowsApp`: how the Claude desktop app is named on Windows when it is
/// there without the Claude Code it fetches the first time its Code page
/// is opened.
pub const WINDOWS_APP: &str = "Claude";

/// How long after background work ended, between turns, Claude Code is
/// given to begin its turn before Aide begins one (Go's `wakeGrace`).
pub const WAKE_GRACE: Duration = Duration::from_secs(10);

/// Where what happens beside the session goes (Go's `Log *slog.Logger`):
/// slog's level name, the message and its attributes, as the machine's log
/// takes them.
pub type Log = Arc<dyn Fn(&str, &str, &[(&str, String)]) + Send + Sync>;

/// `Provider`: Claude Code on this machine.
#[derive(Default)]
pub struct Provider {
    /// The PATH used to find binaries ("": the login shell's).
    pub path_env: String,
    /// Overrides discovery (tests use a fake CLI).
    pub binary: String,
    /// None: Info and Warn lines go to stderr, Debug ones nowhere.
    pub log: Option<Log>,
    /// The account's folder its checks, sign-in, models and usage run
    /// with (工单 #191).
    pub home: Home,
    /// The folders the desktop app and its CLI are looked for in (None:
    /// this user's, from HOME, APPDATA and LOCALAPPDATA); tests set them.
    #[doc(hidden)]
    pub user_dirs: Option<UserDirs>,
    /// Go's `wakeGrace` (None: [`WAKE_GRACE`]); tests shorten it.
    #[doc(hidden)]
    pub wake_grace: Option<Duration>,
}

impl Provider {
    /// A provider running bin.
    pub fn with_binary(bin: impl Into<String>) -> Provider {
        Provider { binary: bin.into(), ..Default::default() }
    }

    fn dirs(&self) -> UserDirs {
        self.user_dirs.clone().unwrap_or_else(UserDirs::from_env)
    }

    fn binary(&self) -> String {
        if !self.binary.is_empty() {
            return self.binary.clone();
        }
        find::binary(&self.path_env, &self.dirs())
    }

    fn logger(&self) -> Log {
        self.log.clone().unwrap_or_else(stderr_log)
    }

    /// `SignedIn`: whether Claude Code is signed in to the account whose
    /// folder is home (工单 #191), as `claude auth status` says it; false
    /// when it does not say.
    pub async fn signed_in(&self, home: &str) -> bool {
        let bin = self.binary();
        if !exists(&bin) {
            return false;
        }
        let mut env = probe_env(&self.path_env);
        env.push(format!("{HOME_VAR}={home}"));
        auth_status(&env, &bin, Check::default().within(Duration::from_secs(20))).await.0
    }

    /// `LoginCommand`: Claude Code's own sign-in, `claude auth login`, as
    /// Aide starts it on the owner's word (工单 #51): it opens the browser
    /// on this machine. home is the folder it signs in to ("": the account
    /// in use). None: not installed. The machine runs it; its output is
    /// never kept.
    pub fn login_command(&self, home: &str) -> Option<LoginCommand> {
        let bin = self.binary();
        if !exists(&bin) {
            return None;
        }
        let mut env = self.home.with_home(&probe_env(&self.path_env), HOME_VAR);
        if !home.is_empty() {
            env.push(format!("{HOME_VAR}={home}"));
        }
        let args = vec!["auth".into(), "login".into()];
        let (bin, args) = crate::proc::startable(&bin, &args).unwrap_or((bin, args));
        Some(LoginCommand { bin, args, env })
    }

    /// `Logout`: Claude Code's own sign-out, `claude auth logout`
    /// (工单 #238), of the account whose folder is home ("": the one in
    /// use). Only why it failed is kept of what it prints.
    pub async fn logout(&self, home: &str) -> Result<(), Error> {
        let bin = self.binary();
        if !exists(&bin) {
            return Err(Error::new("Claude Code's command line is not installed on this machine"));
        }
        let mut env = self.home.with_home(&probe_env(&self.path_env), HOME_VAR);
        if !home.is_empty() {
            env.push(format!("{HOME_VAR}={home}"));
        }
        let deadline = Check::default().within(Duration::from_secs(30)).deadline;
        let (_, problem, detail) = probe(&env, &bin, &["auth".into(), "logout".into()], deadline).await;
        if problem != Problem::None {
            return Err(Error::new(if detail.is_empty() { "claude auth logout failed".into() } else { detail }));
        }
        Ok(())
    }
}

/// Where lines go without a [`Log`] (Go's slog default): Info and Warn to
/// stderr, Debug nowhere.
fn stderr_log() -> Log {
    Arc::new(|level, msg, attrs| {
        if level != "DEBUG" {
            let attrs: String = attrs.iter().map(|(k, v)| format!(" {k}={v}")).collect();
            eprintln!("{level} {msg}{attrs}");
        }
    })
}

/// A command the machine runs (Go's `*exec.Cmd` of LoginCommand).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LoginCommand {
    pub bin: String,
    pub args: Vec<String>,
    pub env: Vec<String>,
}

static VERSION_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d+\.\d+\.\d+").expect("version regexp"));

/// `Models`: the aliases Claude Code takes for its latest models, for one
/// that does not list its models.
pub fn models() -> Vec<Model> {
    let efforts: Vec<String> = ["low", "medium", "high", "xhigh", "max"].iter().map(|s| s.to_string()).collect();
    [("fable", "Fable"), ("opus", "Opus"), ("sonnet", "Sonnet"), ("haiku", "Haiku")]
        .iter()
        .map(|(id, name)| Model {
            id: id.to_string(),
            name: name.to_string(),
            efforts: Some(efforts.clone()),
            ..Default::default()
        })
        .collect()
}

/// `ValidMode`: one of its own modes or the presets ([`modes`]), or none
/// ([`DEFAULT_MODE`]).
pub fn valid_mode(mode: &str) -> bool {
    mode.is_empty() || modes().iter().any(|m| m.id == mode)
}

/// `authStatus`: what `claude auth status` says of its sign-in in env:
/// signed in, whether it said, and the account's email when it says one
/// (工单 #238: a claude.ai sign-in's; none with an API key).
async fn auth_status(env: &[String], bin: &str, check: Check) -> (bool, bool, String) {
    let (out, problem, _) = probe(env, bin, &["auth".into(), "status".into()], check.deadline).await;
    if problem == Problem::None
        && let Ok(Value::Object(st)) = serde_json::from_slice::<Value>(&out)
        && let Some(Value::Bool(in_)) = st.get("loggedIn")
    {
        let email =
            if *in_ { st.get("email").and_then(Value::as_str).unwrap_or("").to_string() } else { String::new() };
        return (*in_, true, email);
    }
    (false, false, String::new())
}

/// The MCP servers' configuration Claude Code takes (`--mcp-config`):
/// Go's maps, its keys sorted, a nil slice or map null.
fn mcp_config(spec: &StartSpec) -> Value {
    let mut servers = serde_json::Map::new();
    for m in &spec.mcp_servers {
        let args = if m.args.is_empty() { Value::Null } else { json!(m.args) };
        let env = if m.env.is_empty() { Value::Null } else { json!(m.env) };
        servers.insert(m.name.clone(), json!({"type": "stdio", "command": m.command, "args": args, "env": env}));
    }
    json!({"mcpServers": servers})
}

/// `Args`: the CLI's arguments.
pub fn args(spec: &StartSpec) -> Vec<String> {
    // --replay-user-messages echoes each message when the agent takes it
    // (isReplay), which tells whether steered input is still waiting.
    // --permission-prompt-tool stdio makes Aide the permission host:
    // without one Claude offers no AskUserQuestion in -p mode. Anything
    // else that would prompt is denied, as with --permission-prompts none.
    // --include-partial-messages streams the reply as it is written
    // (stream_event lines), for drafts.
    // crossSessionInbound refuse shuts Claude Code's own inbox: a message
    // posted there by another session, or by anything holding the
    // session's token, would start a turn Aide never asked for. --settings
    // outranks the user's and the project's settings.
    let mut a: Vec<String> = [
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--replay-user-messages",
        "--include-partial-messages",
        "--permission-prompt-tool",
        "stdio",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    if spec.side {
        // Aide's gate refuses whatever is not a read (start), and what the
        // gate never heard of Claude Code asks for, which Aide refuses too.
        a.extend(["--permission-mode".to_string(), modes::MODE_MANUAL.to_string()]);
    } else {
        a.extend(modes::permission_args(&spec.mode));
    }
    a.extend(["--settings".to_string(), r#"{"crossSessionInbound":"refuse"}"#.to_string()]);
    for d in &spec.read_dirs {
        a.extend(["--add-dir".to_string(), d.clone()]);
    }
    if !spec.resume_ref.is_empty() {
        a.extend(["--resume".to_string(), spec.resume_ref.clone()]);
    } else if !spec.fork_ref.is_empty() {
        // A copy under an id of its own: the conversation copied is not
        // written to, and may be running.
        a.extend(["--resume".to_string(), spec.fork_ref.clone(), "--fork-session".to_string()]);
    } else if !spec.new_ref.is_empty() {
        a.extend(["--session-id".to_string(), spec.new_ref.clone()]);
    }
    if !spec.model.is_empty() {
        a.extend(["--model".to_string(), spec.model.clone()]);
    }
    if !spec.effort.is_empty() {
        a.extend(["--effort".to_string(), spec.effort.clone()]);
    }
    // A one-off turn (工单 #222): kept nowhere, with none of the owner's
    // MCP servers (as magpie warms an account's window).
    if spec.ephemeral {
        a.extend(["--no-session-persistence".to_string(), "--strict-mcp-config".to_string()]);
    }
    if !spec.instructions.is_empty() {
        a.extend(["--append-system-prompt".to_string(), spec.instructions.clone()]);
    }
    if !spec.mcp_servers.is_empty() {
        a.extend(["--mcp-config".to_string(), mcp_config(spec).to_string()]);
    }
    a
}

/// `argsWithMCPConfig`: the arguments with the MCP servers in the file at
/// path, not on the command line, where any user could read their tokens.
fn args_with_mcp_config(spec: &StartSpec, path: &str) -> Vec<String> {
    let mut no_mcp = spec.clone();
    no_mcp.mcp_servers.clear();
    let mut a = args(&no_mcp);
    if !path.is_empty() {
        a.extend(["--mcp-config".to_string(), path.to_string()]);
    }
    a
}

/// `writeMCPConfigFile`: the MCP servers' configuration in a file of the
/// session's temporary folder only its owner reads; "" without servers.
fn write_mcp_config_file(spec: &StartSpec) -> Result<String, Error> {
    if spec.mcp_servers.is_empty() {
        return Ok(String::new());
    }
    let b = mcp_config(spec).to_string();
    let dir = if spec.temp_dir.is_empty() {
        std::env::temp_dir()
    } else {
        let _ = std::fs::create_dir_all(&spec.temp_dir);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&spec.temp_dir, std::fs::Permissions::from_mode(0o700));
        }
        std::path::PathBuf::from(&spec.temp_dir)
    };
    let mut builder = tempfile::Builder::new();
    builder.prefix("aide-mcp-").suffix(".json");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o600));
    }
    let f = builder.tempfile_in(&dir).map_err(|e| Error::new(format!("open {}: {e}", dir.display())))?;
    std::fs::write(f.path(), b).map_err(Error::from)?;
    let (_, path) = f.keep().map_err(|e| Error::new(e.to_string()))?;
    Ok(path.to_string_lossy().into_owned())
}

#[async_trait]
impl crate::Provider for Provider {
    fn name(&self) -> String {
        "claude".into()
    }

    async fn discover(&self, check: Check) -> Info {
        let mut info = Info { name: "claude".into(), ..Default::default() };
        // The desktop app on its own: its sign-in is not the command
        // line's, so both are told apart wherever they are shown.
        let dirs = self.dirs();
        (info.desktop_installed, info.desktop_signed_in) =
            desktop::desktop_state(&desktop::desktop_user_data(&dirs.home, &dirs.app_data, &dirs.local_app_data));
        let bin = self.binary();
        if !exists(&bin) {
            (info.problem, info.detail) = (Problem::NotFound, "claude not found".into());
            if self.binary.is_empty() {
                let app = crate::app_without_cli(&["Claude.app"]);
                if !app.is_empty() {
                    (info.problem, info.detail) = (Problem::AppWithoutCli, app);
                } else if find::windows_app(
                    &dirs.app_data,
                    &dirs.local_app_data,
                    &find::running_executables("claude.exe"),
                    &find::windows_store_packages(),
                ) {
                    (info.problem, info.detail) = (Problem::AppWithoutCli, WINDOWS_APP.into());
                }
            }
            return info;
        }
        info.binary = bin.clone();
        let check = check.within(Duration::from_secs(20));
        let env = self.home.with_home(&probe_env(&self.path_env), HOME_VAR);
        // Its --version is a reading of its version, no verdict on whether
        // it runs (工单 #176): one that fails as a program does leaves its
        // version unknown. What tells why it can't run is kept: a runtime
        // missing, no processes left, a launcher with no agent, no answer.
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
        let (in_, mut told, r#as) = auth_status(&env, &bin, check).await;
        (info.logged_in, info.signed_in_as) = (in_, r#as);
        // An API key in its environment is what its sessions run with
        // (they inherit aided's environment), whatever its own sign-in.
        if !info.logged_in && std::env::var("ANTHROPIC_API_KEY").is_ok_and(|k| !k.is_empty()) {
            (info.logged_in, told) = (true, true);
        }
        // It did not say: unconfirmed (工单 #108). Never the desktop app's
        // sign-in, which does not reach it.
        info.login_unconfirmed = !told;
        // Its models as it lists them here (工单 #99); one too old to, the
        // aliases it takes, their specific models unknown. Listing them
        // starts Claude Code: only on purpose (工单 #112), else an earlier
        // list stands. Asked on purpose, a signed-in one is asked its plan
        // usage on the same process too (工单 #143): the machine takes it
        // into 工单 #86's reading.
        if check.on_purpose {
            let waits = (models::MODELS_WAIT, models::USAGE_WAIT);
            let with_usage = check.ask_usage && info.logged_in;
            (info.models, info.own.model, info.plan_usage) =
                models::list_models(&env, &bin, with_usage, waits, check.deadline).await;
        } else {
            info.models_skipped = true;
        }
        if info.models.is_empty() {
            info.models = models();
        }
        // Its permission modes: its own, auto among them (工单 #200), then
        // the presets Aide's gate enforces (工单 #180 C); no mode chosen is
        // full access, what it always was here.
        (info.modes, info.own.mode) = (modes(), DEFAULT_MODE.into());
        info
    }

    async fn start(&self, mut spec: StartSpec) -> Result<Started, Error> {
        if spec.side {
            spec.mode = crate::PRESET_READ_ONLY.into();
        }
        let bin = self.binary();
        if bin.is_empty() {
            return Err(Error::new("claude not found"));
        }
        // A preset is enforced by Aide's gate, for each call with the mode
        // it has then (工单 #170 / #180 C); one of its own modes by Claude
        // Code, within the ceiling the gate holds it to (工单 #200).
        if !valid_mode(&spec.mode) {
            return Err(fail(
                FailureKind::FAILURE_KIND_INVALID_REQUEST,
                format!("claude: mode {:?}: not offered (available: {})", spec.mode, modes::mode_list()),
            ));
        }
        let mcp_path = write_mcp_config_file(&spec)?;
        let mode =
            Arc::new(Mutex::new(if spec.mode.is_empty() { DEFAULT_MODE.to_string() } else { spec.mode.clone() }));
        let gate = modes::mode_gate(mode.clone(), &spec);
        let env = if spec.env.is_empty() { None } else { Some(&spec.env[..]) };
        let proc = match Proc::start(&bin, &args_with_mcp_config(&spec, &mcp_path), &spec.work_dir, env) {
            Ok(p) => p,
            Err(e) => {
                if !mcp_path.is_empty() {
                    let _ = std::fs::remove_file(&mcp_path);
                }
                return Err(e);
            }
        };
        let desktop = (!spec.new_ref.is_empty()).then(|| desktop::DesktopEntry {
            id: spec.new_ref.clone(),
            work_dir: spec.work_dir.clone(),
            title: desktop::desktop_title(&spec.project, &spec.requester, &spec.title),
            dirs: self.dirs(),
        });
        let opts = session::Opts {
            proc,
            gate,
            mode,
            log: self.logger(),
            mcp_config_path: mcp_path,
            desktop,
            wake_grace: self.wake_grace.unwrap_or(WAKE_GRACE),
        };
        session::start(opts, spec).await
    }

    fn as_homed(&self) -> Option<&dyn Homed> {
        Some(self)
    }

    fn as_archiver(&self) -> Option<&dyn Archiver> {
        Some(self)
    }

    fn as_archive_reader(&self) -> Option<&dyn ArchiveReader> {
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
impl AccountReader for Provider {
    /// `ReadAccount`: whether Claude Code is signed in to the account whose
    /// folder is home ("" its normal one) and its email, as `claude auth
    /// status` says them (工单 #294). Its plan usage is the machine's to
    /// read (docs/claude-usage.md): never asked here.
    async fn read_account(&self, check: Check, home: &str, _version: &str, _usage: bool) -> AccountReading {
        let bin = self.binary();
        if !exists(&bin) {
            return AccountReading::default();
        }
        let mut env = probe_env(&self.path_env);
        if !home.is_empty() {
            env.push(format!("{HOME_VAR}={home}"));
        }
        let (signed_in, told, r#as) = auth_status(&env, &bin, check.within(Duration::from_secs(20))).await;
        AccountReading { signed_in, told, r#as, usage: None }
    }
}

#[async_trait]
impl Archiver for Provider {
    /// `Archive`: the session ref archived (or unarchived) in the desktop
    /// app's index, where it has a record (工单 #67); none (no app, or not
    /// listed): nothing to do.
    async fn archive(&self, r#ref: &str, archived: bool, _env: Option<Vec<String>>) -> Result<(), Error> {
        archive::archive(&self.dirs(), r#ref, archived)
    }
}

impl ArchiveReader for Provider {
    /// `Archived`: whether the desktop app has each of these sessions
    /// archived, for those it lists; None when it lists none.
    fn archived(&self, refs: &[String]) -> Option<std::collections::HashMap<String, bool>> {
        archive::archived(&self.dirs(), refs)
    }
}

#[async_trait]
impl Updater for Provider {
    /// `LatestRelease`: Claude Code's newest release, as npm tags it
    /// latest: the channel its own updater reads (工单 #178).
    async fn latest_release(&self) -> Result<String, Error> {
        crate::npm_latest("@anthropic-ai/claude-code").await
    }

    /// `UpdateCommand`: `claude update`, Claude Code's own updater.
    fn update_command(&self) -> (String, Vec<String>) {
        (self.binary(), vec!["update".into()])
    }
}
