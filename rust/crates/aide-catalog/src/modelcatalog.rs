//! Open model metadata (context window, output limit, capability tags and
//! reference USD prices per 1M tokens) from the MIT-licensed open catalogs
//! models.dev and LiteLLM: loaded from a snapshot built in, a cache on disk,
//! and synced in the background. It only
//! enriches: local agent discovery decides which models exist, and unknown
//! or custom models are never made up or fuzzy-matched.

use std::collections::BTreeMap;
use std::io::Write as _;
use std::ops::Range;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use jiff::Timestamp;
use serde::de::{MapAccess, Visitor};
use serde::{Deserialize, Deserializer};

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
/// (examples/model_catalog_gen.rs), never written by hand.
pub(crate) static EMBEDDED_SNAPSHOT: &[u8] = include_bytes!("../data/model-catalog.json");

/// What a model may be able to do, sorted.
const CAPABILITIES: [&str; 5] = ["attachments", "reasoning", "structured_output", "tools", "vision"];

/// The set of CAPABILITIES named: a bit each.
pub(crate) fn capability_set<'a>(names: impl IntoIterator<Item = &'a str>) -> u8 {
    let bit = |n: &str| CAPABILITIES.iter().position(|c| c.eq_ignore_ascii_case(n.trim()));
    names.into_iter().filter_map(bit).fold(0, |set, i| set | 1 << i)
}

fn de_capabilities<'de, D: Deserializer<'de>>(d: D) -> Result<u8, D::Error> {
    let names = Option::<Vec<String>>::deserialize(d)?.unwrap_or_default();
    Ok(capability_set(names.iter().map(String::as_str)))
}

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
    /// See `capability_names`.
    #[serde(deserialize_with = "de_capabilities")]
    pub(crate) capabilities: u8,
    #[serde(deserialize_with = "gojson::nd")]
    pub input_cost_per_million: f64,
    #[serde(deserialize_with = "gojson::nd")]
    pub output_cost_per_million: f64,
}

impl Entry {
    /// Capability tags, sorted.
    pub fn capability_names(&self) -> Vec<String> {
        let has = |i: &usize| self.capabilities & 1 << i != 0;
        (0..CAPABILITIES.len()).filter(has).map(|i| CAPABILITIES[i].to_string()).collect()
    }

