//! Agents from the official Agent Client Protocol Registry
//! (agentclientprotocol/registry, Apache-2.0): fetched, cached, checked and
//! installed.
//!
//! A binary distribution is installed only from an https URL whose entry
//! declares its SHA-256, which the download must match; one without falls
//! back to the entry's npx or uvx distribution, or is not installable.
//! Binaries unpack into their own folders under
//! `<data>/acp-registry/installed/<agent-name>/<version>/`. Dedicated
//! built-in providers such as antigravity (Registry id antigravity-acp) are
//! never installed through the generic path (工单 #110 / #111, 审计 D).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use aide_base::gourl::Url;
use jiff::Timestamp;
use regex::Regex;
use serde::{Deserialize, Serialize, Serializer};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;

use crate::gojson::{self, nd};

mod archive;
#[cfg(test)]
mod tests;

use archive::{extract_archive, move_dir, safe_extract_path};

/// The official Registry's index on its CDN (Apache-2.0).
pub const DEFAULT_REGISTRY_URL: &str = "https://cdn.agentclientprotocol.com/registry/v1/latest/registry.json";

const DEFAULT_CACHE_TTL: Duration = Duration::from_secs(24 * 3600);
/// After a failed refresh, how long `list` serves what it fell back to
/// before trying the network again (unless forced).
const FAILURE_TTL: Duration = Duration::from_secs(5 * 60);
const MAX_INDEX_BYTES: usize = 8 << 20;
/// Real agent packages are large (some over 250 MB); still bounded.
const MAX_ARCHIVE_BYTES: u64 = 1 << 30;
pub(crate) const MAX_EXTRACTED_BYTES: u64 = 2 << 30;
pub(crate) const MAX_EXTRACTED_FILES: usize = 16384;
/// A download takes as long as it needs while bytes keep arriving: it fails
/// when connecting, the response's headers or a pause in its body take
/// longer than these.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
const RESPONSE_HEADER_TIMEOUT: Duration = Duration::from_secs(30);
const DOWNLOAD_IDLE_TIMEOUT: Duration = Duration::from_secs(60);
/// The index's request, whole (`http.Client.Timeout`).
const INDEX_TIMEOUT: Duration = Duration::from_secs(20);

const USER_AGENT: &str = "aide-acp-registry/1.0";

/// The official Registry index, verbatim (indented), as of when it was last
/// regenerated: `curl -fsSL <DEFAULT_REGISTRY_URL> | python3 -m
/// json.tool --indent 2 >
/// data/acp-registry.json`, then this crate's tests.
static EMBEDDED_SNAPSHOT: &[u8] = include_bytes!("../data/acp-registry.json");

fn is_empty_str(s: &str) -> bool {
    s.is_empty()
}

/// The registry's index (agentclientprotocol/registry's schema).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Index {
    #[serde(deserialize_with = "nd")]
    pub version: String,
    #[serde(deserialize_with = "nd")]
    pub agents: Vec<Entry>,
}

/// One agent's manifest.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Entry {
    #[serde(deserialize_with = "nd")]
    pub id: String,
    #[serde(deserialize_with = "nd")]
    pub name: String,
    #[serde(deserialize_with = "nd")]
    pub version: String,
    #[serde(deserialize_with = "nd", skip_serializing_if = "is_empty_str")]
    pub description: String,
    #[serde(deserialize_with = "nd", skip_serializing_if = "is_empty_str")]
    pub repository: String,
    #[serde(deserialize_with = "nd", skip_serializing_if = "is_empty_str")]
    pub license: String,
    #[serde(deserialize_with = "nd", skip_serializing_if = "Vec::is_empty")]
    pub authors: Vec<String>,
    #[serde(deserialize_with = "nd", skip_serializing_if = "is_empty_str")]
    pub icon: String,
    #[serde(deserialize_with = "nd")]
    pub distribution: Distribution,
}

/// How an agent is distributed.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Distribution {
    /// By platform ("linux-x86_64").
    #[serde(deserialize_with = "nd", skip_serializing_if = "BTreeMap::is_empty")]
    pub binary: BTreeMap<String, BinaryTarget>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub npx: Option<PackageTarget>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uvx: Option<PackageTarget>,
}

/// A platform's binary archive.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BinaryTarget {
    #[serde(deserialize_with = "nd")]
    pub archive: String,
    #[serde(deserialize_with = "nd")]
    pub cmd: String,
    #[serde(deserialize_with = "nd", skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(deserialize_with = "nd", skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    #[serde(deserialize_with = "nd", skip_serializing_if = "is_empty_str")]
    pub sha256: String,
}

