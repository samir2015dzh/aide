//! DeepSeek Harness (DSH), the one ACP agent whose configuration Aide
//! knows: its permission presets as a session's modes (`dshpresets.go`),
//! the DSH desktop app's providers (`dshproviders.go`) and its models
//! before its first session (`dshmodels.go`).

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use serde_json::{Value, json};

use super::Provider;
use super::config::SessionConfig;
use super::session::Conn;
use super::yaml::{self, Kind, Node, value};
use crate::{Check, Decision, Error, Gate, Mode, Model, Offers, Problem, probe};

// ---- permission presets (dshpresets.go) ----
//
// DeepSeek Harness's permission presets (read-only, workspace-write,
// danger-full-access, and any others its configuration has) are its
// sessions' modes, but its ACP bridge offers no modes: a session gets the
// preset its process's configuration names for new sessions (the
// permission row's defaultPreset, @deepseek-ai/dsh-permission-presets),
// when it is created, and keeps it in its own log (resumed, it has it
// still). Aide starts one dsh process per session, so it starts a new
// session's process with a --patch overlay naming the chosen preset: no
// other session, and none of the owner's DSH configuration, changes. The
// overlay replaces the permission row's whole config, so it is that row as
// `dsh --dump-config` composes it (the owner's own layers too), with only
// defaultPreset changed.

const DSH_PRESETS_PLUGIN: &str = "@deepseek-ai/dsh-permission-presets";

/// `dshPresetsDefault`: the plugin's preset table when its row has none.
const DSH_PRESETS_DEFAULT: [&str; 2] = ["workspace-write", "danger-full-access"];

/// `dshPresets`: the permission row of a dsh profile's configuration.
#[derive(Clone, Debug)]
pub(crate) struct DshPresets {
    pub modes: Vec<Mode>,
    /// The effective default preset (never "" when there are modes).
    pub own: String,
    id: String,
    /// None: none (the plugin's defaults).
    config: Option<Node>,
}

/// `dumpDSH`: the configuration of the profile cmd starts, as dsh
/// composes it.
pub(crate) async fn dump_dsh(env: &[String], cmd: &[String], deadline: Option<Instant>) -> Result<Vec<u8>, Error> {
    let mut args = cmd[1..].to_vec();
    args.push("--dump-config".into());
    let (out, problem, detail) = probe(env, &cmd[0], &args, deadline).await;
    if problem != Problem::None {
        return Err(Error::new(format!("reading its configuration (--dump-config) failed: {}", detail.trim())));
    }
    Ok(out)
}

/// `parseDSHPresets`: the permission row of dump (None: none, or off);
/// env, the session's, for the DSH desktop app's default preset.
pub(crate) fn parse_dsh_presets(dump: &[u8], env: Option<&[String]>) -> Result<Option<DshPresets>, String> {
    let doc = yaml::parse(&String::from_utf8_lossy(dump)).map_err(|e| format!("reading its configuration: {e}"))?;
    let Some(root) = doc else { return Ok(None) };
    let Some(row) = find_dsh_row(&root, DSH_PRESETS_PLUGIN) else { return Ok(None) };
    let (id, config) = (row.get("id"), row.get("config"));
    let Some(id) = id.filter(|id| !id.value.is_empty()) else { return Ok(None) };
    if row.get("disabled").is_some_and(Node::is_true) {
        return Ok(None);
    }
    let mut ps = DshPresets { modes: Vec::new(), own: String::new(), id: id.value.clone(), config: config.cloned() };
    let mut names: Vec<String> = DSH_PRESETS_DEFAULT.iter().map(|s| s.to_string()).collect();
    if let Some(c) = &ps.config {
        if c.kind != Kind::Mapping {
            return Err("its permission presets are not a table".into());
        }
        if let Some(t) = c.get("presets") {
            if t.kind != Kind::Mapping {
                return Err("its permission presets are not a table".into());
            }
            names = t.pairs().map(|(k, _)| k.value.clone()).collect();
        }
        if let Some(d) = c.get("defaultPreset").filter(|d| d.tag == "!!str") {
            ps.own = d.value.trim().to_string();
        }
    }
    for n in &names {
        let mut name = n.clone();
        if let Some(spec) = value(value(value(ps.config.as_ref(), "presets"), n), "name")
            && spec.tag == "!!str"
            && !spec.value.is_empty()
        {
            name = spec.value.clone();
        }
        ps.modes.push(Mode { id: n.clone(), name });
    }
    let has = |ps: &DshPresets, want: &str| ps.modes.iter().any(|m| m.id == want);
    if !ps.own.is_empty() && !has(&ps, &ps.own) {
        ps.own.clear();
    }
    if ps.own.is_empty()
        && let Some(env) = env
    {
        let dp = dsh_desktop_default_preset(env, &ps.id);
        if !dp.is_empty() && has(&ps, &dp) {
            ps.own = dp;
        }
    }
    if ps.own.is_empty() && !ps.modes.is_empty() {
        ps.own = if has(&ps, "workspace-write") { "workspace-write".into() } else { ps.modes[0].id.clone() };
    }
    Ok(Some(ps))
}

