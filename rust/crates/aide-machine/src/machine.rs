//! `machine.go`'s types: the [`Machine`], its [`Config`] and the state its
//! batches share. M1.3 ports `Open` (keys, identity, the link), `Run` and
//! the rest of machine.go into this module; M1.1 has the fields its own
//! files use and the slots of the batches after it.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Instant, SystemTime};

use aide_identity::Trust;
use aide_identity::pb::{AgentDefaults, Grant, RevocationList, Signed};
use aide_provider::{Info, Offers, Provider};

use crate::pending_m26::CustomAgents;
use crate::store::Store;
use crate::{
    Result, m3_1_state, m3_2_state, m3_3_state, m3_4_state, m3_5_state, m3_6_state, m3_7_state, m4_1_state, m4_2_state,
};

/// Where the machine logs: a level ("DEBUG", "INFO", "WARN", "ERROR"), a
/// message and its attributes, as Go's slog takes them (aide-owner's `Log`
/// has the same shape, so one logger serves both).
pub type Log = Arc<dyn Fn(&str, &str, &[(&str, String)]) + Send + Sync>;

/// `slog.Default()`: lines on stderr, as Go's default logger writes them.
pub fn stderr_log() -> Log {
    Arc::new(|level, msg, args| {
        if level == "DEBUG" {
            return; // below slog's default level
        }
        let mut line = format!("{level} {msg}");
        for (k, v) in args {
            line.push_str(&format!(" {k}={v}"));
        }
        eprintln!("{line}");
    })
}

/// `Config.Providers`: the coding agents, by name.
pub type Providers = BTreeMap<String, Arc<dyn Provider>>;

/// `machine.Config`.
#[derive(Clone, Default)]
pub struct Config {
    pub data_dir: PathBuf,
    /// `Logger`; None: stderr.
    pub log: Option<Log>,
    /// The coding agents, by name (`Providers`).
    pub providers: Providers,
    /// `WorkspaceMode` "none" disables git worktrees (benchmarking only).
    pub workspace_mode: String,
    /// `SelfErase`: a machine on its own (not a trusted device's) stops
    /// with ErrErased when its owner erased everything, to be erased.
    pub self_erase: bool,
    /// `ClaudeUsage`: reading the Claude plan usage on this machine (off by
    /// default so tests make no network calls; aided turns it on).
    pub claude_usage: bool,
    /// `ModelCatalogSync`: background sync of open model metadata.
    pub model_catalog_sync: bool,
    /// `UpdateFailed`: the version this machine updated itself to and went
    /// back from (internal/update, 工单 #162).
    pub update_failed: String,
}

/// What `Machine.mu` guards in Go: the machine's state that changes as it
/// runs. Each field is the Go field of the same name; a batch adds the
/// fields it ports here only if they share this lock, else in its own
/// state slot.
#[derive(Default)]
pub(crate) struct Core {
    pub(crate) trust: Option<Arc<Trust>>,
    pub(crate) owner_id: String,
    pub(crate) relay_url: String,
    pub(crate) machine_cert: Option<Signed>,
    pub(crate) machine_name: String,
    pub(crate) revocations: RevocationList,
    /// The grants that cover this machine (grants.go).
    pub(crate) grants: Vec<Grant>,
    pub(crate) paused: bool,
    /// What the last check of each coding agent found.
    pub(crate) infos: HashMap<String, Info>,
    pub(crate) defaults: HashMap<String, AgentDefaults>,
    pub(crate) connected: bool,
    /// The relay refused admission when last connecting.
    pub(crate) refused: bool,
    /// The owner's erase order came (SelfErase).
    pub(crate) erased: bool,
    pub(crate) admin_seen: HashMap<String, Instant>,
    /// The highest version of each grant recorded in the store, so only
    /// first sight and upgrades touch the database.
    pub(crate) grant_seen: HashMap<String, u64>,
    /// What ACP agents' sessions offered (defaults.go), and when (None:
    /// kept by an earlier Aide).
    pub(crate) offers: HashMap<String, Offers>,
    pub(crate) offers_at: HashMap<String, Option<SystemTime>>,
    /// checkedOffers.
    pub(crate) probe_logged: HashMap<String, Option<SystemTime>>,
    pub(crate) probe_failed: HashMap<String, String>,
}

/// `Machine`: this machine, its store and state.
pub struct Machine {
    pub(crate) cfg: Config,
    pub(crate) log: Log,
    pub(crate) st: Arc<Store>,
    pub(crate) machine_id: String,
    pub(crate) mu: Mutex<Core>,
    /// `defaultsMu`: writes of defaults, here and kept, one at a time
    /// (工单 #239 R-L05).
    pub(crate) defaults_mu: Mutex<()>,
    /// `customMu` and `customs`: the agents the owner added here
    /// (customagents.go, M2.6); never held while taking mu.
    pub(crate) customs: RwLock<CustomAgents>,

