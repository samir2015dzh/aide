//! `models.go`: Antigravity's model catalogs: what its sessions offered, by
//! scope (an isolated check's, a workspace's), dated, never written to disk,
//! and the reference context windows and prices of its models.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, SystemTime};

use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::session::Conn;
use super::{CODE_AUTH_REQUIRED, CallError, Provider, lock};
use crate::{Check, Decision, Gate, Model, ModelCatalog};

/// `modelCatalogTTL`.
pub(crate) const MODEL_CATALOG_TTL: Duration = Duration::from_secs(5 * 60);

/// `cachedCatalog`: one observation, under the context it was made in.
#[derive(Clone, Debug)]
pub(crate) struct CachedCatalog {
    pub context: String,
    pub value: ModelCatalog,
    pub known: bool,
    pub checked: SystemTime,
}

/// `modelHash`: the first 8 bytes of s's SHA-256, in hex.
pub(crate) fn model_hash(s: &str) -> String {
    Sha256::digest(s.as_bytes())[..8].iter().map(|b| format!("{b:02x}")).collect()
}

/// `modelContext`: what an observation stands for: the program file as it
/// is now and the folders it reads its account from (env: the process's
/// when empty). Never credentials or private caches; an account changed
/// outside Aide in the same folder cannot be told apart: these are dated
/// observations, never an account-validity claim, and never persisted.
pub(crate) fn model_context(bin: &str, env: &[String]) -> String {
    let own;
    let env = if env.is_empty() {
        own = std::env::vars().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>();
        &own
    } else {
        env
    };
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
    model_hash(&format!("{stamp}{}", serde_json::to_string(&values).unwrap_or_default()))
}

/// `catalogs` (and `modelsMu`): what Antigravity's sessions and checks
/// observed, by context and scope.
#[derive(Debug, Default)]
pub(crate) struct Catalogs(Mutex<HashMap<String, CachedCatalog>>);

impl Catalogs {
    pub fn lock(&self) -> MutexGuard<'_, HashMap<String, CachedCatalog>> {
        lock(&self.0)
    }

    /// `saveCatalog`: keeps c under key, as an update of what it updates.
    pub fn save(&self, key: &str, mut c: ModelCatalog) {
        let mut cats = self.lock();
        let id = format!("{key}:{}", c.scope);
        let mut known = c.state == "known";
        let now = SystemTime::now();
        if let Some(old) = cats.get(&id) {
            // An update replaces options/currentValue, never the initial default.
            if c.source == "acp_update" {
                c.default_model = old.value.default_model.clone();
            }
            // An update tells the levels of the session's model only (工单
            // #197): those known before stay.
            for m in c.models.iter_mut() {
                if m.efforts.as_ref().is_none_or(Vec::is_empty)
                    && let Some(k) = old.value.models.iter().find(|x| x.id == m.id)
                {
                    m.efforts = k.efforts.clone();
                }
            }
            // Failed refreshes retain the last observation, explicitly expired.
            if c.state != "known" && old.known {
                c.models = old.value.models.clone();
                c.default_model = old.value.default_model.clone();
                c.current_model = old.value.current_model.clone();
                c.observed_at = old.value.observed_at;
                c.expires_at = Some(now);
                c.source = old.value.source.clone();
                known = true;
            }
        }
        cats.insert(id.clone(), CachedCatalog { context: key.to_string(), value: c, known, checked: now });
        // A bounded, process-local cache; no private account identifiers
        // or paths are returned to clients. The oldest observation goes.
        if cats.len() > 32 {
            let at = |k: &String| cats[k].value.observed_at.unwrap_or(SystemTime::UNIX_EPOCH);
            let mut oldest = id;
            for k in cats.keys() {
                if at(k) < at(&oldest) {
                    oldest = k.clone();
                }
            }
            cats.remove(&oldest);
        }
    }

    /// `observeModels`: what data (a session's answer or its configuration
    /// update) offers, kept under key and scope.
    pub fn observe(&self, key: &str, scope: &str, source: &str, data: &[u8], initial: bool) {
        let (models, current, state) = model_options(data);
        let now = SystemTime::now();
        let mut c = ModelCatalog {
            scope: scope.into(),
            source: source.into(),
            state: state.into(),
            models,
            current_model: current.clone(),
            observed_at: Some(now),
            expires_at: Some(now + MODEL_CATALOG_TTL),
            ..Default::default()
        };
        if initial {
            c.default_model = current;
        } else {
            c.source = "acp_update".into();
        }
        self.save(key, c);
    }
}