/// `findDSHRow`: plugin's entry in a list of entries, or in a group's.
fn find_dsh_row<'a>(list: &'a Node, plugin: &str) -> Option<&'a Node> {
    if list.kind != Kind::Sequence {
        return None;
    }
    for e in &list.content {
        if e.kind != Kind::Mapping {
            continue;
        }
        if e.get("name").is_some_and(|n| n.value == plugin) {
            return Some(e);
        }
        if let Some(r) = e.get("config").and_then(|c| find_dsh_row(c, plugin)) {
            return Some(r);
        }
    }
    None
}

impl DshPresets {
    /// `patch`: the --patch overlay that gives new sessions preset mode.
    fn patch(&self, mode: &str) -> Result<String, String> {
        let ids: Vec<&str> = self.modes.iter().map(|m| m.id.as_str()).collect();
        if !ids.contains(&mode) {
            return Err(format!("not offered by the agent (available: {})", ids.join(", ")));
        }
        let mut config = self.config.clone().unwrap_or_else(Node::mapping);
        match config.get_mut("defaultPreset") {
            Some(d) => *d = Node::str(mode),
            None => config.content.extend([Node::str("defaultPreset"), Node::str(mode)]),
        }
        Ok(yaml::marshal_row(&self.id, &config))
    }
}

/// An overlay's file, removed once the process that reads it has started
/// (Go's deferred os.Remove).
#[derive(Debug)]
pub(crate) struct Overlay(PathBuf);

impl Overlay {
    pub fn path(&self) -> String {
        self.0.to_string_lossy().into_owned()
    }
}

