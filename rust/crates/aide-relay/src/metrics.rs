//! The relay's metrics, in the registry `--debug-addr` serves
//! (aide_base::metrics), under the Go relay's names.

use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock};

pub use aide_base::metrics::*;

/// The relay's own metrics (`pkg/relay`: server.go, limits.go).
pub(crate) struct Relay {
    pub admission: Arc<Histogram>,
    pub admissions_ok: Arc<Counter>,
    pub admissions_refused: Arc<Counter>,
    pub tunnel_open: Arc<Histogram>,
    pub tunnels_total: Arc<Counter>,
    pub tunnels_active: Arc<Gauge>,
    pub tunnel_bytes: Arc<Counter>,
    pub dropped: Arc<Counter>,
}

pub(crate) static RELAY: LazyLock<Relay> = LazyLock::new(|| Relay {
    admission: DEFAULT.histogram("aide_relay_admission_seconds"),
    admissions_ok: DEFAULT.counter("aide_relay_admissions_total{result=\"ok\"}"),
    admissions_refused: DEFAULT.counter("aide_relay_admissions_total{result=\"refused\"}"),
    tunnel_open: DEFAULT.histogram("aide_relay_tunnel_open_seconds"),
    tunnels_total: DEFAULT.counter("aide_relay_tunnels_total"),
    tunnels_active: DEFAULT.gauge("aide_relay_tunnels_active"),
    tunnel_bytes: DEFAULT.counter("aide_relay_tunnel_bytes_total"),
    dropped: DEFAULT.counter("aide_relay_peers_dropped_total"),
});

/// The owner devices' control calls (`mOwnerRPCs`), all counted from 0.
const OWNER_METHODS: &[&str] = &[
    "RoomWaiting",
    "Sign",
    "ListMachines",
    "ListClients",
    "WatchOwner",
    "PublishGrant",
    "PublishMachineCert",
    "Revoke",
    "GetLogin",
    "SetLogin",
    "ListDevices",
    "RemoveDevice",
    "EraseOwner",
    "GetAccount",
    "GetMCP",
    "RegisterPush",
    "PublishCards",
    "PublishBoundaryPolicy",
    "ListWakes",
    "SetWake",
    "CheckWake",
    "ClearWake",
    "OpenWakeLink",
    "ListWakeRequests",
    "GetScreenServers",
    "ListPersonas",
    "SavePersona",
    "DeletePersona",
    "BindPersonaSession",
    "GetBotDirections",
    "PublishBotDirections",
    "MessageStatus",
];

const REFUSED: &[&str] = &["too_big", "too_many_streams", "push"];

static OWNER_RPCS: LazyLock<BTreeMap<String, Arc<Counter>>> = LazyLock::new(|| {
    OWNER_METHODS
        .iter()
        .map(|m| {
            let c = DEFAULT.counter(&format!("aide_relay_owner_rpcs_total{{method=\"{m}\"}}"));
            (format!("/aide.relay.v1.OwnerControlService/{m}"), c)
        })
        .collect()
});

static REFUSED_COUNTERS: LazyLock<BTreeMap<&'static str, Arc<Counter>>> = LazyLock::new(|| {
    REFUSED.iter().map(|w| (*w, DEFAULT.counter(&format!("aide_relay_refused_total{{why=\"{w}\"}}")))).collect()
});

/// Makes every counter the Go relay has from its start, at 0.
pub(crate) fn init() {
    LazyLock::force(&RELAY);
    LazyLock::force(&OWNER_RPCS);
    LazyLock::force(&REFUSED_COUNTERS);
}

/// `mRefused`: refusals by why.
pub(crate) fn refused(why: &str) {
    if let Some(c) = REFUSED_COUNTERS.get(why) {
        c.inc();
    }
}

/// `countOwnerRPCs`.
pub(crate) fn owner_rpc(path: &str) {
    if let Some(c) = OWNER_RPCS.get(path) {
        c.inc();
    }
}