/// A package runner's distribution (npx, uvx).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PackageTarget {
    #[serde(deserialize_with = "nd")]
    pub package: String,
    #[serde(deserialize_with = "nd", skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(deserialize_with = "nd", skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
}

/// The index as loaded, and where it came from.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ListResult {
    pub entries: Vec<Entry>,
    /// "remote", "cache" or "embedded".
    pub source: String,
    /// None: Go's zero time.
    pub synced_at: Option<Timestamp>,
    pub last_error: String,
    pub platform: String,
}

/// An agent just installed, ready to be saved among the machine's custom
/// ACP agents.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct InstallResult {
    pub name: String,
    pub registry_id: String,
    pub registry_version: String,
    /// "binary", "npx" or "uvx".
    pub distribution: String,
    pub command: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub dir: String,
    pub install_dir: String,
    pub sha256: String,
}

/// How a registry is set up (zero values: production defaults).
#[derive(Clone, Debug, Default)]
pub struct Options {
    /// The machine's data folder; None: no cache and no binary installs.
    pub data_dir: Option<PathBuf>,
    /// The index's URL; "" means AIDE_ACP_REGISTRY_URL, else the default.
    pub url: String,
    pub cache_ttl: Duration,
    /// "windows-x86_64" and the like; "" means [`current_platform`].
    pub platform: String,
    /// The PATH runners are looked for on ("": the login shell's).
    pub path_env: String,
}

#[derive(Default)]
struct Mem {
    cached: Option<Index>,
    source: String,
    synced_at: Option<Timestamp>,
    last_error: String,
    /// When the last refresh failed (None: it did not).
    failed_at: Option<Instant>,
}

/// Loads, caches and installs the official Registry's agents.
pub struct Registry {
    data_dir: Option<PathBuf>,
    url: String,
    pub(crate) idle: Duration,
    ttl: Duration,
    platform: String,
    path_env: String,
    mem: Mutex<Mem>,
}

/// `cacheEnvelope`: the index cache's file.
#[derive(Serialize, Deserialize)]
struct CacheEnvelope {
    #[serde(serialize_with = "ser_time", deserialize_with = "gojson::de_time", default)]
    synced_at: Option<Timestamp>,
    #[serde(default, deserialize_with = "nd")]
    index: Index,
}

fn ser_time<S: Serializer>(t: &Option<Timestamp>, s: S) -> Result<S::Ok, S::Error> {
    let q = gojson::time(*t);
    s.serialize_str(&q[1..q.len() - 1])
}

/// `CurrentPlatform`: this machine's Registry target ("os-arch").
pub fn current_platform() -> String {
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        o => o,
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        "x86" => "386",
        a => a,
    };
    platform_for(os, arch)
}

/// `PlatformFor`: a Go GOOS/GOARCH pair's Registry target.
pub fn platform_for(goos: &str, goarch: &str) -> String {
    let arch = match goarch {
        "amd64" => "x86_64",
        "arm64" => "aarch64",
        a => a,
    };
    format!("{goos}-{arch}")
}

/// `EmbeddedIndex`: the snapshot built in.
pub fn embedded_index() -> Result<Index, String> {
    serde_json::from_slice(EMBEDDED_SNAPSHOT).map_err(|e| format!("parse embedded acp registry snapshot: {e}"))
}

fn since(t: Option<Timestamp>) -> Duration {
    match t {
        None => Duration::MAX,
        Some(t) => Duration::try_from(Timestamp::now().duration_since(t)).unwrap_or(Duration::ZERO),
    }
}

impl Registry {
    /// `New`.
    pub fn new(opts: Options) -> Registry {
        let mut url = opts.url.trim().to_string();
        if url.is_empty() {
            url = std::env::var("AIDE_ACP_REGISTRY_URL").unwrap_or_default().trim().to_string();
        }
        if url.is_empty() {
            url = DEFAULT_REGISTRY_URL.into();
        }
        Registry {
            data_dir: opts.data_dir.filter(|d| !d.as_os_str().is_empty()),
            url,
            idle: DOWNLOAD_IDLE_TIMEOUT,
            ttl: if opts.cache_ttl.is_zero() { DEFAULT_CACHE_TTL } else { opts.cache_ttl },
            platform: if opts.platform.is_empty() { current_platform() } else { opts.platform },
            path_env: opts.path_env,
            mem: Mutex::new(Mem::default()),
        }
    }