impl Provider {
    /// `ModelCatalogs`: what is known of Antigravity's models, from memory
    /// alone (it starts nothing), the account in use's (工单 #191): its
    /// workspaces' observations apart, defaults included.
    pub(crate) fn catalogs(&self) -> Vec<ModelCatalog> {
        if self.agent.name != "antigravity" {
            return Vec::new();
        }
        let key = model_context(&self.find_binary(), &self.probe_env());
        let mut out: Vec<ModelCatalog> =
            self.catalogs.lock().values().filter(|c| c.context == key).map(|c| c.value.clone()).collect();
        if out.is_empty() {
            out.push(ModelCatalog { scope: "isolated".into(), state: "unknown".into(), ..Default::default() });
        }
        out.sort_by(|a, b| a.scope.cmp(&b.scope));
        out
    }

    /// `discoverModels`: its models, by the public initialize and the
    /// (advertised, currently unstable) session/options methods only.
    /// NEVER session/new or a prompt: a session would stay in the agent's
    /// own records. It starts the agent on purpose (工单 #112) past its
    /// catalog's TTL, else only when there is no catalog yet; what it found
    /// stands meanwhile.
    pub(crate) async fn discover_models(&self, check: &Check, bin: &str, pre: &[String], env: &[String]) {
        let key = model_context(bin, env);
        let old = self.catalogs.lock().get(&format!("{key}:isolated")).map(|c| c.checked);
        if let Some(checked) = old
            && (!check.on_purpose || checked.elapsed().unwrap_or_default() < MODEL_CATALOG_TTL)
        {
            return;
        }
        let (state, source) = match self.ask_models(check, &key, bin, pre, env).await {
            None => return,
            Some(s) => s,
        };
        let now = SystemTime::now();
        self.catalogs.save(
            &key,
            ModelCatalog {
                scope: "isolated".into(),
                source: source.into(),
                state: state.into(),
                observed_at: Some(now),
                expires_at: Some(now + MODEL_CATALOG_TTL),
                ..Default::default()
            },
        );
    }

    /// discover_models' ask: None when it observed the models; else the
    /// state to keep and the source it failed at. Never the server's own
    /// errors or stderr (they may carry credentials).
    async fn ask_models(
        &self,
        check: &Check,
        key: &str,
        bin: &str,
        pre: &[String],
        env: &[String],
    ) -> Option<(&'static str, &'static str)> {
        let failed = Some(("error", "acp_initialize"));
        let Ok(dir) = tempfile::Builder::new().prefix("aide-acp-models-").tempdir() else { return failed };
        let cwd = dir.path().to_string_lossy().into_owned();
        let Ok(proc) = crate::Proc::start(bin, &self.args(bin, pre), &cwd, Some(env)) else { return failed };
        let _stop = super::session::StopOnDrop(Some(proc.clone()));
        let gate = Gate::new(|_| Decision::deny("model discovery only"));
        let (conn, mut events) = Conn::open(self.agent.name.clone(), proc.clone(), Some(gate));
        tokio::spawn(async move { while events.recv().await.is_some() {} });
        let r = self.ask_models_on(check, &conn, key, &cwd).await;
        proc.stop(Duration::from_secs(1)).await;
        r
    }

    async fn ask_models_on(
        &self,
        check: &Check,
        conn: &Conn,
        key: &str,
        cwd: &str,
    ) -> Option<(&'static str, &'static str)> {
        let params = json!({"protocolVersion": 1,
            "clientInfo": {"name": self.client_name(), "version": "0.1.0"}, "clientCapabilities": {}});
        let why = |r: Option<Result<Vec<u8>, CallError>>, source| match r {
            None => Some(("timeout", source)),
            Some(Err(CallError::Rpc(e))) if e.code == CODE_AUTH_REQUIRED => Some(("auth_required", source)),
            _ => Some(("error", source)),
        };
        let res = match check.run(conn.call("initialize", params)).await {
            Some(Ok(r)) => r,
            r => return why(r, "acp_initialize"),
        };
        #[derive(Deserialize, Default)]
        #[serde(default, rename_all = "camelCase")]
        struct Init {
            #[serde(deserialize_with = "super::nul")]
            protocol_version: i64,
            agent_capabilities: Caps,
        }
        #[derive(Deserialize, Default)]
        #[serde(default, rename_all = "camelCase")]
        struct Caps {
            session_capabilities: SessionCaps,
        }
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct SessionCaps {
            options: Option<Box<RawValue>>,
        }
        let init = match serde_json::from_slice::<Init>(&res) {
            Ok(i) if i.protocol_version == 1 => i,
            _ => return Some(("error", "acp_initialize")),
        };
        let capability = match init.agent_capabilities.session_capabilities.options {
            None => None,
            Some(raw) => match serde_json::from_str::<Option<HashMap<String, Value>>>(raw.get()) {
                Ok(c) => c,
                Err(_) => return Some(("error", "acp_initialize")),
            },
        };
        if capability.is_none() {
            return Some(("session_required", "acp_initialize"));
        }
        let res = match check.run(conn.call("session/options", json!({"cwd": cwd}))).await {
            Some(Ok(r)) => r,
            r => return why(r, "acp_options"),
        };
        self.catalogs.observe(key, "isolated", "acp_options", &res, true);
        None
    }

