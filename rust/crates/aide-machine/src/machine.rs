//! `machine.go`'s types: the [`Machine`], its [`Config`] and the state its
//! batches share. M1.1 has the fields its own files use and the slots of
//! the batches after it; M1.3 the fields of machine.go's own (the key, the
//! data folder's lock, the agents' checks, health, tunnels), with `Open` in
//! open.rs, `Run` and the link in link.rs.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Instant, SystemTime};

use aide_identity::pb::{AgentDefaults, Grant, RevocationList, Signed};
use aide_identity::{SoftwareKey, Trust};
use aide_proto::aide::machine::v1::MachineProblem;
use aide_provider::{Info, Offers, Provider};

use crate::customagents::CustomAgents;
use crate::store::Store;
use crate::{
    m3_1_state, m3_2_state, m3_3_state, m3_4_state, m3_5_state, m3_6_state, m3_7_state, m4_1_state, m4_2_state,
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
    /// `ModelCatalog`: the open model catalog to use (tests; None: the
    /// machine's own, in its data folder).
    pub model_catalog: Option<Arc<aide_catalog::modelcatalog::Catalog>>,
    /// `UpdateFailed`: the version this machine updated itself to and went
    /// back from (internal/update, 工单 #162).
    pub update_failed: String,
    /// `Updater`: updates Aide here from the owner's devices
    /// (selfupdate.rs); None where nothing can (tests).
    pub updater: Option<Arc<dyn crate::selfupdate::Updater>>,
    /// `HTTPClient`: how the relay is reached (None: over the network).
    pub connector: Option<aide_peer::Connector>,
    // M1.4
    /// `Limits`: the sessions' (zero: `Limits::default_limits`).
    pub limits: crate::sessions::Limits,
    // M5.3
    /// `acp.Provider.Native` of DSH's provider: the machine says whether a
    /// DSH session runs in DSH Desktop (dshnative.rs); open fills it in.
    pub dsh_native: Option<Arc<crate::dshnative::DshNative>>,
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
    /// The checks of each agent that failed in a row (agentsteady.rs).
    pub(crate) runs: HashMap<String, crate::agentsteady::CheckRun>,
    /// `kept`: what a check on purpose found of each agent's models
    /// (passive.rs).
    pub(crate) kept: HashMap<String, crate::passive::KeptModels>,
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

    // M1.3 (machine.go, health.go, link.go).
    /// `checking`: the check of the coding agents under way, done once it
    /// says true; `checkingOn`: it is on purpose.
    pub(crate) checking: Option<tokio::sync::watch::Receiver<bool>>,
    pub(crate) checking_on: bool,
    /// `pending`: the agents whose check is under way.
    pub(crate) pending: std::collections::HashSet<String>,
    /// `checked`: when the last check of every agent ended.
    pub(crate) checked: Option<SystemTime>,
    /// `health`, and when it was read (`healthAt`).
    pub(crate) health: Vec<MachineProblem>,
    pub(crate) health_at: Option<Instant>,
    /// `tunnels`: the agents' and owner devices' connections being served.
    pub(crate) tunnels: HashMap<u64, crate::link::Tunnel>,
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
    /// `customMu`, `customs` and `custom`: the agents the owner added here
    /// (customagents.rs); never held while taking mu.
    pub(crate) customs: RwLock<CustomAgents>,
    /// `acpReg`: the official ACP Registry (acpregistry.rs), made at its
    /// first use.
    pub(crate) acp_reg: Mutex<Option<Arc<aide_catalog::acpregistry::Registry>>>,
    /// `catalog`: the open model catalog (modelcatalog.rs).
    pub(crate) catalog: Arc<aide_catalog::modelcatalog::Catalog>,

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

    // M1.3: machine.go's own.
    /// `key`: the machine's key (keys/machine.key), whose fingerprint is
    /// its id.
    pub(crate) key: SoftwareKey,
    /// `lock`: the data folder, this process's while the machine is open.
    pub(crate) lock: Mutex<Option<aide_base::flock::Lock>>,
    /// `audit`: the audit log (audit.rs), opened by `Open`.
    pub(crate) audit: Arc<crate::audit::Audit>,
    /// The link's own: the status kick, the stop and the tunnel ids.
    pub(crate) link: crate::link::Link,

    // M1.4: the sessions, and what machine.go keeps for them.
    /// `sessions`: the session kernel.
    pub(crate) sessions: Arc<crate::sessions::Sessions>,
    /// `chains`, `lastChain`, `handedTurns` (chains.go).
    pub(crate) chains: crate::chains::Chains,
    /// `acks`: the receipts asked after (receiptack.go).
    pub(crate) acks: crate::receiptack::ReceiptAcks,
    /// `kickoffPacks` (kickoff.go).
    pub(crate) kickoff_packs: crate::kickoff::KickoffPacks,

    // M2.6, the machine's side: what the owner says of each agent here
    // (agentsettings.rs: paused, hidden, filed as, the client name).
    pub(crate) agent_settings: crate::agentsettings::State,
    /// M5.3: the DSH bridge plugin as last found, and what waits for it
    /// (dshoffline.rs).
    pub(crate) dsh: crate::dshoffline::State,
}