    /// This registry's target platform.
    pub fn platform(&self) -> &str {
        &self.platform
    }

    fn cache_path(&self) -> Option<PathBuf> {
        self.data_dir.as_ref().map(|d| d.join("acp-registry").join("index-cache.json"))
    }

    fn installed_root(&self) -> PathBuf {
        self.data_dir.clone().unwrap_or_default().join("acp-registry").join("installed")
    }

    fn result(&self, idx: &Index, source: &str, synced_at: Option<Timestamp>, last_error: &str) -> ListResult {
        ListResult {
            entries: idx.agents.clone(),
            source: source.into(),
            synced_at,
            last_error: last_error.into(),
            platform: self.platform.clone(),
        }
    }

    fn remember(&self, idx: &Index, source: &str, synced_at: Option<Timestamp>, err: &str) {
        let mut m = self.mem.lock().unwrap();
        m.cached = Some(idx.clone());
        m.source = source.into();
        m.synced_at = synced_at;
        m.last_error = err.into();
        m.failed_at = if err.is_empty() { None } else { Some(Instant::now()) };
    }

    /// `List`: the index, from memory or the disk cache while fresh, else
    /// from the network, falling back to the cache or the snapshot when the
    /// network fails.
    pub async fn list(&self, force_refresh: bool) -> ListResult {
        {
            let m = self.mem.lock().unwrap();
            if let Some(idx) = &m.cached {
                let fresh = since(m.synced_at) < self.ttl || m.failed_at.is_some_and(|f| f.elapsed() < FAILURE_TTL);
                if !force_refresh && fresh {
                    return self.result(idx, &m.source, m.synced_at, &m.last_error);
                }
            }
        }
        // The disk cache before the network, when not forced.
        let disk = self.read_disk_cache().filter(|e| !e.index.agents.is_empty());
        if let Some(env) = &disk
            && !force_refresh
            && since(env.synced_at) < self.ttl
        {
            self.remember(&env.index, "cache", env.synced_at, "");
            return self.result(&env.index, "cache", env.synced_at, "");
        }
        match self.fetch_remote().await {
            Ok(idx) => {
                let now = Timestamp::now();
                self.write_disk_cache(&CacheEnvelope { synced_at: Some(now), index: idx.clone() });
                self.remember(&idx, "remote", Some(now), "");
                self.result(&idx, "remote", Some(now), "")
            }
            Err(err) => {
                // Gracefully: the stale cache first, then the snapshot.
                if let Some(env) = disk {
                    self.remember(&env.index, "cache", env.synced_at, &err);
                    return self.result(&env.index, "cache", env.synced_at, &err);
                }
                let emb = embedded_index().unwrap_or_default();
                self.remember(&emb, "embedded", None, &err);
                self.result(&emb, "embedded", None, &err)
            }
        }
    }

    async fn fetch_remote(&self) -> Result<Index, String> {
        let run = async {
            let get = crate::net::Get {
                headers: &[("Accept", "application/json"), ("User-Agent", USER_AGENT)],
                ..Default::default()
            };
            let mut res = crate::net::get(&self.url, &get).await?;
            if res.status != http::StatusCode::OK {
                return Err(format!("registry HTTP {}", res.status.as_u16()));
            }
            res.read_limited(MAX_INDEX_BYTES).await
        };
        let b = match tokio::time::timeout(INDEX_TIMEOUT, run).await {
            Ok(r) => r?,
            Err(_) => {
                return Err(format!(
                    "Get {:?}: context deadline exceeded (Client.Timeout exceeded while awaiting headers)",
                    self.url
                ));
            }
        };
        let idx: Index = serde_json::from_slice(&b).map_err(|e| format!("decode registry index: {e}"))?;
        if idx.agents.is_empty() {
            return Err("registry index contains no agents".into());
        }
        Ok(idx)
    }

    fn read_disk_cache(&self) -> Option<CacheEnvelope> {
        let b = std::fs::read(self.cache_path()?).ok()?;
        serde_json::from_slice(&b).ok()
    }

    fn write_disk_cache(&self, env: &CacheEnvelope) {
        let Some(p) = self.cache_path() else { return };
        let Ok(b) = serde_json::to_vec_pretty(env) else { return };
        if let Some(dir) = p.parent() {
            let _ = crate::modelcatalog::mkdir_private(dir);
        }
        let tmp = p.with_file_name("index-cache.json.tmp");
        if write_private(&tmp, &b).is_ok() {
            let _ = std::fs::rename(&tmp, &p);
        }
    }

