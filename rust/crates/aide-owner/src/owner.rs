//! `owner.go`, the `Owner` type and its data: its configuration, the state
//! the other modules share, the keys it keeps in `owner.db`, and opening a
//! profile (`openProfile`, `load`, `Initialized`). The rest of `owner.go`
//! is in `relay`, `machines`, `features`, `projects`, `clients` and
//! `sessions`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Instant, SystemTime};

use aide_base::flock;
use aide_identity::pb::{RootChain, Signed};
use aide_identity::{PublicKey, SoftwareKey, Trust};
use aide_proto::aide::local::v1::{
    ClaudeSessionEntry, Client as LocalClient, DSHSessionEntry, Erased, ListClientsResponse, ListMachinesResponse,
    Machine as LocalMachineView,
};
use buffa::Message as _;
use tokio_util::sync::CancellationToken;

use crate::localmachine::LocalMachine;
use crate::sessionstate::Limits;
use crate::store::Store;
use crate::{Result, plain};

/// The log: level ("INFO", "WARN", "ERROR"), message and attributes, as
/// Go's slog takes them.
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

/// `Config`.
#[derive(Clone)]
pub struct Config {
    /// The device's data directory (a profile's, once `Device` opens it).
    pub data_dir: PathBuf,
    pub log: Log,
    /// `NoLocalMachine`: this device can never be an execution machine (a
    /// phone), so requests to make it one are refused.
    pub no_local_machine: bool,
    /// `HTTPClient`: how the relay is reached (its public service, and the
    /// relay connection's WebSocket).
    pub connector: aide_peer::Connector,
    /// `MachineConfig`, and the machine itself: where this device's
    /// execution machine comes from. None: this device has none to run
    /// (a phone, and every device until the Rust machine), as with
    /// `no_local_machine`.
    pub machine: Option<Arc<dyn crate::localmachine::MachineHost>>,
}

impl Config {
    /// A configuration for data_dir, logging on stderr.
    pub fn new(data_dir: impl Into<PathBuf>) -> Config {
        Config {
            data_dir: data_dir.into(),
            log: stderr_log(),
            no_local_machine: false,
            connector: aide_peer::Connector::Network,
            machine: None,
        }
    }
}

/// `errNoLocalMachine`: refuses making a device that cannot run agents a
/// machine.
pub(crate) fn err_no_local_machine() -> crate::Error {
    aide_peer::reason::new(
        connectrpc::ErrorCode::FailedPrecondition,
        "not_execution_machine",
        "this device cannot be an execution machine",
        &[],
    )
}

/// `onErase`: the device erasing a profile whose owner erased everything
/// from another device: (the profile, the erase's id, the trusted device
/// that erased, by name).
pub(crate) type OnErase = Box<dyn Fn(&Arc<Owner>, &str, &str) + Send + Sync>;

/// `signHook`: how tests have something signed (`signRoot`).
pub(crate) type SignHook = Arc<dyn Fn(&[crate::login::Unsigned]) -> Result<Vec<Signed>> + Send + Sync>;

/// The owner role for one profile (`Owner`).
pub struct Owner {
    pub(crate) cfg: Config,
    pub(crate) st: Store,
    /// lock holds the profile's directory for this process.
    pub(crate) lock: Mutex<Option<flock::Lock>>,
    /// rep is this device's copy of the owner's world, which the List
    /// calls answer from (replica.go).
    pub(crate) rep: crate::replica::Replica,
    /// limits: what sessions' states are worked out with
    /// (docs/session-states.md).
    pub(crate) limits: Limits,
    /// `o.mu` and what it guards.
    pub(crate) state: Mutex<State>,
    /// `pendingMu`: pending names (pendingNames).
    pub(crate) pending_mu: tokio::sync::Mutex<()>,
    /// `cardsMu`: one card sync at a time (cards.go).
    pub(crate) cards_mu: tokio::sync::Mutex<()>,
    /// The information boundary (boundary.go): `boundaryMu`, one publish
    /// at a time, and what it guards.
    pub(crate) boundary: tokio::sync::Mutex<crate::boundary::Boundary>,
    /// `dshMu` and what it guards: each machine's DSH sessions and Claude
    /// desktop sessions as last read (in memory only).
    pub(crate) seen: Mutex<Seen>,
    /// Feature coordination locks (#257/#268).
    pub(crate) bot_dir_mu: tokio::sync::Mutex<()>,
    pub(crate) cmd_mu: tokio::sync::Mutex<()>,
    /// onErase: set once by the device (profiles.go).
    pub(crate) on_erase: OnceLock<OnErase>,
    /// signHook: set by tests only.
    pub(crate) sign_hook: Mutex<Option<SignHook>>,
}

