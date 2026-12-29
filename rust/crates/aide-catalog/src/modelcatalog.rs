//! Open model metadata (context window, output limit, capability tags and
//! reference USD prices per 1M tokens) from the MIT-licensed open catalogs
//! models.dev and LiteLLM: loaded from a snapshot built in, a cache on disk,
//! and synced in the background (Go's internal/modelcatalog). It only
//! enriches: local agent discovery decides which models exist, and unknown
//! or custom models are never made up or fuzzy-matched.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use jiff::Timestamp;
use serde::Deserialize;

use crate::gojson;

mod parse;
mod snapshot;
#[cfg(test)]
mod tests;

pub use parse::{parse_litellm, parse_models_dev};
pub use snapshot::build_snapshot;

/// anomalyco/models.dev (MIT): model ids, context windows, capabilities and
/// USD prices per 1M tokens.
pub const DEFAULT_MODELS_DEV_URL: &str = "https://models.dev/api.json";
/// BerriAI/litellm (MIT): prices per token and context window limits.
pub const DEFAULT_LITELLM_URL: &str =
    "https://raw.githubusercontent.com/BerriAI/litellm/main/model_prices_and_context_window.json";

/// How often background sync refreshes open model data.
pub const DEFAULT_SYNC_INTERVAL: Duration = Duration::from_secs(24 * 3600);
/// How soon background sync tries again after a sync in which either
/// source failed.
pub const DEFAULT_RETRY_INTERVAL: Duration = Duration::from_secs(3600);

pub const SOURCE_SNAPSHOT: &str = "snapshot";
pub const SOURCE_CACHE: &str = "cache";
pub const SOURCE_SYNCED: &str = "synced";

const FETCH_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_BODY_BYTES: usize = 32 << 20;

/// Generated from both upstream catalogs by [`build_snapshot`]
/// (examples/model_catalog_gen.rs), never written by hand; a copy of Go's
/// internal/modelcatalog/snapshot.json, which a test keeps the same.
pub(crate) static EMBEDDED_SNAPSHOT: &[u8] = include_bytes!("../data/model-catalog.json");

/// Normalized metadata for one model id.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Entry {
    #[serde(deserialize_with = "gojson::nd")]
    pub id: String,
    #[serde(deserialize_with = "gojson::nd")]
    pub context_window: u32,
    #[serde(deserialize_with = "gojson::nd")]
    pub max_output_tokens: u32,
    #[serde(deserialize_with = "gojson::nd")]
    pub capabilities: Vec<String>,
    #[serde(deserialize_with = "gojson::nd")]
    pub input_cost_per_million: f64,
    #[serde(deserialize_with = "gojson::nd")]
    pub output_cost_per_million: f64,
}

impl Entry {
    /// The entry as Go's `json.Marshal` writes it (empty fields left out).
    pub(crate) fn to_json(&self) -> String {
        let mut s = format!("{{\"id\":{}", gojson::string(&self.id));
        if self.context_window != 0 {
            s.push_str(&format!(",\"context_window\":{}", self.context_window));
        }
        if self.max_output_tokens != 0 {
            s.push_str(&format!(",\"max_output_tokens\":{}", self.max_output_tokens));
        }
        if !self.capabilities.is_empty() {
            let caps: Vec<String> = self.capabilities.iter().map(|c| gojson::string(c)).collect();
            s.push_str(&format!(",\"capabilities\":[{}]", caps.join(",")));
        }
        if self.input_cost_per_million != 0.0 {
            s.push_str(&format!(",\"input_cost_per_million\":{}", gojson::float(self.input_cost_per_million)));
        }
        if self.output_cost_per_million != 0.0 {
            s.push_str(&format!(",\"output_cost_per_million\":{}", gojson::float(self.output_cost_per_million)));
        }
        s.push('}');
        s
    }
}

/// The catalog's state on a machine.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    pub source: String,
    pub model_count: usize,
    /// None: Go's zero time.
    pub synced_at: Option<Timestamp>,
    pub last_attempt_at: Option<Timestamp>,
    pub last_error: String,
}