    /// `Install`: downloads (checking a binary's SHA-256) and prepares an
    /// official Registry agent in a folder of its own. reserved says which
    /// names Aide may not use for it (built-in agents, and custom agents
    /// other than this entry's earlier install); a desired name that is
    /// reserved is refused, never overwritten.
    pub async fn install(
        &self,
        registry_id: &str,
        desired_name: &str,
        reserved: Option<&(dyn Fn(&str) -> bool + Send + Sync)>,
    ) -> Result<InstallResult, String> {
        let registry_id = registry_id.trim();
        if registry_id.is_empty() {
            return Err("registry_id is required".into());
        }
        let b = dedicated_builtin(&Entry { id: registry_id.into(), ..Entry::default() });
        if !b.is_empty() {
            return Err(format!(
                "{b} is a dedicated built-in provider in Aide and must not be installed via the generic ACP registry"
            ));
        }
        let mut name = desired_name.trim().to_string();
        if !name.is_empty() {
            if !AGENT_NAME.is_match(&name) {
                return Err(format!(
                    "the name {name:?} is not one Aide can use: lower case letters, digits and -, starting with a letter, at most 32"
                ));
            }
            if reserved.is_some_and(|r| r(&name)) {
                return Err(format!(
                    "the name {name:?} is already used by another agent on this machine: choose another name, or remove that agent first"
                ));
            }
        }
        let entry = self.entry(registry_id).await?;
        let (kind, _, reason) = best_distribution(&entry, &self.platform);
        if kind.is_empty() {
            return Err(format!("{} cannot be installed: {reason}", entry.id));
        }
        if name.is_empty() {
            name = normalize_agent_name(&entry.id, reserved);
        }
        match kind {
            "binary" => {
                let target = entry.distribution.binary[&self.platform].clone();
                self.install_binary(&entry, &target, &name, None).await
            }
            "npx" => self.install_runner(&entry, "npx", entry.distribution.npx.as_ref().unwrap(), &name),
            "uvx" => self.install_runner(&entry, "uvx", entry.distribution.uvx.as_ref().unwrap(), &name),
            k => Err(format!("unsupported distribution {k:?}")),
        }
    }

    /// `InstallTo`: a built-in agent's program ([`builtin`]) from its
    /// entry's binary for this platform, its SHA-256 checked, into dir,
    /// where that agent finds it: what was there is replaced (工单 #133).
    pub async fn install_to(&self, registry_id: &str, dir: &Path) -> Result<InstallResult, String> {
        let name = builtin(registry_id);
        if name.is_empty() {
            return Err(format!("{registry_id:?} is not a built-in agent's program"));
        }
        // Read afresh (falling back when the registry can't be read): the
        // owner installs now what the registry names now.
        let Some(entry) = self.list(true).await.entries.into_iter().find(|e| e.id == registry_id) else {
            return Err(format!("ACP registry agent {registry_id:?} not found"));
        };
        let target = match entry.distribution.binary.get(&self.platform) {
            Some(t) if !t.archive.trim().is_empty() && !t.cmd.trim().is_empty() => t.clone(),
            _ => return Err(format!("{} has no download for this computer ({})", entry.name, self.platform)),
        };
        if target.sha256.trim().is_empty() {
            return Err(format!("{}'s download for {} names no SHA-256 to check it by", entry.name, self.platform));
        }
        self.install_binary(&entry, &target, &name, Some(dir.to_path_buf())).await
    }

    /// registry_id's entry, the registry read again once if the cached one
    /// lacks it (it may have been updated upstream).
    async fn entry(&self, registry_id: &str) -> Result<Entry, String> {
        for force in [false, true] {
            if let Some(e) = self.list(force).await.entries.into_iter().find(|e| e.id == registry_id) {
                return Ok(e);
            }
        }
        Err(format!("ACP registry agent {registry_id:?} not found"))
    }