/// What `o.mu` guards.
#[derive(Default)]
pub(crate) struct State {
    /// repointed: by merge (machine, kept project, merged ids), when its
    /// grants and contacts may be looked at again (工单 #298,
    /// projectmerge.go).
    pub repointed: HashMap<String, Instant>,
    pub owner_id: String,
    pub relay_url: String,
    pub root_pub: Option<PublicKey>,
    pub trust: Option<Arc<Trust>>,
    pub device: Option<Arc<SoftwareKey>>,
    pub device_cert: Option<Signed>,
    pub client: Option<aide_peer::Client>,
    /// dialing: the dial to the relay under way, if any.
    pub dialing: Option<crate::relay::RelayDial>,
    /// kept: client, kept over a pause: not known to work yet.
    pub kept: Option<aide_peer::Client>,
    /// mcp_url: the relay's own MCP address, with its key (GetMCP).
    pub mcp_url: String,
    /// mcp_old: the relay is older than GetMCP.
    pub mcp_old: bool,
    /// removed: the relay no longer counts this device as the owner's.
    pub removed: bool,
    /// signed_out: SignOut: set up, but it neither connects nor signs.
    pub signed_out: bool,
    /// account: the account, as the center named it (display).
    pub account: String,
    /// stopped: its Run ended (another profile is current, or the app
    /// paused), until it runs again: it does not connect (工单 #239 O-03).
    pub stopped: bool,
    /// local_machine: this device's execution machine, while it runs
    /// (`localMachine`; `local()` is its in-process access).
    pub local_machine: Option<Arc<dyn LocalMachine>>,
    /// last_machines: the machines as the relay last listed them, shown
    /// offline while the relay cannot be reached.
    pub last_machines: Vec<LocalMachineView>,
    /// last_clients: the agents as the relay last listed them, shown while
    /// it cannot be reached.
    pub last_clients: Vec<LocalClient>,
    /// seen: the ids of the other machines the relay last listed online,
    /// comma-separated (kSeenOnline).
    pub seen: String,
    /// local_cancel and local_done: stopping the local machine, and its
    /// end (closed once it stopped and closed).
    pub local_cancel: Option<CancellationToken>,
    pub local_done: Option<tokio::sync::watch::Receiver<bool>>,
    /// run: the run's context (`runCtx`), while it runs, and an id telling
    /// runs apart (Go compares the contexts).
    pub run: Option<CancellationToken>,
    pub run_id: u64,
    /// erasing: the erase this device started, until FinishErase
    /// (erase.go).
    pub erasing: Option<crate::erase::EraseRun>,
    /// erased: what the erase that emptied this profile did, for its first
    /// run to say (kErased).
    pub erased: Option<Erased>,
    /// wiping: the profile is being erased (once, however many refusals
    /// asked).
    pub wiping: bool,
}

/// What `dshMu` guards.
#[derive(Default)]
pub(crate) struct Seen {
    /// dsh: each machine's DSH sessions as ListDSHSessions last read them,
    /// listed as lost while it can't be reached.
    pub dsh: HashMap<String, DshSeen>,
    /// claude: the same for the Claude desktop app's sessions.
    pub claude: HashMap<String, ClaudeSeen>,
}

/// `claudeSeen`: a machine's Claude sessions, and when they were read.
#[derive(Clone)]
pub(crate) struct ClaudeSeen {
    pub at: SystemTime,
    pub entries: Vec<ClaudeSessionEntry>,
}