/// Where the catalog logs: a level ("INFO", "WARN"), a message and its
/// attributes, as Go's slog takes them (aide-machine's `Log` has this shape).
pub type Log = Arc<dyn Fn(&str, &str, &[(&str, String)]) + Send + Sync>;

/// How a catalog is set up (zero values: production defaults).
#[derive(Clone, Default)]
pub struct Options {
    /// Where the cache is kept; None: no cache.
    pub cache_path: Option<PathBuf>,
    pub models_dev_url: String,
    pub litellm_url: String,
    pub sync_interval: Duration,
    /// The wait after a failed or partial sync (default
    /// [`DEFAULT_RETRY_INTERVAL`], never longer than `sync_interval`).
    pub retry_interval: Duration,
    pub log: Option<Log>,
    pub on_update: Option<Arc<dyn Fn() + Send + Sync>>,
    pub now: Option<Arc<dyn Fn() -> Timestamp + Send + Sync>>,
}

/// Marks caches written with first-party-only bare ids (审计 G). Older
/// caches mixed reseller prices into them and are ignored, so the catalog
/// falls back to the snapshot and syncs again at once.
const CACHE_VERSION: i64 = 2;

/// `persistedCatalog`: a snapshot or cache file.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Persisted {
    #[serde(deserialize_with = "gojson::nd")]
    pub version: i64,
    #[serde(deserialize_with = "gojson::nd")]
    pub source: String,
    #[serde(deserialize_with = "gojson::de_time")]
    pub synced_at: Option<Timestamp>,
    #[serde(deserialize_with = "gojson::nd")]
    pub models: HashMap<String, Entry>,
}

impl Persisted {
    pub(crate) fn decode(data: &[u8]) -> Result<Persisted, String> {
        serde_json::from_slice(data).map_err(|e| e.to_string())
    }

    /// As Go's `json.Marshal` writes it: map keys sorted.
    fn to_json(&self) -> String {
        let mut s = String::from("{");
        if self.version != 0 {
            s.push_str(&format!("\"version\":{},", self.version));
        }
        s.push_str(&format!(
            "\"source\":{},\"synced_at\":{},\"models\":{{",
            gojson::string(&self.source),
            gojson::time(self.synced_at)
        ));
        let sorted: BTreeMap<_, _> = self.models.iter().collect();
        let items: Vec<String> = sorted.iter().map(|(k, v)| format!("{}:{}", gojson::string(k), v.to_json())).collect();
        s.push_str(&items.join(","));
        s.push_str("}}");
        s
    }
}

/// An upstream catalog's parser.
type Parser = fn(&[u8]) -> Result<HashMap<String, Entry>, String>;

struct State {
    entries: HashMap<String, Entry>,
    status: Status,
}

/// Open model metadata in memory, from the snapshot built in and an
/// optional cache refreshed in the background.
pub struct Catalog {
    state: RwLock<State>,
    cache_path: Option<PathBuf>,
    models_dev_url: String,
    litellm_url: String,
    sync_interval: Duration,
    retry_interval: Duration,
    log: Log,
    on_update: Option<Arc<dyn Fn() + Send + Sync>>,
    now: Arc<dyn Fn() -> Timestamp + Send + Sync>,
}

/// `slog.Default()`: lines on stderr.
fn stderr_log() -> Log {
    Arc::new(|level, msg, args| {
        let mut line = format!("{level} {msg}");
        for (k, v) in args {
            line.push_str(&format!(" {k}={v}"));
        }
        eprintln!("{line}");
    })
}

