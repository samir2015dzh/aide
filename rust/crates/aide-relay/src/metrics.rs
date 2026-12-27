//! `pkg/metrics`: counters, gauges and fixed-bucket latency histograms in
//! the Prometheus text format, under the Go relay's names. Go's runtime
//! samples (`go_*`) have no counterpart; `process_open_fds` is kept. There
//! is no pprof.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

#[derive(Default)]
pub struct Counter(AtomicI64);

impl Counter {
    pub fn add(&self, n: i64) {
        self.0.fetch_add(n, Ordering::Relaxed);
    }
    pub fn inc(&self) {
        self.add(1)
    }
    pub fn value(&self) -> i64 {
        self.0.load(Ordering::Relaxed)
    }
}

#[derive(Default)]
pub struct Gauge(AtomicI64);

impl Gauge {
    pub fn add(&self, n: i64) {
        self.0.fetch_add(n, Ordering::Relaxed);
    }
    pub fn value(&self) -> i64 {
        self.0.load(Ordering::Relaxed)
    }
}

/// Bucket bounds in seconds: 10µs … ~3h, four buckets per doubling.
static BOUNDS: LazyLock<Vec<f64>> = LazyLock::new(|| {
    let mut b = Vec::new();
    let f = 2f64.powf(0.25);
    let mut v = 10e-6;
    while v < 10800.0 {
        b.push(v);
        v *= f;
    }
    b
});

pub struct Histogram {
    counts: Vec<AtomicI64>,
    sum_ns: AtomicI64,
    n: AtomicI64,
}

impl Histogram {
    fn new() -> Self {
        Histogram {
            counts: (0..=BOUNDS.len()).map(|_| AtomicI64::new(0)).collect(),
            sum_ns: AtomicI64::new(0),
            n: AtomicI64::new(0),
        }
    }

    pub fn observe(&self, d: Duration) {
        let s = d.as_secs_f64();
        // sort.SearchFloat64s: the first bound >= s.
        let i = BOUNDS.partition_point(|b| *b < s);
        self.counts[i].fetch_add(1, Ordering::Relaxed);
        self.sum_ns.fetch_add(d.as_nanos() as i64, Ordering::Relaxed);
        self.n.fetch_add(1, Ordering::Relaxed);
    }

    pub fn since(&self, t: Instant) {
        self.observe(t.elapsed())
    }
}

type GaugeFn = Arc<dyn Fn() -> i64 + Send + Sync>;

#[derive(Default)]
pub struct Registry {
    counters: Mutex<BTreeMap<String, Arc<Counter>>>,
    gauges: Mutex<BTreeMap<String, Arc<Gauge>>>,
    gauge_fns: Mutex<BTreeMap<String, GaugeFn>>,
    hists: Mutex<BTreeMap<String, Arc<Histogram>>>,
}

/// The process-wide registry (`metrics.Default`).
pub static DEFAULT: LazyLock<Registry> = LazyLock::new(Registry::default);

impl Registry {
    pub fn counter(&self, name: &str) -> Arc<Counter> {
        self.counters.lock().unwrap().entry(name.into()).or_default().clone()
    }
    pub fn gauge(&self, name: &str) -> Arc<Gauge> {
        self.gauges.lock().unwrap().entry(name.into()).or_default().clone()
    }
    pub fn gauge_fn(&self, name: &str, f: impl Fn() -> i64 + Send + Sync + 'static) {
        self.gauge_fns.lock().unwrap().insert(name.into(), Arc::new(f));
    }
    pub fn histogram(&self, name: &str) -> Arc<Histogram> {
        self.hists.lock().unwrap().entry(name.into()).or_insert_with(|| Arc::new(Histogram::new())).clone()
    }

    /// `WritePrometheus`.
    pub fn write_prometheus(&self) -> String {
        let mut w = String::new();
        for (n, c) in self.counters.lock().unwrap().iter() {
            let _ = writeln!(w, "{n} {}", c.value());
        }
        for (n, g) in self.gauges.lock().unwrap().iter() {
            let _ = writeln!(w, "{n} {}", g.value());
        }
        let fns: Vec<_> = self.gauge_fns.lock().unwrap().iter().map(|(n, f)| (n.clone(), f.clone())).collect();
        for (n, f) in fns {
            let _ = writeln!(w, "{n} {}", f());
        }
        for (n, h) in self.hists.lock().unwrap().iter() {
            let (base, labels) = split_name(n);
            let mut acc = 0;
            for (i, b) in BOUNDS.iter().enumerate() {
                acc += h.counts[i].load(Ordering::Relaxed);
                let _ = writeln!(w, "{base}_bucket{} {acc}", with_label(labels, &format!("le=\"{}\"", go_g(*b))));
            }
            acc += h.counts[BOUNDS.len()].load(Ordering::Relaxed);
            let _ = writeln!(w, "{base}_bucket{} {acc}", with_label(labels, "le=\"+Inf\""));
            let lb = if labels.is_empty() { String::new() } else { format!("{{{labels}}}") };
            let sum = h.sum_ns.load(Ordering::Relaxed) as f64 / 1e9;
            let _ = writeln!(w, "{base}_sum{lb} {}\n{base}_count{lb} {}", go_g(sum), h.n.load(Ordering::Relaxed));
        }
        let _ = writeln!(w, "process_open_fds {}", open_fds());
        w
    }
}

fn split_name(n: &str) -> (&str, &str) {
    match n.find('{') {
        Some(i) => (&n[..i], &n[i + 1..n.len() - 1]),
        None => (n, ""),
    }
}

fn with_label(labels: &str, extra: &str) -> String {
    if labels.is_empty() { format!("{{{extra}}}") } else { format!("{{{labels},{extra}}}") }
}

/// Go's `%g` for the numbers written here: the shortest representation,
/// with an exponent below 1e-4 or from 1e6 (strconv's shortest %g).
pub(crate) fn go_g(v: f64) -> String {
    if v == 0.0 {
        return "0".into();
    }
    let a = v.abs();
    if !(1e-4..1e6).contains(&a) {
        let s = format!("{v:e}"); // 1.2345e-5
        let (m, e) = s.split_once('e').unwrap();
        let e: i32 = e.parse().unwrap();
        return format!("{m}e{}{:02}", if e < 0 { '-' } else { '+' }, e.abs());
    }
    format!("{v}")
}

fn open_fds() -> i64 {
    for dir in ["/dev/fd", "/proc/self/fd"] {
        if let Ok(rd) = std::fs::read_dir(dir) {
            return rd.count() as i64 - 1;
        }
    }
    -1
}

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn go_g_formats() {
        assert_eq!(go_g(10e-6), "1e-05");
        assert_eq!(go_g(1.1892071150027212e-05), "1.1892071150027212e-05");
        assert_eq!(go_g(0.5), "0.5");
        assert_eq!(go_g(9741.98), "9741.98");
        assert_eq!(go_g(0.0), "0");
        assert_eq!(go_g(1234567.0), "1.234567e+06");
    }
}