    /// The entry as Go's `json.Marshal` writes it (empty fields left out).
    pub(crate) fn to_json(&self) -> String {
        let mut s = format!("{{\"id\":{}", gojson::string(&self.id));
        if self.context_window != 0 {
            s.push_str(&format!(",\"context_window\":{}", self.context_window));
        }
        if self.max_output_tokens != 0 {
            s.push_str(&format!(",\"max_output_tokens\":{}", self.max_output_tokens));
        }
        if self.capabilities != 0 {
            let caps: Vec<String> = self.capability_names().iter().map(|c| gojson::string(c)).collect();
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

/// Entries by key, as the sources are read and merged.
pub(crate) type Entries = BTreeMap<String, Entry>;

/// The entries as the catalog keeps them. There are thousands, of which a
/// few are looked up: they take two allocations, not a few each.
#[derive(Default)]
pub(crate) struct Table {
    /// The keys and ids, one after another.
    text: String,
    /// In the order of their keys, once sorted.
    rows: Vec<Row>,
}

/// An Entry, with where its key and id are in the text.
struct Row {
    key: Range<usize>,
    id: Range<usize>,
    capabilities: u8,
    context_window: u32,
    max_output_tokens: u32,
    input_cost_per_million: f64,
    output_cost_per_million: f64,
}

impl Table {
    fn add_text(&mut self, s: &str) -> Range<usize> {
        let start = self.text.len();
        self.text.push_str(s);
        start..self.text.len()
    }

    /// Adds e under key; `sort` follows the last.
    fn push(&mut self, key: &str, e: &Entry) {
        let lower = key.trim().to_lowercase();
        if lower.is_empty() {
            return;
        }
        let id = if e.id.is_empty() { key } else { &e.id };
        let key = self.add_text(&lower);
        let id = if id == lower { key.clone() } else { self.add_text(id) };
        self.rows.push(Row {
            key,
            id,
            capabilities: e.capabilities,
            context_window: e.context_window,
            max_output_tokens: e.max_output_tokens,
            input_cost_per_million: clean_price(e.input_cost_per_million),
            output_cost_per_million: clean_price(e.output_cost_per_million),
        });
    }

    fn sort(mut self) -> Table {
        self.rows.sort_by(|a, b| self.text[a.key.clone()].cmp(&self.text[b.key.clone()]));
        self.text.shrink_to_fit();
        self.rows.shrink_to_fit();
        self
    }

    pub(crate) fn get(&self, key: &str) -> Option<Entry> {
        let i = self.rows.binary_search_by(|r| self.text[r.key.clone()].cmp(key)).ok()?;
        Some(self.entry(&self.rows[i]))
    }

    fn entry(&self, r: &Row) -> Entry {
        Entry {
            id: self.text[r.id.clone()].to_string(),
            context_window: r.context_window,
            max_output_tokens: r.max_output_tokens,
            capabilities: r.capabilities,
            input_cost_per_million: r.input_cost_per_million,
            output_cost_per_million: r.output_cost_per_million,
        }
    }

    /// Each key and its entry, in order.
    pub(crate) fn iter(&self) -> impl Iterator<Item = (&str, Entry)> {
        self.rows.iter().map(|r| (&self.text[r.key.clone()], self.entry(r)))
    }

    fn entries(&self) -> Entries {
        self.iter().map(|(k, e)| (k.to_string(), e)).collect()
    }
}

/// Reads a JSON object of entries, keeping none of its strings.
impl<'de> Deserialize<'de> for Table {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Table, D::Error> {
        struct Read;
        impl<'de> Visitor<'de> for Read {
            type Value = Table;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a map of models")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut m: A) -> Result<Table, A::Error> {
                let mut t = Table::default();
                while let Some((k, e)) = m.next_entry::<String, Entry>()? {
                    t.push(&k, &e);
                }
                Ok(t.sort())
            }
        }
        d.deserialize_map(Read)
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
#[derive(Default, Deserialize)]
#[serde(default)]
pub(crate) struct Persisted {
    #[serde(deserialize_with = "gojson::nd")]
    pub version: i64,
    #[serde(deserialize_with = "gojson::nd")]
    pub source: String,
    #[serde(deserialize_with = "gojson::de_time")]
    pub synced_at: Option<Timestamp>,
    #[serde(deserialize_with = "gojson::nd")]
    pub models: Table,
}

impl Persisted {
    pub(crate) fn decode(data: &[u8]) -> Result<Persisted, String> {
        serde_json::from_slice(data).map_err(|e| e.to_string())
    }
}

/// An upstream catalog's parser.
type Parser = fn(&[u8]) -> Result<Entries, String>;

struct State {
    entries: Table,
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
        let mut st = State { entries: Table::default(), status: Status::default() };
        // Cold start: the snapshot first, so offline hosts work at once.
        if let Ok(snap) = Persisted::decode(EMBEDDED_SNAPSHOT)
            && !snap.models.rows.is_empty()
        {
            st.entries = snap.models;
            st.status = Status {
                source: SOURCE_SNAPSHOT.into(),
                model_count: st.entries.rows.len(),
                synced_at: snap.synced_at,
                ..Status::default()
            };
        }
        if let Some(p) = &opts.cache_path
            && let Ok(raw) = std::fs::read(p)
            && let Ok(cached) = Persisted::decode(&raw)
            && cached.version == CACHE_VERSION
            && !cached.models.rows.is_empty()
        {
            st.entries = cached.models;
            st.status = Status {
                source: SOURCE_CACHE.into(),
                model_count: st.entries.rows.len(),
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
                return Some(e);
            }
            if let Some(i) = k.rfind('/')
                && i + 1 < k.len()
                && let Some(e) = st.entries.get(&k[i + 1..])
            {
                return Some(e);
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
                Entries::new()
            }
        };
        let ll = match self.fetch_source(&self.litellm_url, parse_litellm).await {
            Ok(m) => m,
            Err(e) => {
                errs.push(format!("litellm: {e}"));
                Entries::new()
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
            (st.entries.entries(), st.status.synced_at)
        };
        let mut merged = Table::default();
        for (k, e) in merge_sources(base, md, ll) {
            merged.push(&k, &e);
        }
        let merged = merged.sort();
        if partial.is_empty() {
            (self.log)("INFO", "model catalog synced", &[("models", merged.rows.len().to_string())]);
        } else {
            (self.log)(
                "WARN",
                "model catalog sync completed with partial source error",
                &[("models", merged.rows.len().to_string()), ("err", partial.clone())],
            );
        }
        if let Some(p) = &self.cache_path
            && let Err(e) = write_cache(p, synced_at, &merged)
        {
            (self.log)("WARN", "model catalog cache write failed", &[("err", e)]);
        }
        {
            let mut st = self.state.write().unwrap();
            st.status = Status {
                source: SOURCE_SYNCED.into(),
                model_count: merged.rows.len(),
                synced_at,
                last_attempt_at: Some(attempt_at),
                last_error: partial.clone(),
            };
            st.entries = merged;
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
    async fn fetch_source(&self, url: &str, parse: Parser) -> Result<Entries, String> {
        if url.is_empty() {
            return Ok(Entries::new());
        }
        let body = fetch(url).await?;
        // Megabytes of JSON.
        let parsed = tokio::task::spawn_blocking(move || parse(&body)).await.map_err(|e| e.to_string())?;
        let parsed = parsed.map_err(|e| format!("parse: {e}"))?;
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
/// As Go's `json.Marshal` writes it: map keys sorted.
fn write_cache(path: &std::path::Path, synced_at: Option<Timestamp>, entries: &Table) -> Result<(), String> {
    let dir = path.parent().unwrap_or(std::path::Path::new("."));
    mkdir_private(dir).map_err(|e| e.to_string())?;
    let base = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let mut f = tempfile::Builder::new()
        .prefix(&format!("{base}."))
        .suffix(".tmp")
        .tempfile_in(dir)
        .map_err(|e| e.to_string())?;
    let mut write = || {
        let mut w = std::io::BufWriter::new(&mut f);
        let (source, at) = (gojson::string(SOURCE_SYNCED), gojson::time(synced_at));
        write!(w, "{{\"version\":{CACHE_VERSION},\"source\":{source},\"synced_at\":{at},\"models\":{{")?;
        for (i, (k, e)) in entries.iter().enumerate() {
            write!(w, "{}{}:{}", if i > 0 { "," } else { "" }, gojson::string(k), e.to_json())?;
        }
        w.write_all(b"}}")?;
        w.flush()
    };
    write().map_err(|e| e.to_string())?;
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
fn snapshot_entries() -> Entries {
    Persisted::decode(EMBEDDED_SNAPSHOT).map(|s| s.models.entries()).unwrap_or_default()
}

/// `mergeSources`: models.dev's and then LiteLLM's entries over base. Sync
/// and the snapshot's generator both use it, so they agree field by field.
pub(crate) fn merge_sources(mut base: Entries, models_dev: Entries, litellm: Entries) -> Entries {
    for src in [models_dev, litellm] {
        for (k, v) in src {
            let cur = base.remove(&k).unwrap_or_default();
            base.insert(k, merge_entry(cur, v));
        }
    }
    base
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
    out.capabilities |= next.capabilities;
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
        && e.capabilities == 0
        && e.input_cost_per_million == 0.0
        && e.output_cost_per_million == 0.0
}