/// `dshSeen`: a machine's DSH sessions, and when they were read.
#[derive(Clone)]
pub(crate) struct DshSeen {
    pub at: SystemTime,
    pub entries: Vec<DSHSessionEntry>,
}

pub(crate) const K_OWNER_ID: &str = "owner_id";
pub(crate) const K_RELAY_URL: &str = "relay_url";
pub(crate) const K_ROOT_PUB: &str = "root_public_key";
pub(crate) const K_ROOT_CHAIN: &str = "root_chain";
pub(crate) const K_DEVICE_CERT: &str = "device_cert";
pub(crate) const K_LOCAL_MACHINE: &str = "local_machine";
pub(crate) const K_SIGNED_OUT: &str = "signed_out";
pub(crate) const K_ACCOUNT: &str = "account";
pub(crate) const K_SEEN_ONLINE: &str = "seen_online";
/// K_LAST_MACHINES and K_LAST_CLIENTS: what the relay last listed, so that
/// a start without the relay still shows them (keepListed, listClients).
pub(crate) const K_LAST_MACHINES: &str = "last_machines";
pub(crate) const K_LAST_CLIENTS: &str = "last_clients";
/// K_MACHINE_DIR: where this profile's machine is, when not in its own
/// directory (a device's machine from before profiles, profiles.go).
pub(crate) const K_MACHINE_DIR: &str = "machine_dir";
/// K_DIRECT_ADDRS: the machines' LAN/IPv6 addresses versions before 工单
/// #252 kept, to dial them besides the relay. Nothing dials them now; load
/// clears them.
pub(crate) const K_DIRECT_ADDRS: &str = "direct_addrs";

/// The other keys of `owner.db`, each beside what keeps it in Go.
pub(crate) const K_ERASED: &str = "erased"; // erase.go
pub(crate) const K_MACHINE_ONLY: &str = "machine_only"; // machineonly.go
pub(crate) const K_PENDING_NAMES: &str = "pending_names"; // owner.go, machines
pub(crate) const K_PENDING_CONTINUES: &str = "continues_pending"; // continue.go
pub(crate) const K_LOST_SPANS: &str = "lost_spans"; // liveness.go
pub(crate) const K_HELD_AT: &str = "held_at"; // replica.go
pub(crate) const K_BOT_DIRECTIONS: &str = "bot_directions_v1"; // botcomms.go
pub(crate) const K_CHAT_COMMANDS: &str = "chat_commands_v1"; // todos_and_commands.go

/// retiredKeys: what 团队协作画布 (工单 #260) and 主控工单 (#261) kept.
/// They went with their pages (#270 ④: never really used, so no
/// migration): a profile that still has them forgets them when it opens.
pub(crate) const RETIRED_KEYS: [&str; 6] = [
    "workflows_v1",
    "workflow_runs_v1",
    "workflow_watch_fires_v1",
    "chancellor_config_v1",
    "chancellor_goals_v1",
    "chancellor_tickets_v1",
];

/// Go's `fmt.Errorf("...%v", err)` of a nil error.
const GO_NIL: &str = "<nil>";

impl Owner {
    /// `openProfile`: opens one profile (profiles.go): cfg.data_dir is its
    /// directory.
    pub(crate) fn open_profile(cfg: Config) -> Result<Arc<Owner>> {
        let lock = flock::acquire(&cfg.data_dir).map_err(plain)?;
        let st = match Store::open(&cfg.data_dir.join("owner.db")) {
            Ok(st) => st,
            Err(e) => {
                lock.release();
                return Err(e);
            }
        };
        let o = Arc::new(Owner {
            rep: crate::replica::Replica::default(),
            limits: crate::sessionstate::from_env(),
            st,
            lock: Mutex::new(Some(lock)),
            state: Mutex::new(State::default()),
            pending_mu: Default::default(),
            cards_mu: Default::default(),
            boundary: Default::default(),
            seen: Default::default(),
            bot_dir_mu: Default::default(),
            cmd_mu: Default::default(),
            on_erase: OnceLock::new(),
            sign_hook: Mutex::new(None),
            cfg,
        });
        if let Err(e) = o.load() {
            o.close();
            return Err(e);
        }
        Ok(o)
    }