    /// `SetClientName`: what Aide calls itself to the agent from its next
    /// process on ("" Aide's own name): one of CLIENT_NAMES[agent]. The
    /// models it found as the other name are forgotten, so the next check
    /// asks again.
    pub fn set_client_name(&self, name: &str) -> Result<(), crate::Error> {
        if !name.is_empty() && !client_names(&self.agent.name).contains(&name) {
            return Err(crate::Error::new(format!(
                "{} takes no client name {}",
                self.agent.name,
                super::go_quote(name)
            )));
        }
        let want = if name.is_empty() { super::AIDE_CLIENT_NAME } else { name };
        if self.client_name() == want {
            return Ok(());
        }
        *lock(&self.client) = name.to_string();
        self.catalogs.lock().clear();
        *lock(&self.greeted) = Default::default();
        Ok(())
    }

    /// `clientName`: what Aide calls itself to the agent: "aide", or the
    /// name the owner set (set_client_name).
    pub(crate) fn client_name(&self) -> String {
        let c = lock(&self.client);
        if c.is_empty() { super::AIDE_CLIENT_NAME.to_string() } else { c.clone() }
    }
}

/// `ClientNames`: the other names the owner may have Aide give an agent,
/// by agent (工单 #187): Antigravity's server offers its models other than
/// Gemini only to the clients it lists by name, T3 Code's among them; the
/// owner may have Aide connect to it as T3 Code, as T3 Code itself does.
pub fn client_names(agent: &str) -> &'static [&'static str] {
    match agent {
        "antigravity" => &["t3-code"],
        _ => &[],
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ModelChoice {
    #[serde(deserialize_with = "super::nul")]
    value: String,
    #[serde(deserialize_with = "super::nul")]
    name: String,
    #[serde(deserialize_with = "super::nul")]
    options: Vec<ModelChoice>,
}

/// `modelOptions`: the models a session's configuration (configOptions)
/// offers, its current one, and what is known: "known", "unknown" (it
/// offers no model option) or "error".
pub(crate) fn model_options(data: &[u8]) -> (Vec<Model>, String, &'static str) {
    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "camelCase")]
    struct R {
        #[serde(deserialize_with = "super::nul")]
        config_options: Vec<Opt>,
    }
    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "camelCase")]
    struct Opt {
        #[serde(deserialize_with = "super::nul")]
        id: String,
        #[serde(deserialize_with = "super::nul")]
        category: String,
        #[serde(rename = "type", deserialize_with = "super::nul")]
        kind: String,
        #[serde(deserialize_with = "present")]
        current_value: Option<Box<RawValue>>,
        #[serde(deserialize_with = "present")]
        options: Option<Box<RawValue>>,
    }
    /// A field there, null too (Go's json.RawMessage); None when absent.
    fn present<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Box<RawValue>>, D::Error> {
        Box::<RawValue>::deserialize(d).map(Some)
    }
    let Ok(r) = serde_json::from_slice::<R>(data) else { return (Vec::new(), String::new(), "error") };
    for o in r.config_options {
        if o.category != "model" && o.id != "model" {
            continue;
        }
        if o.kind != "select" {
            return (Vec::new(), String::new(), "error");
        }
        // Go's json.Unmarshal of a RawMessage absent (nil) fails, of null
        // leaves the value as it was.
        let current = match o.current_value.as_deref().map(|v| serde_json::from_str::<Option<String>>(v.get())) {
            Some(Ok(c)) => c.unwrap_or_default(),
            _ => return (Vec::new(), String::new(), "error"),
        };
        let choices = match o.options.as_deref() {
            Some(v) if v.get().trim() != "null" => match serde_json::from_str::<Vec<ModelChoice>>(v.get()) {
                Ok(c) => c,
                Err(_) => return (Vec::new(), String::new(), "error"),
            },
            _ => return (Vec::new(), String::new(), "error"),
        };
        let mut models: Vec<Model> = Vec::new();
        fn walk(choices: &[ModelChoice], group: &str, models: &mut Vec<Model>) {
            for c in choices {
                if !c.value.is_empty() && !models.iter().any(|m| m.id == c.value) {
                    models.push(Model {
                        id: c.value.clone(),
                        name: super::antigravity::model_label(&c.value, group, &c.name),
                        source: group.to_string(),
                        ..Default::default()
                    });
                }
                let next = if c.value.is_empty() && !c.name.is_empty() { c.name.as_str() } else { group };
                walk(&c.options, next, models);
            }
        }
        walk(&choices, "", &mut models);
        add_levels(&mut models, &current, data);
        for m in models.iter_mut() {
            enrich_antigravity_model(m);
        }
        return (models, current, "known");
    }
    (Vec::new(), String::new(), "unknown")
}