impl Drop for Overlay {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// `os.CreateTemp(dir, prefix*.yml)` with b in it ("" dir: the system's).
fn write_overlay(dir: &str, prefix: &str, b: &[u8]) -> Result<Overlay, Error> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let dir = if dir.is_empty() { std::env::temp_dir() } else { PathBuf::from(dir) };
    for _ in 0..100 {
        let nanos = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let path = dir.join(format!("{prefix}{}{nanos:09}{n}.yml", std::process::id()));
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
        match o.open(&path) {
            Ok(mut f) => {
                let overlay = Overlay(path);
                std::io::Write::write_all(&mut f, b).map_err(Error::from)?;
                return Ok(overlay);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(Error::from(e)),
        }
    }
    Err(Error::new("could not create an overlay file"))
}

/// `dshPresetArgs`: the arguments that start a new session with preset
/// mode, and the overlay's file, in dir, removed once dropped.
pub(crate) fn dsh_preset_args(ps: &DshPresets, mode: &str, dir: &str) -> Result<(Vec<String>, Overlay), Error> {
    let b = ps.patch(mode).map_err(Error::new)?;
    let f = write_overlay(dir, "dsh-permission-", b.as_bytes())?;
    Ok((vec!["--patch".into(), f.path()], f))
}

// ---- the DSH desktop app's providers (dshproviders.go) ----
//
// Aide starts dsh with `--profile acp`, a profile of its own; the DSH
// desktop app keeps its profile, `desktop`, to itself, and the providers
// its owner added there are in that profile's patch layer only
// (<DSH home>/profiles/desktop/cordis.patch.yml). So each dsh process Aide
// starts gets a --patch overlay giving the acp profile's llm-pi-ai row the
// desktop profile's providers as well: those the acp profile has itself
// stay as they are. Nothing of the owner's DSH configuration is written.

const DSH_PROVIDERS_PLUGIN: &str = "@deepseek-ai/dsh-llm-pi-ai";

/// `dshHome`: where DSH keeps its profiles: $DSH_HOME, else ~/.dsh.
pub(crate) fn dsh_home(env: &[String]) -> String {
    for kv in env.iter().rev() {
        if let Some((k, v)) = kv.split_once('=')
            && k == "DSH_HOME"
        {
            if !v.is_empty() {
                return v.to_string();
            }
            break;
        }
    }
    if env.is_empty()
        && let Ok(v) = std::env::var("DSH_HOME")
        && !v.is_empty()
    {
        return v;
    }
    let home = super::home_dir();
    if home.is_empty() {
        return String::new();
    }
    Path::new(&home).join(".dsh").to_string_lossy().into_owned()
}

/// The desktop profile's patch layer's entries.
fn desktop_patch(env: &[String]) -> Option<Node> {
    let home = dsh_home(env);
    if home.is_empty() {
        return None;
    }
    let b = std::fs::read(Path::new(&home).join("profiles").join("desktop").join("cordis.patch.yml")).ok()?;
    yaml::parse(&String::from_utf8_lossy(&b)).ok().flatten().filter(|d| d.kind == Kind::Sequence)
}

/// `dshDesktopProviders`: the providers table the desktop profile's patch
/// layer gives the llm-pi-ai row, or None.
pub(crate) fn dsh_desktop_providers(env: &[String]) -> Option<Node> {
    let doc = desktop_patch(env)?;
    doc.content
        .iter()
        .filter(|e| is_providers_row(e))
        .find_map(|e| {
            value(e.get("config"), "providers").filter(|ps| ps.kind == Kind::Mapping && !ps.content.is_empty())
        })
        .cloned()
}

/// `isProvidersRow`: a patch entry for the llm-pi-ai row (by its id, or
/// its plugin's name).
fn is_providers_row(e: &Node) -> bool {
    e.kind == Kind::Mapping
        && (e.get("id").is_some_and(|id| id.value == "llm-pi-ai")
            || e.get("name").is_some_and(|n| n.value == DSH_PROVIDERS_PLUGIN))
}

/// `dshDesktopDefaultPreset`: permission.defaultPreset from the desktop
/// profile's cordis.patch.yml when present (工单 #218).
fn dsh_desktop_default_preset(env: &[String], row_id: &str) -> String {
    let Some(doc) = desktop_patch(env) else { return String::new() };
    for e in &doc.content {
        if e.kind != Kind::Mapping {
            continue;
        }
        let match_id =
            e.get("id").is_some_and(|id| id.value == "permission" || !row_id.is_empty() && id.value == row_id);
        let match_name = e.get("name").is_some_and(|n| n.value == DSH_PRESETS_PLUGIN);
        if !match_id && !match_name {
            continue;
        }
        if let Some(d) = value(e.get("config"), "defaultPreset")
            && d.tag == "!!str"
            && !d.value.trim().is_empty()
        {
            return d.value.trim().to_string();
        }
    }
    String::new()
}

/// `dshProvidersPatch`: the overlay giving the llm-pi-ai row of dump (the
/// acp profile, as dsh composes it) the providers of desktop it does not
/// have, and their names; None when there are none to add, or the row is
/// not there or off. The overlay replaces the row's whole config, so it is
/// the row's own, with only providers added to.
pub(crate) fn dsh_providers_patch(
    dump: &[u8],
    desktop: Option<&Node>,
) -> Result<Option<(String, Vec<String>)>, String> {
    let Some(desktop) = desktop else { return Ok(None) };
    let Some(doc) = yaml::parse(&String::from_utf8_lossy(dump))? else { return Ok(None) };
    let Some(row) = find_dsh_row(&doc, DSH_PROVIDERS_PLUGIN) else { return Ok(None) };
    let Some(id) = row.get("id").filter(|id| !id.value.is_empty()) else { return Ok(None) };
    if row.get("disabled").is_some_and(Node::is_true) {
        return Ok(None);
    }
    let mut config = row.get("config").filter(|c| c.kind == Kind::Mapping).cloned().unwrap_or_else(Node::mapping);
    match config.get("providers") {
        Some(p) if p.kind != Kind::Mapping => return Ok(None), // not a table: left as dsh would read it
        Some(_) => {}
        None => config.content.extend([Node::str("providers"), Node::mapping()]),
    }
    let providers = config.get_mut("providers").expect("providers");
    let mut added = Vec::new();
    for (k, v) in desktop.pairs() {
        if providers.get(&k.value).is_some() {
            continue; // the acp profile's own
        }
        providers.content.extend([k.clone(), v.clone()]);
        added.push(k.value.clone());
    }
    if added.is_empty() {
        return Ok(None);
    }
    Ok(Some((yaml::marshal_row(&id.value, &config), added)))
}

/// `dshProviderArgs`: the arguments giving a dsh process the desktop
/// profile's providers, and the overlay's file, in dir; none when there
/// are none to add.
pub(crate) fn dsh_provider_args(
    dump: &[u8],
    desktop: &Node,
    dir: &str,
) -> Result<Option<(Vec<String>, Overlay)>, Error> {
    let Some((b, _)) = dsh_providers_patch(dump, Some(desktop)).map_err(Error::new)? else { return Ok(None) };
    let f = write_overlay(dir, "dsh-providers-", b.as_bytes())?;
    Ok(Some((vec!["--patch".into(), f.path()], f)))
}

// ---- models before the first session (dshmodels.go) ----
//
// DSH's ACP bridge offers no session/options: it tells its models in a
// session's config options only. A probe session is not that simple
// either: every DSH profile keeps its sessions in one place, the DSH
// desktop app's list included, so a session made only to read its options
// would stay there for the owner to find. So the probe's dsh process gets
// one more --patch overlay that keeps both its session log and projection
// cache in a directory of its own, removed when it is done (工单 #166).

/// `dshScratch`: the overlay keeping a probe's session log and projection
/// cache under dir.
fn dsh_scratch(dir: &Path) -> String {
    format!(
        "- id: session-persistence-jsonl\n  config:\n    root: {}\n- id: storage-json\n  config:\n    root: {}\n",
        yaml_string(&dir.join("sessions").to_string_lossy()),
        yaml_string(&dir.join("storages").to_string_lossy())
    )
}

/// `yamlString`: s as a YAML scalar (JSON is YAML): any path, Windows' too.
fn yaml_string(s: &str) -> String {
    Value::String(s.to_string()).to_string()
}

/// `dshProbeTTL` (modelCatalogTTL): how long what a probe found stands
/// before a check on purpose asks again; other checks keep it.
const DSH_PROBE_TTL: Duration = Duration::from_secs(5 * 60);

/// `dshSettleReads`: how many times at most a probe asks again (settled).
const DSH_SETTLE_READS: usize = 6;

/// `dshProbe`: what the last probe found.
#[derive(Debug, Default)]
pub(crate) struct DshProbe {
    /// The last probe, found or not: one failing is not tried again at
    /// every check.
    at: Option<Instant>,
    /// The last probe that found them.
    found: Option<SystemTime>,
    /// What the last probe failed at.
    why: String,
    key: String,
    offers: Option<Offers>,
}

/// `modelContext`: what a probe's findings stand for: the program file as
/// it is now and the folders it reads its account from.
fn model_context(bin: &str, env: &[String]) -> String {
    let mut values = std::collections::BTreeMap::new();
    values.insert("HOME", super::home_dir());
    let keys = ["HOME", "GEMINI_HOME", "GOOGLE_CLOUD_PROJECT", "GOOGLE_CLOUD_LOCATION", "CLOUDSDK_CONFIG"];
    for e in env {
        for k in keys {
            if let Some(v) = e.strip_prefix(k).and_then(|r| r.strip_prefix('=')) {
                values.insert(k, v.to_string());
            }
        }
    }
    let mut stamp = bin.to_string();
    if let Ok(st) = std::fs::metadata(bin) {
        let m =
            st.modified().ok().and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos());
        stamp.push_str(&format!(":{}:{m}", st.len()));
    }
    format!("{stamp}{}", serde_json::to_string(&values).unwrap_or_default())
}