impl Catalog {
    /// `Open`: the snapshot built in, overlaid with a valid cache at
    /// `cache_path`. It makes no network calls.
    pub fn open(opts: Options) -> Catalog {
        let sync_interval = if opts.sync_interval.is_zero() { DEFAULT_SYNC_INTERVAL } else { opts.sync_interval };
        let mut retry_interval =
            if opts.retry_interval.is_zero() { DEFAULT_RETRY_INTERVAL } else { opts.retry_interval };
        if retry_interval > sync_interval {
            retry_interval = sync_interval;
        }
        let mut st = State { entries: HashMap::new(), status: Status::default() };
        // Cold start: the snapshot first, so offline hosts work at once.
        if let Ok(snap) = Persisted::decode(EMBEDDED_SNAPSHOT)
            && !snap.models.is_empty()
        {
            st.entries = normalize_map(snap.models);
            st.status = Status {
                source: SOURCE_SNAPSHOT.into(),
                model_count: st.entries.len(),
                synced_at: snap.synced_at,
                ..Status::default()
            };
        }
        if let Some(p) = &opts.cache_path
            && let Ok(raw) = std::fs::read(p)
            && let Ok(cached) = Persisted::decode(&raw)
            && cached.version == CACHE_VERSION
            && !cached.models.is_empty()
        {
            st.entries = normalize_map(cached.models);
            st.status = Status {
                source: SOURCE_CACHE.into(),
                model_count: st.entries.len(),
                synced_at: cached.synced_at,
                ..Status::default()
            };
        }
        let or = |s: String, d: &str| if s.is_empty() { d.to_string() } else { s };
        Catalog {
            state: RwLock::new(st),
            cache_path: opts.cache_path,
            models_dev_url: or(opts.models_dev_url, DEFAULT_MODELS_DEV_URL),
            litellm_url: or(opts.litellm_url, DEFAULT_LITELLM_URL),
            sync_interval,
            retry_interval,
            log: opts.log.unwrap_or_else(stderr_log),
            on_update: opts.on_update,
            now: opts.now.unwrap_or_else(|| Arc::new(Timestamp::now)),
        }
    }

    /// The catalog's sync state.
    pub fn status(&self) -> Status {
        self.state.read().unwrap().status.clone()
    }

    /// `Lookup`: a discovered model's metadata, by strict exact match only
    /// (case-insensitive): resolved before id, and for a "provider/model"
    /// both the whole and the part after the last '/'. Never by prefix or
    /// fuzzy match.
    pub fn lookup(&self, id: &str, resolved: &str) -> Option<Entry> {
        let st = self.state.read().unwrap();
        for raw in [resolved, id] {
            let k = raw.trim().to_lowercase();
            if k.is_empty() {
                continue;
            }
            if let Some(e) = st.entries.get(&k) {
                return Some(e.clone());
            }
            if let Some(i) = k.rfind('/')
                && i + 1 < k.len()
                && let Some(e) = st.entries.get(&k[i + 1..])
            {
                return Some(e.clone());
            }
        }
        None
    }

    /// `EstimateCostUSD`: an estimated cost from the reference prices, when
    /// the model matches an entry with a price.
    pub fn estimate_cost_usd(&self, id: &str, resolved: &str, input_tokens: u64, output_tokens: u64) -> Option<f64> {
        if input_tokens == 0 && output_tokens == 0 {
            return None;
        }
        let e = self.lookup(id, resolved)?;
        if e.input_cost_per_million <= 0.0 && e.output_cost_per_million <= 0.0 {
            return None;
        }
        let usd = (input_tokens as f64 * e.input_cost_per_million + output_tokens as f64 * e.output_cost_per_million)
            / 1_000_000.0;
        if usd <= 0.0 || !usd.is_finite() {
            return None;
        }
        Some(usd)
    }

    /// `Run`: refreshes the catalog every sync interval, at once on start
    /// unless a cached full sync is still fresh, and again after the retry
    /// interval when a source failed. It runs until its task is dropped;
    /// errors are logged and shown in [`Catalog::status`].
    pub async fn run(&self) {
        let mut wait = Duration::ZERO;
        let st = self.status();
        if st.source == SOURCE_CACHE
            && let Some(at) = st.synced_at
        {
            let age = (self.now)().duration_since(at);
            if !age.is_negative()
                && let Ok(age) = Duration::try_from(age)
                && age < self.sync_interval
            {
                wait = self.sync_interval - age;
            }
        }
        loop {
            tokio::time::sleep(wait).await;
            wait = match self.sync().await {
                Ok(()) => self.sync_interval,
                Err(_) => self.retry_interval,
            };
        }
    }