/// `EnrichAntigravityModel`: sets its context window and reference
/// per-million token USD costs where they are unset (工单 #208 / #214,
/// adapted from agy-powertools' reference table).
pub fn enrich_antigravity_model(m: &mut Model) {
    let (ctx, input, output) = antigravity_model_ref(&m.id);
    if m.context_window == 0 && ctx > 0 {
        m.context_window = ctx;
    }
    if m.input_cost_per_million == 0.0 && input > 0.0 {
        m.input_cost_per_million = input;
    }
    if m.output_cost_per_million == 0.0 && output > 0.0 {
        m.output_cost_per_million = output;
    }
}

/// `antigravityModelRef`: a model's context window and reference prices.
fn antigravity_model_ref(id: &str) -> (u32, f64, f64) {
    let (_, base) = super::config::model_parts(&id.trim().to_lowercase());
    let base = base.strip_suffix("-thinking").unwrap_or(&base).to_string();
    let lookup = match level_of(&base) {
        Some((family, _)) => family,
        None => base,
    };
    const GEMINI_1M: u32 = 1_048_576;
    const CLAUDE_200K: u32 = 200_000;
    match lookup.as_str() {
        "gemini-4-carbon" | "gemini-4-argon" => (GEMINI_1M, 2.0, 10.0),
        "gemini-4-neon" => (GEMINI_1M, 3.0, 15.0),
        "gemini-4-hydrogen" => (GEMINI_1M, 1.5, 7.5),
        "gemini-3.5-flash" => (GEMINI_1M, 1.5, 9.0),
        "gemini-3.1-pro" | "gemini-3.1-pro-preview" | "gemini-3-pro" | "gemini-3-pro-preview" => (GEMINI_1M, 2.0, 12.0),
        "gemini-3-flash" | "gemini-3-flash-preview" => (GEMINI_1M, 0.5, 3.0),
        "gemini-2.5-pro" => (GEMINI_1M, 1.25, 10.0),
        "gemini-2.5-flash" => (GEMINI_1M, 0.3, 2.5),
        "claude-opus-5-5" => (CLAUDE_200K, 4.0, 20.0),
        "claude-sonnet-5-5" => (CLAUDE_200K, 2.0, 10.0),
        "claude-opus-4-5" | "claude-opus-4-6" => (CLAUDE_200K, 5.0, 25.0),
        "claude-sonnet-4-5" | "claude-sonnet-4-6" => (CLAUDE_200K, 3.0, 15.0),
        "claude-haiku-4-5" => (CLAUDE_200K, 1.0, 5.0),
        l if l.starts_with("gemini") => (GEMINI_1M, 0.0, 0.0),
        l if l.starts_with("claude") => (CLAUDE_200K, 0.0, 0.0),
        _ => (0, 0.0, 0.0),
    }
}

/// `thinkingLevels`: the levels a model family may be split into, in the
/// order Antigravity's server lists them (config_options._LEVEL_ORDER):
/// least thinking first.
const THINKING_LEVELS: [&str; 7] = ["minimal", "low", "medium", "high", "xhigh", "extra_high", "max"];