impl Provider {
    /// `dshOffers`: what a new DSH session here would offer, found as
    /// above, when it was found, and what the last probe failed at; None
    /// when it could not be found.
    pub(crate) async fn dsh_offers(
        &self,
        check: &Check,
        bin: &str,
        pre: &[String],
        env: &[String],
        dump: Option<&[u8]>,
    ) -> (Option<Offers>, Option<SystemTime>, String) {
        let key = model_context(bin, env);
        let mut probe = self.probe.lock().await;
        // Found: kept, but a check on purpose past its TTL asks again. Not
        // found: a check on purpose asks again at once, others after the TTL.
        if probe.key == key
            && let Some(at) = probe.at
        {
            let fresh = at.elapsed() < DSH_PROBE_TTL;
            if probe.offers.is_some() && (!check.on_purpose || fresh)
                || probe.offers.is_none() && !check.on_purpose && fresh
            {
                return (probe.offers.clone(), probe.found, probe.why.clone());
            }
        }
        let (o, why) = self.probe_dsh(check, bin, pre, env, dump).await;
        if probe.key != key {
            probe.offers = None;
            probe.found = None;
        }
        probe.at = Some(Instant::now());
        probe.key = key;
        probe.why = why;
        if o.is_some() {
            probe.offers = o;
            probe.found = Some(SystemTime::now());
        }
        (probe.offers.clone(), probe.found, probe.why.clone()) // a failed probe keeps what an earlier one found
    }