    fn install_runner(
        &self,
        entry: &Entry,
        runner: &str,
        target: &PackageTarget,
        name: &str,
    ) -> Result<InstallResult, String> {
        let bin = aide_provider::look_path(runner, &aide_provider::search_path(&self.path_env), &[]);
        if bin.is_empty() {
            return Err(format!(
                "{runner} is required to install {} ({}) but was not found on PATH",
                entry.name, target.package
            ));
        }
        let mut args = Vec::new();
        if runner == "npx" {
            args.push("-y".to_string());
        }
        args.push(target.package.clone());
        args.extend(target.args.iter().cloned());
        Ok(InstallResult {
            name: name.into(),
            registry_id: entry.id.clone(),
            registry_version: entry.version.clone(),
            distribution: runner.into(),
            command: bin,
            args,
            env: target.env.clone(),
            ..InstallResult::default()
        })
    }

    /// `installBinary`: downloads and checks the entry's archive and places
    /// it in final_dir, by default `<data>/acp-registry/installed/<name>/<version>`.
    async fn install_binary(
        &self,
        entry: &Entry,
        target: &BinaryTarget,
        name: &str,
        final_dir: Option<PathBuf>,
    ) -> Result<InstallResult, String> {
        if self.data_dir.is_none() {
            return Err("machine data directory is not configured".into());
        }
        let why = binary_problem(target);
        if !why.is_empty() {
            return Err(format!("{} cannot be installed: {why}", entry.id));
        }
        let url_path = Url::parse(target.archive.trim()).map(|u| u.path).unwrap_or_default();
        let tmp = tempfile::Builder::new().prefix("aide-acp-install-").tempdir().map_err(|e| e.to_string())?;
        let archive_path = tmp.path().join("archive");
        let sum = self
            .download_and_hash(&target.archive, &archive_path)
            .await
            .map_err(|e| format!("download {}: {e}", entry.id))?;
        let want = declared_sha256(target);
        if sum != want {
            return Err(format!("SHA-256 verification failed for {}: expected {want}, got {sum}", entry.id));
        }
        let extract_dir = tmp.path().join("extracted");
        let cmd = target.cmd.clone();
        let (ap, ed) = (archive_path.clone(), extract_dir.clone());
        tokio::task::spawn_blocking(move || {
            crate::modelcatalog::mkdir_private(&ed).map_err(|e| e.to_string())?;
            extract_archive(&ap, &url_path, &cmd, &ed)
        })
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| format!("extract {}: {e}", entry.id))?;

        let final_dir = match final_dir {
            Some(d) => d,
            None => {
                let mut ver = sanitize_segment(&entry.version);
                if ver.is_empty() {
                    ver = "latest".into();
                }
                fresh_dir(&self.installed_root().join(sanitize_segment(name)).join(ver))
                    .map_err(|e| format!("choose install directory: {e}"))?
            }
        };
        let cmd = target.cmd.clone();
        let placed = tokio::task::spawn_blocking(move || place(&extract_dir, &final_dir, &cmd).map(|c| (c, final_dir)))
            .await
            .map_err(|e| e.to_string())??;
        let (cmd_path, final_dir) = placed;
        Ok(InstallResult {
            name: name.into(),
            registry_id: entry.id.clone(),
            registry_version: entry.version.clone(),
            distribution: "binary".into(),
            command: cmd_path.to_string_lossy().into_owned(),
            args: target.args.clone(),
            env: target.env.clone(),
            install_dir: final_dir.to_string_lossy().into_owned(),
            sha256: sum,
            ..InstallResult::default()
        })
    }

    /// `Uninstall`: removes name's binary installs.
    pub fn uninstall(&self, name: &str) -> Result<(), String> {
        if self.data_dir.is_none() || name.trim().is_empty() {
            return Ok(());
        }
        let seg = sanitize_segment(name);
        if seg.is_empty() {
            return Err(format!("refusing to remove path outside installed root: {name:?}"));
        }
        match std::fs::remove_dir_all(self.installed_root().join(seg)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
            _ => Ok(()),
        }
    }

    /// `downloadAndHash`: the download written to dst, and its SHA-256. It
    /// has no total limit: a large package on a slow line takes as long as
    /// it takes, but one that stops sending fails after the idle timeout.
    pub(crate) async fn download_and_hash(&self, raw_url: &str, dst: &Path) -> Result<String, String> {
        let redirects = |u: &Url, via: usize| {
            if !secure_download(u) {
                return Err(format!("refusing a redirect to a non-https URL ({})", redacted(u)));
            }
            if via >= 10 {
                return Err("too many redirects".into());
            }
            Ok(())
        };
        let get = crate::net::Get {
            headers: &[("User-Agent", USER_AGENT)],
            redirects: &redirects,
            connect_timeout: CONNECT_TIMEOUT,
            header_timeout: RESPONSE_HEADER_TIMEOUT,
        };
        let mut res = crate::net::get(raw_url, &get).await?;
        if res.status != http::StatusCode::OK {
            return Err(format!("HTTP {}", res.status.as_u16()));
        }
        let mut f = open_private(dst).await.map_err(|e| e.to_string())?;
        let mut h = Sha256::new();
        let mut n: u64 = 0;
        loop {
            let chunk = match tokio::time::timeout(self.idle, res.chunk()).await {
                Err(_) => return Err(format!("the download stalled: no data for {}", go_duration(self.idle))),
                Ok(None) => break,
                Ok(Some(c)) => c?,
            };
            let take = chunk.len().min((MAX_ARCHIVE_BYTES + 1 - n) as usize);
            f.write_all(&chunk[..take]).await.map_err(|e| e.to_string())?;
            h.update(&chunk[..take]);
            n += take as u64;
            if n > MAX_ARCHIVE_BYTES {
                return Err(format!("archive exceeds {MAX_ARCHIVE_BYTES} byte limit"));
            }
        }
        f.flush().await.map_err(|e| e.to_string())?;
        Ok(hex(&h.finalize()))
    }
}