    /// `Sync`: fetches models.dev and LiteLLM, merges them over the
    /// snapshot, and keeps the result in memory and in the cache.
    ///
    /// Only a sync in which both sources answer replaces the catalog and
    /// advances `synced_at`. When one fails, the other's fresh data goes
    /// over the current catalog, so what the failed one gave last time
    /// stays, `synced_at` keeps the last full sync's time, and the error is
    /// returned so `run` tries again soon. When both fail the entries stay
    /// as they were. `last_error` records any failure.
    pub async fn sync(&self) -> Result<(), String> {
        let attempt_at = (self.now)();
        let mut errs = Vec::new();
        let md = match self.fetch_source(&self.models_dev_url, parse_models_dev).await {
            Ok(m) => m,
            Err(e) => {
                errs.push(format!("models.dev: {e}"));
                HashMap::new()
            }
        };
        let ll = match self.fetch_source(&self.litellm_url, parse_litellm).await {
            Ok(m) => m,
            Err(e) => {
                errs.push(format!("litellm: {e}"));
                HashMap::new()
            }
        };
        if md.is_empty() && ll.is_empty() {
            let mut msg = errs.join("; ");
            if msg.is_empty() {
                msg = "no upstream catalog entries returned".into();
            }
            {
                let mut st = self.state.write().unwrap();
                st.status.last_attempt_at = Some(attempt_at);
                st.status.last_error = msg.clone();
            }
            (self.log)("WARN", "model catalog sync failed; keeping existing catalog", &[("err", msg.clone())]);
            if let Some(f) = &self.on_update {
                f();
            }
            return Err(msg);
        }
        let partial = errs.join("; ");
        // A full sync starts from the snapshot, so curated offline models
        // stay when an upstream leaves them out; a partial one from the
        // current catalog, which still holds the failed source's last data.
        let (base, synced_at) = if partial.is_empty() {
            (snapshot_entries(), Some(attempt_at))
        } else {
            let st = self.state.read().unwrap();
            (st.entries.clone(), st.status.synced_at)
        };
        let merged = merge_sources(base, md, ll);
        if partial.is_empty() {
            (self.log)("INFO", "model catalog synced", &[("models", merged.len().to_string())]);
        } else {
            (self.log)(
                "WARN",
                "model catalog sync completed with partial source error",
                &[("models", merged.len().to_string()), ("err", partial.clone())],
            );
        }
        {
            let mut st = self.state.write().unwrap();
            st.entries = merged.clone();
            st.status = Status {
                source: SOURCE_SYNCED.into(),
                model_count: merged.len(),
                synced_at,
                last_attempt_at: Some(attempt_at),
                last_error: partial.clone(),
            };
        }
        if let Some(p) = &self.cache_path {
            let file = Persisted { version: CACHE_VERSION, source: SOURCE_SYNCED.into(), synced_at, models: merged };
            if let Err(e) = write_cache(p, &file) {
                (self.log)("WARN", "model catalog cache write failed", &[("err", e)]);
            }
        }
        if let Some(f) = &self.on_update {
            f();
        }
        if !partial.is_empty() {
            return Err(partial);
        }
        Ok(())
    }

    /// `fetchSource`: one upstream catalog, parsed. An unset URL disables
    /// the source; one that parses to no entries is a failure.
    async fn fetch_source(&self, url: &str, parse: Parser) -> Result<HashMap<String, Entry>, String> {
        if url.is_empty() {
            return Ok(HashMap::new());
        }
        let body = fetch(url).await?;
        let parsed = parse(&body).map_err(|e| format!("parse: {e}"))?;
        if parsed.is_empty() {
            return Err("no entries".into());
        }
        Ok(parsed)
    }
}

/// `fetch`: an upstream catalog as sync reads it: GET url, at most 32 MiB
/// in 20 seconds.
pub async fn fetch(url: &str) -> Result<Vec<u8>, String> {
    let run = async {
        let get = crate::net::Get { headers: &[("Accept", "application/json")], ..Default::default() };
        let mut res = crate::net::get(url, &get).await?;
        if res.status != http::StatusCode::OK {
            return Err(format!("HTTP {}", res.status.as_u16()));
        }
        let data = res.read_limited(MAX_BODY_BYTES + 1).await?;
        if data.len() > MAX_BODY_BYTES {
            return Err(format!("response exceeds {MAX_BODY_BYTES} bytes"));
        }
        Ok(data)
    };
    match tokio::time::timeout(FETCH_TIMEOUT, run).await {
        Ok(r) => r,
        Err(_) => Err(format!("Get {url:?}: context deadline exceeded")),
    }
}