impl Machine {
    /// A machine of st and key, as `Open` puts it together before it reads
    /// its state.
    pub(crate) fn build(mut cfg: Config, st: Arc<Store>, key: SoftwareKey, machine_id: String) -> Machine {
        let log = cfg.log.clone().unwrap_or_else(stderr_log);
        if cfg.limits == crate::sessions::Limits::default() {
            cfg.limits = crate::sessions::Limits::default_limits();
        }
        let sessions = crate::sessions::Sessions::new(
            st.clone(),
            log.clone(),
            machine_id.clone(),
            cfg.data_dir.to_string_lossy().into_owned(),
            cfg.limits,
        );
        let catalog = cfg.model_catalog.clone().unwrap_or_else(|| {
            Arc::new(aide_catalog::modelcatalog::Catalog::open(aide_catalog::modelcatalog::Options {
                cache_path: Some(cfg.data_dir.join("model-catalog.json")),
                log: Some(log.clone()),
                ..Default::default()
            }))
        });
        Machine {
            cfg,
            log,
            st,
            machine_id,
            mu: Mutex::new(Core::default()),
            defaults_mu: Mutex::new(()),
            customs: RwLock::new(CustomAgents::default()),
            acp_reg: Mutex::new(None),
            catalog,
            m3_1: Default::default(),
            m3_2: Default::default(),
            m3_3: Default::default(),
            m3_4: Default::default(),
            m3_5: Default::default(),
            m3_6: Default::default(),
            m3_7: Default::default(),
            m4_1: Default::default(),
            m4_2: Default::default(),
            key,
            lock: Mutex::new(None),
            audit: Default::default(),
            link: Default::default(),
            sessions,
            chains: Default::default(),
            acks: Default::default(),
            kickoff_packs: Default::default(),
            agent_settings: Default::default(),
            dsh: Default::default(),
        }
    }

    /// Shares the machine: what holds it by a weak reference (the
    /// sessions) is given it.
    pub(crate) fn shared(self) -> Arc<Machine> {
        let n = Arc::new(self);
        n.sessions.wire(&n);
        n.arm_paused_resumes(); // M2.6: the resumes by themselves
        n
    }

    /// A machine of st with an id of its own and a key that is not its
    /// (the store's tests, which compare with Go's under a set id).
    #[cfg(test)]
    pub(crate) fn assemble(cfg: Config, st: Arc<Store>, machine_id: String) -> Machine {
        let n = Machine::build(cfg, st, SoftwareKey::generate(), machine_id);
        n.load_custom_agents();
        n.load_defaults();
        n.load_grants();
        n.load_agent_kickoff_packs();
        n.load_agent_settings(); // M2.6
        n
    }

    /// A machine with a fresh store in data_dir, for tests: what `Open`
    /// does before it has keys.
    #[cfg(test)]
    pub(crate) fn open_for_test(cfg: Config) -> crate::Result<Machine> {
        let st = Arc::new(Store::open(&cfg.data_dir.join(STORE_NAME))?);
        Ok(Machine::assemble(cfg, st, "m_test".into()))
    }

    /// `Close`: what runs stops, what the sessions queued is written, the
    /// store closes and the data folder is free again.
    pub fn close(&self) {
        self.link.stop.cancel();
        self.stop_resume_timers(); // M2.6
        self.sessions.detach_processes();
        self.sessions.close();
        self.m3_6.news_out.close_now();
        self.stop_event_usage_timers(); // M4.2
        self.stop_quota_resumes(); // M4.1
        self.audit.close();
        self.st.close();
        self.lock.lock().unwrap().take();
    }

    /// `Close` as aided ends: the agents still running stop, and the
    /// starts being prepared end, before what close does (Go's Close waits
    /// for them; close, which cannot wait, only lets them go).
    pub async fn shutdown(&self) {
        self.link.stop.cancel();
        self.sessions.close_processes().await;
        // News under way keeps what it must before the store closes (M3.6).
        self.m3_6.news_out.close().await;
        self.close();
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
    (dir, n.shared())
}