/// Moves the unpacked files to final_dir (what was there kept aside until
/// they are in place) and finds the command among them.
fn place(extract_dir: &Path, final_dir: &Path, cmd: &str) -> Result<PathBuf, String> {
    if let Some(parent) = final_dir.parent() {
        crate::modelcatalog::mkdir_private(parent).map_err(|e| e.to_string())?;
    }
    let mut backup = None;
    if std::fs::symlink_metadata(final_dir).is_ok() {
        let mut b = final_dir.as_os_str().to_owned();
        b.push(".bak");
        let b = fresh_dir(Path::new(&b)).map_err(|e| format!("stage existing install backup: {e}"))?;
        move_dir(final_dir, &b).map_err(|e| format!("backup existing install: {e}"))?;
        backup = Some(b);
    }
    let restore = |backup: &Option<PathBuf>| {
        if let Some(b) = backup {
            let _ = std::fs::remove_dir_all(final_dir);
            let _ = move_dir(b, final_dir);
        }
    };
    if let Err(e) = move_dir(extract_dir, final_dir) {
        restore(&backup);
        return Err(format!("place installed files: {e}"));
    }
    let cmd_path = match resolve_installed_command(final_dir, cmd) {
        Ok(p) => p,
        Err(e) => {
            let _ = std::fs::remove_dir_all(final_dir);
            restore(&backup);
            return Err(e);
        }
    };
    if let Some(b) = &backup {
        let _ = std::fs::remove_dir_all(b);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&cmd_path, std::fs::Permissions::from_mode(0o755));
    }
    Ok(cmd_path)
}

fn write_private(p: &Path, b: &[u8]) -> std::io::Result<()> {
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    use std::io::Write;
    o.open(p)?.write_all(b)
}