/// `writeCache`: written whole beside the cache, then renamed over it.
fn write_cache(path: &std::path::Path, p: &Persisted) -> Result<(), String> {
    let dir = path.parent().unwrap_or(std::path::Path::new("."));
    mkdir_private(dir).map_err(|e| e.to_string())?;
    let base = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let mut f = tempfile::Builder::new()
        .prefix(&format!("{base}."))
        .suffix(".tmp")
        .tempfile_in(dir)
        .map_err(|e| e.to_string())?;
    use std::io::Write;
    f.write_all(p.to_json().as_bytes()).map_err(|e| e.to_string())?;
    f.persist(path).map_err(|e| e.error.to_string())?;
    Ok(())
}

/// `os.MkdirAll(dir, 0o700)`.
pub(crate) fn mkdir_private(dir: &std::path::Path) -> std::io::Result<()> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b.create(dir)
}

/// The snapshot's entries.
fn snapshot_entries() -> HashMap<String, Entry> {
    Persisted::decode(EMBEDDED_SNAPSHOT).map(|s| normalize_map(s.models)).unwrap_or_default()
}

/// `mergeSources`: models.dev's and then LiteLLM's entries over base. Sync
/// and the snapshot's generator both use it, so they agree field by field.
pub(crate) fn merge_sources(
    mut base: HashMap<String, Entry>,
    models_dev: HashMap<String, Entry>,
    litellm: HashMap<String, Entry>,
) -> HashMap<String, Entry> {
    for src in [models_dev, litellm] {
        for (k, v) in src {
            let cur = base.remove(&k).unwrap_or_default();
            base.insert(k, merge_entry(cur, v));
        }
    }
    base
}

fn normalize_map(input: HashMap<String, Entry>) -> HashMap<String, Entry> {
    let mut out = HashMap::with_capacity(input.len());
    for (k, mut v) in input {
        let nk = k.trim().to_lowercase();
        if nk.is_empty() {
            continue;
        }
        if v.id.is_empty() {
            v.id = k;
        }
        v.capabilities = normalize_caps(std::mem::take(&mut v.capabilities));
        v.input_cost_per_million = clean_price(v.input_cost_per_million);
        v.output_cost_per_million = clean_price(v.output_cost_per_million);
        out.insert(nk, v);
    }
    out
}

pub(crate) fn merge_entry(base: Entry, next: Entry) -> Entry {
    let mut out = base;
    if out.id.is_empty() {
        out.id = next.id;
    }
    if next.context_window > 0 {
        out.context_window = next.context_window;
    }
    if next.max_output_tokens > 0 {
        out.max_output_tokens = next.max_output_tokens;
    }
    if next.input_cost_per_million > 0.0 {
        out.input_cost_per_million = next.input_cost_per_million;
    }
    if next.output_cost_per_million > 0.0 {
        out.output_cost_per_million = next.output_cost_per_million;
    }
    if !next.capabilities.is_empty() {
        let mut caps = std::mem::take(&mut out.capabilities);
        caps.extend(next.capabilities);
        out.capabilities = normalize_caps(caps);
    }
    out
}

/// Lower case, trimmed, without duplicates, sorted.
pub(crate) fn normalize_caps(input: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for s in input {
        let s = s.trim().to_lowercase();
        if s.is_empty() || out.contains(&s) {
            continue;
        }
        out.push(s);
    }
    out.sort();
    out
}

pub(crate) fn clean_price(v: f64) -> f64 {
    if v <= 0.0 || !v.is_finite() {
        return 0.0;
    }
    (v * 1_000_000.0).round() / 1_000_000.0
}

pub(crate) fn is_empty_entry(e: &Entry) -> bool {
    e.context_window == 0
        && e.max_output_tokens == 0
        && e.capabilities.is_empty()
        && e.input_cost_per_million == 0.0
        && e.output_cost_per_million == 0.0
}