    /// `probeDSH`: what a probe found, or, found nothing, at which step
    /// (never DSH's words: they may name what it was configured with).
    async fn probe_dsh(
        &self,
        check: &Check,
        bin: &str,
        pre: &[String],
        env: &[String],
        dump: Option<&[u8]>,
    ) -> (Option<Offers>, String) {
        let check = check.within(Duration::from_secs(45));
        let Ok(dir) = scratch_dir() else { return (None, "scratch directory".into()) };
        let scratch = dir.0.join("scratch.yml");
        if std::fs::write(&scratch, dsh_scratch(&dir.0)).is_err() {
            return (None, "scratch directory".into());
        }
        let mut args = self.args(bin, pre);
        let mut _overlay = None;
        if let (Some(dump), Some(desktop)) = (dump, dsh_desktop_providers(env))
            && let Ok(Some((more, f))) = dsh_provider_args(dump, &desktop, &dir.0.to_string_lossy())
        {
            args.extend(more);
            _overlay = Some(f);
        }
        args.extend(["--patch".into(), scratch.to_string_lossy().into_owned()]);
        let work = dir.0.join("work");
        if std::fs::create_dir(&work).is_err() {
            return (None, "scratch directory".into());
        }
        let Ok(proc) = crate::Proc::start(bin, &args, &work.to_string_lossy(), Some(env)) else {
            return (None, "start".into());
        };
        let gate = Gate::new(|_| Decision { allow: false, reason: "model discovery only".into() });
        let (conn, mut events) = Conn::open(self.agent.name.clone(), proc.clone(), Some(gate));
        tokio::spawn(async move { while events.recv().await.is_some() {} });
        let r = probe_session(&check, &conn, &work.to_string_lossy(), self.client_name()).await;
        proc.stop(Duration::from_secs(1)).await;
        r
    }
}