async fn open_private(p: &Path) -> std::io::Result<tokio::fs::File> {
    let mut o = tokio::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    o.mode(0o600);
    o.open(p).await
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// `URL.Redacted`: the password hidden.
fn redacted(u: &Url) -> String {
    let mut u = u.clone();
    if let Some(user) = &mut u.user
        && user.password.is_some()
    {
        user.password = Some("xxxxx".into());
    }
    u.string()
}

/// `time.Duration.String`, for the durations a download waits.
pub(crate) fn go_duration(d: Duration) -> String {
    let ms = d.as_millis();
    if d < Duration::from_secs(1) {
        return format!("{ms}ms");
    }
    let total = d.as_secs_f64();
    let h = (total / 3600.0).floor() as u64;
    let m = ((total - h as f64 * 3600.0) / 60.0).floor() as u64;
    let s = total - h as f64 * 3600.0 - m as f64 * 60.0;
    let s = format!("{}", (s * 1e9).round() / 1e9);
    match (h, m) {
        (0, 0) => format!("{s}s"),
        (0, m) => format!("{m}m{s}s"),
        (h, m) => format!("{h}h{m}m{s}s"),
    }
}

/// `DedicatedBuiltin`: the Aide built-in provider an entry is ("antigravity"
/// for the Registry's antigravity-acp, by id or name, however spelled), or
/// "". Such entries are never installed through the generic path.
pub fn dedicated_builtin(e: &Entry) -> String {
    for s in [&e.id, &e.name] {
        let n = normalize_agent_name(s, None);
        let n = n.strip_prefix("google-").unwrap_or(&n);
        let n = n.strip_suffix("-acp").unwrap_or(n);
        let n = n.strip_suffix("-agent").unwrap_or(n);
        if n == "antigravity" {
            return "antigravity".into();
        }
    }
    String::new()
}

/// `Builtin`: the built-in agent a registry id is the program of, or "":
/// Google's Antigravity ACP server (antigravity-acp) is what the built-in
/// antigravity agent runs (工单 #133), installed where that agent finds it
/// ([`Registry::install_to`]), never as a custom agent beside it.
pub fn builtin(registry_id: &str) -> String {
    dedicated_builtin(&Entry { id: registry_id.into(), ..Entry::default() })
}

/// `BestDistribution`: the distribution to install for platform: binary
/// (the platform's, over https, with a declared SHA-256, in a format Aide
/// unpacks) > npx > uvx; whether the install is checked against the
/// Registry's SHA-256 (binary); and why there is none, or why the
/// platform's binary is not used when a runner is.
pub fn best_distribution(e: &Entry, platform: &str) -> (&'static str, bool, String) {
    let b = dedicated_builtin(e);
    if !b.is_empty() {
        return (
            "",
            false,
            format!("{b} is a dedicated built-in provider in Aide and is not installed via the generic ACP registry"),
        );
    }
    let mut binary_why = String::new();
    if let Some(t) = e.distribution.binary.get(platform)
        && !t.archive.trim().is_empty()
        && !t.cmd.trim().is_empty()
    {
        binary_why = binary_problem(t);
        if binary_why.is_empty() {
            return ("binary", true, String::new());
        }
    }
    if e.distribution.npx.as_ref().is_some_and(|p| !p.package.trim().is_empty()) {
        return ("npx", false, binary_why);
    }
    if e.distribution.uvx.as_ref().is_some_and(|p| !p.package.trim().is_empty()) {
        return ("uvx", false, binary_why);
    }
    if !binary_why.is_empty() {
        return ("", false, binary_why);
    }
    ("", false, format!("no distribution available for platform {platform}"))
}

static SHA256_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[0-9a-f]{64}$").unwrap());

fn declared_sha256(t: &BinaryTarget) -> String {
    let s = t.sha256.trim().to_lowercase();
    s.strip_prefix("sha256:").map(str::to_string).unwrap_or(s)
}

/// `secureDownload`: https, or plain http to this computer's own loopback
/// address (a test's or a local mirror's registry; what it serves is still
/// checked against its SHA-256).
pub(crate) fn secure_download(u: &Url) -> bool {
    if u.host.is_empty() {
        return false;
    }
    match u.scheme.as_str() {
        "https" => true,
        "http" => {
            let h = u.hostname();
            h.eq_ignore_ascii_case("localhost") || h.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
        }
        _ => false,
    }
}

/// `binaryProblem`: why Aide will not install a binary target ("" when it will).
fn binary_problem(t: &BinaryTarget) -> String {
    let u = match Url::parse(t.archive.trim()) {
        Ok(u) if secure_download(&u) => u,
        _ => return "its binary download is not an https URL, so Aide will not install it".into(),
    };
    if !SHA256_RE.is_match(&declared_sha256(t)) {
        return "the Registry declares no SHA-256 for its binary, so Aide will not install and run it unverified"
            .into();
    }
    if archive_format(&u.path) == Format::Unsupported {
        return format!(
            "its binary package ({}) is in a format Aide cannot unpack (it takes .zip, .tar.gz, .tar.bz2 or a bare executable)",
            path_base(&u.path)
        );
    }
    String::new()
}

/// What a download is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Format {
    /// No archive extension: an archive by its first bytes, else a bare
    /// executable.
    Sniff,
    Zip,
    TarGz,
    TarBz2,
    Unsupported,
}

/// `archiveFormat`: the format a download's URL path names.
pub(crate) fn archive_format(p: &str) -> Format {
    let lower = p.to_lowercase();
    if lower.ends_with(".zip") {
        return Format::Zip;
    }
    if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
        return Format::TarGz;
    }
    if lower.ends_with(".tar.bz2") || lower.ends_with(".tbz2") || lower.ends_with(".tbz") {
        return Format::TarBz2;
    }
    for ext in [
        ".tar.xz", ".txz", ".tar.zst", ".tzst", ".tar", ".7z", ".rar", ".xz", ".zst", ".gz", ".bz2", ".dmg", ".pkg",
        ".msi", ".deb", ".rpm",
    ] {
        if lower.ends_with(ext) {
            return Format::Unsupported;
        }
    }
    Format::Sniff
}