    /// `st.db.Close()` and `lock.Release()`: lets go of the profile's
    /// directory.
    pub(crate) fn close(&self) {
        self.st.close();
        if let Some(l) = self.lock.lock().unwrap().take() {
            l.release();
        }
    }

    /// `load`: what the profile keeps, into its state.
    fn load(&self) -> Result<()> {
        let _ = self.st.del(&RETIRED_KEYS);
        let mut s = self.state.lock().unwrap();
        s.account = String::from_utf8_lossy(&self.st.get_or_empty(K_ACCOUNT)).into_owned();
        s.seen = String::from_utf8_lossy(&self.st.get_or_empty(K_SEEN_ONLINE)).into_owned();
        let b = self.st.get_or_empty(K_LAST_MACHINES);
        if !b.is_empty()
            && let Ok(kept) = ListMachinesResponse::decode_from_slice(&b)
        {
            s.last_machines = kept.machines;
        }
        let b = self.st.get_or_empty(K_LAST_CLIENTS);
        if !b.is_empty()
            && let Ok(kept) = ListClientsResponse::decode_from_slice(&b)
        {
            s.last_clients = kept.clients;
        }
        if !self.st.get_or_empty(K_DIRECT_ADDRS).is_empty() {
            let _ = self.st.set(K_DIRECT_ADDRS, &[]);
        }
        let b = self.st.get_or_empty(K_ERASED);
        if !b.is_empty()
            && let Ok(e) = Erased::decode_from_slice(&b)
        {
            s.erased = Some(e);
        }
        let id = self.st.get_or_empty(K_OWNER_ID);
        if id.is_empty() {
            return Ok(());
        }
        let id = String::from_utf8_lossy(&id).into_owned();
        s.signed_out = self.st.get_or_empty(K_SIGNED_OUT) == b"1";
        let relay = String::from_utf8_lossy(&self.st.get_or_empty(K_RELAY_URL)).into_owned();
        let pub_key = aide_identity::parse_public_key(&self.st.get_or_empty(K_ROOT_PUB)).map_err(plain)?;
        let trust = Trust::new(id.clone());
        let rc = match self.st.get(K_ROOT_CHAIN) {
            Err(e) => return Err(plain(format!("owner root chain missing: {}", crate::text(&e)))),
            Ok(None) => return Err(plain(format!("owner root chain missing: {GO_NIL}"))),
            Ok(Some(b)) => match RootChain::decode_from_slice(&b) {
                Ok(rc) => rc,
                Err(_) => return Err(plain(format!("owner root chain missing: {GO_NIL}"))),
            },
        };
        trust.accept_root_chain(&rc).map_err(plain)?;
        let dev = SoftwareKey::load(&self.cfg.data_dir.join("keys").join("device.key")).map_err(plain)?;
        let dc = self.st.get_signed(K_DEVICE_CERT)?;
        s.owner_id = id;
        s.relay_url = relay;
        s.root_pub = Some(pub_key);
        s.trust = Some(Arc::new(trust));
        s.device = Some(Arc::new(dev));
        s.device_cert = dc;
        Ok(())
    }

    /// `Initialized`: the profile is set up (it has an owner).
    pub fn initialized(&self) -> bool {
        !self.state.lock().unwrap().owner_id.is_empty()
    }

    /// The profile's directory.
    pub fn data_dir(&self) -> &std::path::Path {
        &self.cfg.data_dir
    }

    /// `o.log.Info`.
    pub(crate) fn info(&self, msg: &str, args: &[(&str, String)]) {
        (self.cfg.log)("INFO", msg, args)
    }

    /// `o.log.Debug`.
    pub(crate) fn debug(&self, msg: &str, args: &[(&str, String)]) {
        (self.cfg.log)("DEBUG", msg, args)
    }

    /// `o.log.Warn`.
    pub(crate) fn warn(&self, msg: &str, args: &[(&str, String)]) {
        (self.cfg.log)("WARN", msg, args)
    }

    /// `local()`: this device's machine in process, while it runs.
    pub(crate) fn local(&self) -> Option<Arc<dyn LocalMachine>> {
        self.state.lock().unwrap().local_machine.clone()
    }
}