/// The probe's directory, removed when done.
struct ScratchDir(PathBuf);

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// `os.MkdirTemp("", "aide-dsh-models-")`.
fn scratch_dir() -> std::io::Result<ScratchDir> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    for _ in 0..100 {
        let nanos = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0);
        let p = std::env::temp_dir().join(format!(
            "aide-dsh-models-{}{nanos:09}{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let mut b = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
        match b.create(&p) {
            Ok(()) => return Ok(ScratchDir(p)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::other("no scratch directory"))
}

/// `stepFailed`.
fn step_failed(step: &str, check: &Check) -> String {
    if check.expired() { format!("{step} timed out") } else { format!("{step} failed") }
}

/// A call within the check's deadline.
async fn call_within(check: &Check, conn: &Conn, method: &str, params: Value) -> Option<Vec<u8>> {
    check.run(conn.call(method, params)).await.and_then(Result::ok)
}

/// A call within d, and the check's deadline.
async fn call_for(check: &Check, d: Duration, conn: &Conn, method: &str, params: Value) -> Option<Vec<u8>> {
    tokio::time::timeout(d, call_within(check, conn, method, params)).await.ok().flatten()
}

/// The probe's handshake and session: what it offers once settled, and
/// each model's reasoning efforts.
async fn probe_session(check: &Check, conn: &Conn, work: &str, client: &str) -> (Option<Offers>, String) {
    let init =
        json!({"protocolVersion": 1, "clientInfo": {"name": client, "version": "0.1.0"}, "clientCapabilities": {}});
    if call_within(check, conn, "initialize", init).await.is_none() {
        return (None, step_failed("initialize", check));
    }
    let Some(res) = call_within(check, conn, "session/new", json!({"cwd": work, "mcpServers": []})).await else {
        return (None, step_failed("session/new", check));
    };
    if serde_json::from_slice::<Value>(&res).is_err() {
        return (None, "session/new answer".into());
    }
    let id = super::session::session_id_of(&res);
    let mut c = SessionConfig::parse(&res);
    let mut o = c.offers();
    if !id.is_empty() {
        o = settled(check, conn, &id, &mut c, o, Duration::from_secs(1), DSH_SETTLE_READS).await;
        probe_model_efforts(check, conn, &id, &mut c, &mut o).await;
        let _ = call_within(check, conn, "session/close", json!({"sessionId": id})).await;
    }
    if o.models.is_empty() {
        return (None, "no model offered".into());
    }
    (Some(o), String::new())
}

/// `probeModelEfforts`: the thought_level options of every other model
/// offered (a custom_llm router's too) while the scratch session is open,
/// bounded so discovery stays fast (工单 #218).
async fn probe_model_efforts(check: &Check, conn: &Conn, id: &str, c: &mut SessionConfig, o: &mut Offers) {
    if o.models.len() <= 1 {
        return;
    }
    let initial = o.own.model.clone();
    let mut opt_by_model: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    for opt in c.model_options() {
        for ch in opt.choices() {
            if !ch.value.is_empty() {
                opt_by_model.entry(ch.value.clone()).or_insert_with(|| opt.id.clone());
            }
        }
    }
    let pcheck = check.within(Duration::from_secs(15));
    let mut switched = false;
    for i in 0..o.models.len() {
        let mid = o.models[i].id.clone();
        if mid.is_empty() || mid == initial || o.models[i].efforts.as_ref().is_some_and(|e| !e.is_empty()) {
            continue;
        }
        let Some(cfg_id) = opt_by_model.get(&mid).filter(|c| !c.is_empty()) else { continue };
        if pcheck.expired() {
            break;
        }
        let params = json!({"sessionId": id, "configId": cfg_id, "value": mid});
        let Some(res) = call_for(&pcheck, Duration::from_secs(2), conn, "session/set_config_option", params).await
        else {
            continue;
        };
        let now = SessionConfig::parse(&res);
        if serde_json::from_slice::<Value>(&res).is_err() || now.config_options.is_empty() {
            continue;
        }
        switched = true;
        c.config_options = now.config_options;
        c.add_efforts_for(o, &mid);
    }
    if switched
        && !initial.is_empty()
        && let Some(cfg_id) = opt_by_model.get(&initial).filter(|c| !c.is_empty())
        && !check.expired()
    {
        let params = json!({"sessionId": id, "configId": cfg_id, "value": initial});
        let _ = call_for(check, Duration::from_secs(2), conn, "session/set_config_option", params).await;
    }
}

/// `settled`: what the session offers once it says the same twice (工单
/// #129 返修). DSH answers session/new before its credentials store has
/// loaded when the session log's root is new, as a probe's always is: a
/// provider whose key is stored there lists no models yet. Nothing tells
/// when it has loaded, and a session with no turn is sent no
/// config_option_update, so it is asked again, setting the model it runs
/// to itself (an answer is every option as it now is), every wait, until
/// two answers name the same models.
async fn settled(
    check: &Check,
    conn: &Conn,
    id: &str,
    c: &mut SessionConfig,
    mut o: Offers,
    wait: Duration,
    reads: usize,
) -> Offers {
    let m = c.model_options().into_iter().find(|opt| !opt.current().is_empty()).or_else(|| c.option("model"));
    let Some(m) = m.filter(|m| !m.current().is_empty()) else { return o };
    let (config_id, current) = (m.id.clone(), m.current());
    for _ in 0..reads {
        if check.run(tokio::time::sleep(wait)).await.is_none() {
            return o;
        }
        let params = json!({"sessionId": id, "configId": config_id, "value": current});
        let Some(res) = call_within(check, conn, "session/set_config_option", params).await else { return o };
        let now = SessionConfig::parse(&res);
        if serde_json::from_slice::<Value>(&res).is_err() || now.config_options.is_empty() {
            return o;
        }
        c.config_options = now.config_options;
        let next = c.offers();
        if same_models(&next.models, &o.models) {
            return next;
        }
        o = next;
    }
    o
}

fn same_models(a: &[Model], b: &[Model]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.id == y.id)
}

/// Discover's part for DSH (known before any session): its presets as
/// modes, and its models before its first session here (工单 #166).
pub(crate) async fn discover_dsh(
    p: &Provider,
    check: &Check,
    bin: &str,
    pre: &[String],
    env: &[String],
    info: &mut crate::Info,
) {
    let mut cmd = vec![bin.to_string()];
    cmd.extend(p.args(bin, pre));
    let dump = dump_dsh(env, &cmd, check.deadline).await.ok();
    if let Some(d) = &dump
        && let Ok(Some(ps)) = parse_dsh_presets(d, Some(env))
    {
        info.modes = ps.modes;
        info.own.mode = ps.own;
    }
    let (o, at, why) = p.dsh_offers(check, bin, pre, env, dump.as_deref()).await;
    info.models_probe = why;
    if let Some(o) = o {
        info.some_efforts = o.models.iter().any(|m| m.efforts.as_ref().is_some_and(|e| !e.is_empty()));
        info.models = o.models;
        info.own.model = o.own.model;
        info.own.effort = o.own.effort;
        info.models_at = at;
    }
}

#[cfg(test)]
mod tests;