/// Go's `path.Base`.
pub(crate) fn path_base(p: &str) -> String {
    if p.is_empty() {
        return ".".into();
    }
    let t = p.trim_end_matches('/');
    if t.is_empty() {
        return "/".into();
    }
    t[t.rfind('/').map_or(0, |i| i + 1)..].to_string()
}

static NON_SLUG: LazyLock<Regex> = LazyLock::new(|| Regex::new("[^a-z0-9-]+").unwrap());
static AGENT_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[a-z][a-z0-9-]{0,31}$").unwrap());

/// `NormalizeAgentName`: a registry id made a valid custom agent name
/// (`^[a-z][a-z0-9-]{0,31}$`); one that is reserved gets "-acp", or else a
/// number, after it.
pub fn normalize_agent_name(registry_id: &str, reserved: Option<&(dyn Fn(&str) -> bool + Send + Sync)>) -> String {
    let s = registry_id.trim().to_lowercase().replace('_', "-");
    let s = NON_SLUG.replace_all(&s, "-");
    let mut s = s.trim_matches('-').to_string();
    if s.is_empty() || !s.as_bytes()[0].is_ascii_lowercase() {
        s = format!("acp-{s}");
    }
    if s.len() > 32 {
        s = s[..32].trim_end_matches('-').to_string();
    }
    if let Some(reserved) = reserved
        && reserved(&s)
    {
        let mut cand = s.clone();
        if !cand.ends_with("-acp") {
            if cand.len() > 28 {
                cand = cand[..28].trim_end_matches('-').to_string();
            }
            cand.push_str("-acp");
        }
        if !reserved(&cand) {
            return cand;
        }
        for i in 2..=99 {
            let suffix = format!("-{i}");
            let mut base = s.clone();
            if base.len() + suffix.len() > 32 {
                base = base[..32 - suffix.len()].trim_end_matches('-').to_string();
            }
            let c = format!("{base}{suffix}");
            if !reserved(&c) {
                return c;
            }
        }
    }
    s
}

/// `freshDir`: dir, or when something is there already (the same version
/// installed before, its agent maybe still running) the first free dir-2,
/// dir-3, …: what is there is left alone, since Windows removes neither a
/// running program's file nor its folder; uninstall removes them all.
pub(crate) fn fresh_dir(dir: &Path) -> Result<PathBuf, String> {
    if let Some(parent) = dir.parent() {
        match std::fs::metadata(parent) {
            Ok(m) if !m.is_dir() => return Err(format!("install parent {} is not a directory", parent.display())),
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.to_string()),
            _ => {}
        }
    }
    let free = |d: &Path| match std::fs::symlink_metadata(d) {
        Ok(_) => Ok(false),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(true),
        Err(e) => Err(e.to_string()),
    };
    if free(dir)? {
        return Ok(dir.to_path_buf());
    }
    for i in 2..=10000 {
        let mut d = dir.as_os_str().to_owned();
        d.push(format!("-{i}"));
        let d = PathBuf::from(d);
        if free(&d)? {
            return Ok(d);
        }
    }
    Err(format!("too many existing install directories for {}", dir.display()))
}

/// `resolveInstalledCommand`: the target's command among the installed files.
fn resolve_installed_command(install_dir: &Path, cmd: &str) -> Result<PathBuf, String> {
    let cleaned = cmd.trim();
    if cleaned.is_empty() {
        return Err("registry binary target has empty cmd".into());
    }
    let target = safe_extract_path(install_dir, cleaned)?;
    let mut candidates = vec![target.clone()];
    if cfg!(windows) && !target.to_string_lossy().to_lowercase().ends_with(".exe") {
        let mut t = target.into_os_string();
        t.push(".exe");
        candidates.push(t.into());
    }
    for c in candidates {
        if std::fs::metadata(&c).is_ok_and(|m| !m.is_dir()) {
            return Ok(c);
        }
    }
    Err(format!("installed command {cmd:?} not found inside extracted archive"))
}

/// `sanitizeSegment`: a name or version made one path segment.
fn sanitize_segment(s: &str) -> String {
    let s = s.trim().replace(['/', '\\'], "-").replace("..", "-");
    s.trim_matches(|c| c == '-' || c == '.').to_string()
}