    // The wave-3 batches' state, one slot each, named after it: a batch
    // fills its own `mX_Y_state.rs`, never this struct.
    /// M3.1 rooms I.
    pub(crate) m3_1: m3_1_state::State,
    /// M3.2 rooms II.
    pub(crate) m3_2: m3_2_state::State,
    /// M3.3 continue, fork, checkpoints, rollback.
    pub(crate) m3_3: m3_3_state::State,
    /// M3.4 workspace, rescue, handoff, restart.
    pub(crate) m3_4: m3_4_state::State,
    /// M3.5 automations, hooks, questions, notify.
    pub(crate) m3_5: m3_5_state::State,
    /// M3.6 news, insights, PR, messages MCP, work.
    pub(crate) m3_6: m3_6_state::State,
    /// M3.7 held, todos, CLI sessions, small features.
    pub(crate) m3_7: m3_7_state::State,
    /// M4.1 quota warm-up and recovery.
    pub(crate) m4_1: m4_1_state::State,
    /// M4.2 usage, accounts, logins, agent updates.
    pub(crate) m4_2: m4_2_state::State,
}

impl Machine {
    /// A machine of st, as `Open` assembles it once it has its key (M1.3
    /// calls this; the tests make one with a fresh store).
    pub(crate) fn assemble(cfg: Config, st: Arc<Store>, machine_id: String) -> Machine {
        let log = cfg.log.clone().unwrap_or_else(stderr_log);
        let n = Machine {
            cfg,
            log,
            st,
            machine_id,
            mu: Mutex::new(Core::default()),
            defaults_mu: Mutex::new(()),
            customs: RwLock::new(CustomAgents::default()),
            m3_1: Default::default(),
            m3_2: Default::default(),
            m3_3: Default::default(),
            m3_4: Default::default(),
            m3_5: Default::default(),
            m3_6: Default::default(),
            m3_7: Default::default(),
            m4_1: Default::default(),
            m4_2: Default::default(),
        };
        n.load_defaults();
        n.load_grants();
        n
    }

    /// A machine with a fresh store in data_dir, for tests: what `Open`
    /// does before it has keys.
    pub(crate) fn open_for_test(cfg: Config) -> Result<Machine> {
        let st = Arc::new(Store::open(&cfg.data_dir.join(STORE_NAME))?);
        Ok(Machine::assemble(cfg, st, "m_test".into()))
    }

    /// `Close`, as far as M1.1 has it: the store.
    pub fn close(&self) {
        self.st.close();
    }

    /// `MachineID`.
    pub fn machine_id(&self) -> &str {
        &self.machine_id
    }

    /// `Name`.
    pub fn name(&self) -> String {
        self.mu.lock().unwrap().machine_name.clone()
    }

    /// `OwnerID`.
    pub fn owner_id(&self) -> String {
        self.mu.lock().unwrap().owner_id.clone()
    }

    /// The store.
    pub fn store(&self) -> &Arc<Store> {
        &self.st
    }

    /// `providers`: the coding agents, by name (the custom ones join them
    /// in M2.6).
    pub(crate) fn providers(&self) -> &Providers {
        &self.cfg.providers
    }

    /// `provider`: the coding agent of that name, if this machine has it.
    pub(crate) fn provider(&self, name: &str) -> Option<&dyn Provider> {
        self.cfg.providers.get(name).map(|p| p.as_ref())
    }

    /// `knownAgent` (customagents.go): a coding agent of this machine has
    /// that name.
    pub(crate) fn known_agent(&self, name: &str) -> bool {
        agent_names().iter().any(|a| a == name) || self.provider(name).is_some()
    }

    pub(crate) fn warn(&self, msg: &str, args: &[(&str, String)]) {
        (self.log)("WARN", msg, args);
    }

    pub(crate) fn info(&self, msg: &str, args: &[(&str, String)]) {
        (self.log)("INFO", msg, args);
    }
}

/// `storeName`: the database's file in the data folder.
pub(crate) const STORE_NAME: &str = "aided.db";

/// `AgentNames`: the agents in display order: Claude Code, Codex, native
/// coding agents (Pi, oh-my-pi, ZCode), then the ACP agents (acp.Agents).
pub fn agent_names() -> Vec<String> {
    [
        "claude",
        "codex",
        "pi",
        "omp",
        "zcode",
        "gemini",
        "cursor",
        "copilot",
        "opencode",
        "qwen",
        "goose",
        "auggie",
        "kimi",
        "kiro",
        "qoder",
        "qodercn",
        "mcode",
        "deepseek",
        "codebuddy",
        "grok",
        "antigravity",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

/// A machine with no coding agents and a fresh store, for tests
/// (`rootsMachine`): its data folder goes with the TempDir.
#[cfg(test)]
pub(crate) fn test_machine() -> (tempfile::TempDir, Arc<Machine>) {
    test_machine_with(Providers::new())
}

/// A test machine with these coding agents.
#[cfg(test)]
pub(crate) fn test_machine_with(providers: Providers) -> (tempfile::TempDir, Arc<Machine>) {
    let dir = tempfile::tempdir().unwrap();
    let n = Machine::open_for_test(Config {
        data_dir: dir.path().to_path_buf(),
        log: Some(Arc::new(|_, _, _| {})),
        providers,
        ..Default::default()
    })
    .unwrap();
    (dir, Arc::new(n))
}