/// `legacyLevels`: the concrete ids whose spelling does not say their
/// level, as Antigravity's server maps them
/// (model_selection._CCPA_LEGACY_VARIANTS): id to family and level.
const LEGACY_LEVELS: [(&str, &str, &str); 5] = [
    ("gemini-3.5-flash-extra-low", "gemini-3.5-flash", "low"),
    ("gemini-3.5-flash-low", "gemini-3.5-flash", "medium"),
    ("gemini-3-flash-agent", "gemini-3.5-flash", "high"),
    ("gemini-3.1-pro-low", "gemini-3.1-pro", "low"),
    ("gemini-pro-agent", "gemini-3.1-pro", "high"),
];

/// `levelOf`: a concrete model id's family and thinking level
/// ("gemini-4-carbon-high": "gemini-4-carbon", "high"), as Antigravity's
/// server reads it; None when the id names none.
fn level_of(id: &str) -> Option<(String, String)> {
    if let Some((_, f, l)) = LEGACY_LEVELS.iter().find(|(x, _, _)| *x == id) {
        return Some((f.to_string(), l.to_string()));
    }
    let trimmed = id.strip_suffix("-effort").unwrap_or(id);
    let i = trimmed.rfind('-').filter(|i| *i > 0)?;
    let (family, level) = (&id[..i], &trimmed[i + 1..]);
    THINKING_LEVELS.contains(&level).then(|| (family.to_string(), level.to_string()))
}

/// `addLevels`: each model's reasoning efforts (工单 #197). Antigravity
/// offers a family of thinking-level variants as one model plus a
/// thought_level option, that option for the session's current model only;
/// the same answer's superseded models field lists every concrete variant,
/// from which its server groups them: a family's levels are those of its
/// variants listed, when there are two or more. The current model's option,
/// where there is one, is the agent's own word and stands.
fn add_levels(models: &mut [Model], current: &str, data: &[u8]) {
    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "camelCase")]
    struct R {
        #[serde(deserialize_with = "super::nul")]
        config_options: Vec<Opt>,
        models: Option<Available>,
    }
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct Opt {
        #[serde(deserialize_with = "super::nul")]
        id: String,
        #[serde(deserialize_with = "super::nul")]
        category: String,
        #[serde(deserialize_with = "super::nul")]
        options: Vec<ModelChoice>,
    }
    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "camelCase")]
    struct Available {
        #[serde(deserialize_with = "super::nul")]
        available_models: Vec<Listed>,
    }
    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "camelCase")]
    struct Listed {
        #[serde(deserialize_with = "super::nul")]
        model_id: String,
    }
    let Ok(r) = serde_json::from_slice::<R>(data) else { return };
    let mut offered = std::collections::HashSet::new();
    let mut levels: HashMap<String, Vec<String>> = HashMap::new();
    if let Some(a) = &r.models {
        for m in &a.available_models {
            offered.insert(m.model_id.clone());
        }
        for m in &a.available_models {
            if let Some((f, l)) = level_of(&m.model_id) {
                let ls = levels.entry(f).or_default();
                if !ls.contains(&l) {
                    ls.push(l);
                }
            }
        }
    }
    let mut own = Vec::new();
    for o in &r.config_options {
        if o.category == "thought_level" || o.id == "thinking_level" {
            own.extend(o.options.iter().filter(|c| !c.value.is_empty()).map(|c| c.value.clone()));
        }
    }
    let rank = |l: &String| THINKING_LEVELS.iter().position(|x| x == l).map_or(-1, |i| i as i64);
    for m in models.iter_mut() {
        let ls = levels.get(&m.id);
        if m.id == current && !own.is_empty() {
            m.efforts = Some(own.clone());
        } else if let Some(ls) = ls
            && ls.len() >= 2
            && !offered.contains(&m.id)
        {
            // One variant is no choice; a family named as a model is
            // ambiguous.
            let mut ls = ls.clone();
            ls.sort_by_key(rank);
            m.efforts = Some(ls);
        }
    }
}

/// `paramsForOptions`: a config_option_update's options as a session's
/// configuration ({"configOptions": options}).
pub(crate) fn params_for_options(options: &RawValue) -> Vec<u8> {
    format!("{{\"configOptions\":{}}}", options.get()).into_bytes()
}

#[cfg(all(test, unix))] // its agents are shell scripts, reached by links
mod tests;
