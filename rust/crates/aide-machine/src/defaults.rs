//! `defaults.go`: a coding agent's defaults on this machine are what its
//! sessions run with when the client starting one names no model: a setting
//! from the owner's devices (AdminCommand.set_agent_defaults). They are
//! passed per session; the agent's own configuration is never changed.
//!
//! An ACP agent tells what it offers (models, their reasoning efforts,
//! modes) and runs with only in a session: the last new one on this machine
//! says it for the next ones, and for picking defaults (agent_offers/).
//!

use std::collections::BTreeMap;
use std::sync::LazyLock;
use std::time::SystemTime;

use aide_cli::json::Json;
use aide_identity::pb::{AgentDefaults, AgentSpeed};
use aide_proto::aide::machine::v1::{AgentMode, AgentModel, AgentModelCatalog, AgentStatus};
use aide_provider::{Info, Mode, Model, Offers, Provider, Settings, claude};
use buffa::EnumValue;
use connectrpc::ErrorCode;

use crate::machine::{Core, Machine};
use crate::store::Project;
use crate::{Error, Result, cerr, go_json, go_text, go_time_json, parse_go_time, plain};

pub(crate) const K_AGENT_DEFAULTS: &str = "agent_defaults/";
pub(crate) const K_AGENT_OFFERS: &str = "agent_offers/";
/// `offersFormat`: how what an agent offered is kept: 4 re-normalizes
/// router model names with tag-preserving SplitRoute.
pub(crate) const OFFERS_FORMAT: i64 = 4;

// ACP agents' model ids can be JSON (DSH's ["provider","model"]).
static MODEL_RE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r#"^[A-Za-z0-9._:/\[\]",-]{0,200}$"#).unwrap());
static EFFORT_RE: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new("^[a-z0-9_-]{0,32}$").unwrap());
static MODE_RE: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new("^[A-Za-z0-9._:/-]{0,64}$").unwrap());

/// `dshAgent`: DSH's name among the coding agents: its modes are its
/// permission presets, which a project can set for its DSH sessions.
pub(crate) const DSH_AGENT: &str = "deepseek";

/// `keptOffers`: what an agent offered as kept (agent_offers/): format 0 is
/// an earlier Aide's.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct KeptOffers {
    pub(crate) offers: Offers,
    pub(crate) format: i64,
    /// When the session offered them; None: Go's zero time.
    pub(crate) at: Option<SystemTime>,
}

pub(crate) fn model_json(m: &Model) -> Json {
    let mut o = aide_cli::obj! {
        "ID" => m.id.as_str(),
        "Name" => m.name.as_str(),
        "Efforts" => m.efforts.clone().map(Json::from),
    };
    if !m.resolved.is_empty() {
        o.push("Resolved", m.resolved.as_str());
    }
    if !m.source.is_empty() {
        o.push("Source", m.source.as_str());
    }
    if m.context_window != 0 {
        o.push("ContextWindow", m.context_window);
    }
    if m.input_cost_per_million != 0.0 {
        o.push("InputCostPerMillion", m.input_cost_per_million);
    }
    if m.output_cost_per_million != 0.0 {
        o.push("OutputCostPerMillion", m.output_cost_per_million);
    }
    o
}

pub(crate) fn settings_json(s: &Settings) -> Json {
    aide_cli::obj! {
        "Model" => s.model.as_str(),
        "Effort" => s.effort.as_str(),
        "Speed" => s.speed.to_i32() as i64,
        "Mode" => s.mode.as_str(),
    }
}

impl KeptOffers {
    /// Go's `json.Marshal(keptOffers{…})`.
    pub(crate) fn to_json(&self) -> String {
        let o = &self.offers;
        let list = |v: Vec<Json>| if v.is_empty() { Json::Null } else { Json::Arr(v) };
        let mut j = aide_cli::obj! {
            "Models" => list(o.models.iter().map(model_json).collect()),
            "Modes" => list(o.modes.iter().map(|m| aide_cli::obj!{"ID" => m.id.as_str(), "Name" => m.name.as_str()}).collect()),
            "Own" => settings_json(&o.own),
        };
        if self.format != 0 {
            j.push("Format", self.format);
        }
        if let Some(at) = self.at {
            j.push("At", go_time_json(at));
        }
        go_json(&j)
    }

    /// Go's `json.Unmarshal` into a keptOffers (names matched case aside,
    /// as Go matches them).
    pub(crate) fn from_json(b: &[u8]) -> Option<KeptOffers> {
        let v: serde_json::Value = serde_json::from_slice(b).ok()?;
        let o = v.as_object()?;
        let get = |obj: &serde_json::Map<String, serde_json::Value>, k: &str| -> Option<serde_json::Value> {
            obj.get(k).or_else(|| obj.iter().find(|(x, _)| x.eq_ignore_ascii_case(k)).map(|(_, v)| v)).cloned()
        };
        let s = |obj: &serde_json::Map<String, serde_json::Value>, k: &str| -> String {
            get(obj, k).and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default()
        };
        let num = |obj: &serde_json::Map<String, serde_json::Value>, k: &str| -> f64 {
            get(obj, k).and_then(|v| v.as_f64()).unwrap_or(0.0)
        };
        let mut k = KeptOffers::default();
        if let Some(serde_json::Value::Array(ms)) = get(o, "Models") {
            for m in ms {
                let m = m.as_object()?;
                let efforts = match get(m, "Efforts") {
                    Some(serde_json::Value::Array(es)) => {
                        Some(es.iter().filter_map(|e| e.as_str().map(str::to_string)).collect())
                    }
                    _ => None,
                };
                k.offers.models.push(Model {
                    id: s(m, "ID"),
                    name: s(m, "Name"),
                    efforts,
                    resolved: s(m, "Resolved"),
                    source: s(m, "Source"),
                    context_window: num(m, "ContextWindow") as u32,
                    input_cost_per_million: num(m, "InputCostPerMillion"),
                    output_cost_per_million: num(m, "OutputCostPerMillion"),
                });
            }
        }
        if let Some(serde_json::Value::Array(ms)) = get(o, "Modes") {
            for m in ms {
                let m = m.as_object()?;
                k.offers.modes.push(Mode { id: s(m, "ID"), name: s(m, "Name") });
            }
        }
        if let Some(serde_json::Value::Object(own)) = get(o, "Own") {
            k.offers.own = Settings {
                model: s(&own, "Model"),
                effort: s(&own, "Effort"),
                speed: EnumValue::from(num(&own, "Speed") as i32),
                mode: s(&own, "Mode"),
            };
        }
        k.format = num(o, "Format") as i64;
        k.at = match get(o, "At") {
            Some(serde_json::Value::String(t)) => {
                let at = parse_go_time(&t)?;
                (at != crate::store::go_zero_time()).then_some(at)
            }
            _ => None,
        };
        Some(k)
    }
}

/// `bySource`: models counted by the providers they are of (no IDs, no
/// secrets), as slog writes a map.
pub(crate) fn by_source(ms: &[Model]) -> String {
    let mut sources: BTreeMap<String, i64> = BTreeMap::new();
    for m in ms {
        let src = if m.source.is_empty() { "-" } else { &m.source };
        for s in src.split(" · ") {
            *sources.entry(s.to_string()).or_default() += 1;
        }
    }
    let parts: Vec<String> = sources.iter().map(|(k, v)| format!("{k}:{v}")).collect();
    format!("map[{}]", parts.join(" "))
}

impl Machine {
    /// `loadDefaults`.
    pub(crate) fn load_defaults(&self) {
        let mut c = self.mu.lock().unwrap();
        for a in self.providers().keys() {
            let mut d = AgentDefaults::default();
            if let Ok(true) = self.st.get_proto(&format!("{K_AGENT_DEFAULTS}{a}"), &mut d) {
                c.defaults.insert(a.clone(), d);
            }
            if let Ok(Some(b)) = self.st.get(&format!("{K_AGENT_OFFERS}{a}"))
                && let Some(mut o) = KeptOffers::from_json(&b)
            {
                // Kept by an earlier Aide (its models by line, "name (group)"): listed as now, not as then (工单 #117).
                if o.format < OFFERS_FORMAT {
                    let own = o.offers.own.model.clone();
                    o.offers.models = aide_provider::acp::normalize_models(&o.offers.models, &own);
                }
                c.offers.insert(a.clone(), o.offers);
                c.offers_at.insert(a.clone(), o.at);
            }
        }
    }

    /// `offered`: keeps what a new session of an ACP agent offered. Its
    /// agent tells the reasoning efforts of the model a session runs only:
    /// those it told of the others before are kept.
    pub(crate) fn offered(&self, agent: &str, mut o: Offers) {
        if self.provider(agent).is_some_and(|p| p.scoped_models()) {
            return; // its sessions' choices stay theirs (its model catalogs)
        }
        // What it offered, by where from (no IDs, no secrets): which providers an
        // agent's sessions offer models of shows in the machine's log (工单 #98
        // 补充: one missing is the agent's, not Aide's).
        self.info(
            "agent offers models",
            &[("agent", agent.into()), ("models", o.models.len().to_string()), ("by_source", by_source(&o.models))],
        );
        let at = SystemTime::now();
        {
            let mut c = self.mu.lock().unwrap();
            for m in o.models.iter_mut() {
                if m.efforts.is_none()
                    && let Some(x) = c.offers.get(agent).and_then(|p| p.models.iter().find(|x| x.id == m.id))
                {
                    m.efforts = x.efforts.clone();
                }
                if m.efforts.is_none()
                    && let Some(x) = c.infos.get(agent).and_then(|i| i.models.iter().find(|x| x.id == m.id))
                {
                    m.efforts = x.efforts.clone();
                }
            }
            c.offers.insert(agent.into(), o.clone());
            c.offers_at.insert(agent.into(), Some(at));
            if let Some(mut i) = c.infos.get(agent).cloned() {
                // its models and modes are what it offered before
                i.models.clear();
                i.modes.clear();
                i.own = Settings::default();
                i.models_at = None;
                let i = with_offers(&c, agent, i);
                c.infos.insert(agent.into(), i);
            }
        }
        let kept = KeptOffers { offers: o, format: OFFERS_FORMAT, at: Some(at) };
        if let Err(e) = self.st.set(&format!("{K_AGENT_OFFERS}{agent}"), kept.to_json().as_bytes()) {
            self.warn("storing what an agent offers", &[("agent", agent.into()), ("err", go_text(&e))]);
        }
    }

    /// `offeredEfforts`: keeps the reasoning efforts a session told of the
    /// model it was switched to while it ran (工单 #296), with what the
    /// agent offered before: the apps then offer them for that model.
    pub(crate) fn offered_efforts(&self, agent: &str, model: &str, efforts: Option<Vec<String>>) {
        let mut o = self.mu.lock().unwrap().offers.get(agent).cloned().unwrap_or_default();
        let Some(k) = o.models.iter().position(|x| x.id == model) else { return };
        let Some(efforts) = efforts else { return };
        if o.models[k].efforts.as_deref() == Some(efforts.as_slice())
            || o.models[k].efforts.is_none() && efforts.is_empty()
        {
            return;
        }
        o.models[k].efforts = Some(efforts);
        self.offered(agent, o);
    }

    /// `checkedOffers`: logs what a check found of the models an agent
    /// offers before a session (DSH's probe, 工单 #166), once per probe.
    /// mu is held (c).
    pub(crate) fn checked_offers(&self, c: &mut Core, agent: &str, i: &Info) {
        if !self.provider(agent).is_some_and(|p| dsh_presets(&*p)) || !i.available {
            return;
        }
        if !i.models_probe.is_empty() && i.models_at.is_none() {
            if c.probe_failed.get(agent) != Some(&i.models_probe) {
                c.probe_failed.insert(agent.into(), i.models_probe.clone());
                self.warn(
                    "agent offered no models before a session",
                    &[("agent", agent.into()), ("failed_at", i.models_probe.clone())],
                );
            }
            return;
        }
        if let Some(at) = i.models_at {
            c.probe_failed.remove(agent);
            if c.probe_logged.get(agent).copied().flatten() == Some(at) {
                return;
            }
            c.probe_logged.insert(agent.into(), Some(at));
            self.info(
                "agent offers models before a session",
                &[("agent", agent.into()), ("models", i.models.len().to_string()), ("by_source", by_source(&i.models))],
            );
        }
    }

    /// `setAgentDefaults`.
    pub(crate) fn set_agent_defaults(&self, d: &AgentDefaults) -> Result<()> {
        if d.speed.as_known().is_none() {
            return Err(plain("unknown speed"));
        }
        let (known, modes) = {
            let c = self.mu.lock().unwrap();
            (self.provider(&d.agent).is_some(), c.infos.get(&d.agent).map(|i| i.modes.clone()).unwrap_or_default())
        };
        if !known {
            return Err(plain("no such coding agent"));
        } else if !MODEL_RE.is_match(&d.model) {
            return Err(plain("not a model name"));
        } else if !EFFORT_RE.is_match(&d.effort) {
            return Err(plain("not a reasoning effort"));
        } else if d.speed != AgentSpeed::AGENT_SPEED_UNSPECIFIED && d.agent != "codex" {
            return Err(plain("only Codex has a speed"));
        } else if !MODE_RE.is_match(&d.mode) {
            return Err(plain("not a mode"));
        } else if !d.mode.is_empty() && !modes.iter().any(|m| m.id == d.mode) {
            return Err(plain("the agent offers no such mode here"));
        }
        if !d.project.is_empty() {
            let q = aide_base::goquote::quote(&d.project);
            match self.st.project(&d.project)? {
                None => return Err(plain(format!("no project {q} here"))),
                Some(p) if !p.allows_agent(&d.agent) => {
                    return Err(plain(format!(
                        "project {q} is not set up for {}: its default must be one of its workspaces",
                        d.agent
                    )));
                }
                Some(_) => {}
            }
        }
        let d = AgentDefaults {
            agent: d.agent.clone(),
            model: d.model.clone(),
            effort: d.effort.clone(),
            speed: d.speed,
            mode: d.mode.clone(),
            project: d.project.clone(),
            ..Default::default()
        };
        // Kept and held in one go: another write between the two would leave one kept that is not held (工单 #239 R-L05).
        let _g = self.defaults_mu.lock().unwrap();
        self.st.set_proto(&format!("{K_AGENT_DEFAULTS}{}", d.agent), &d)?;
        self.mu.lock().unwrap().defaults.insert(d.agent.clone(), d);
        Ok(())
    }

    /// `agentDefaults`: what agent's sessions run with when the client
    /// names no model.
    pub(crate) fn agent_defaults(&self, agent: &str) -> Settings {
        let c = self.mu.lock().unwrap();
        let d = c.defaults.get(agent).cloned().unwrap_or_default();
        Settings { model: d.model, effort: d.effort, speed: d.speed, mode: d.mode }
    }

    /// Writes changed defaults, as each of the project moves below does
    /// once mu is let go.
    fn store_defaults(&self, changed: Vec<AgentDefaults>, what: &str) {
        for d in changed {
            if let Err(e) = self.st.set_proto(&format!("{K_AGENT_DEFAULTS}{}", d.agent), &d) {
                self.warn(what, &[("agent", d.agent.clone()), ("err", go_text(&e))]);
            }
        }
    }

    /// `adoptDefaultProject`: makes project the default workspace of each
    /// agent it is for (every coding agent here, for agents empty) that has
    /// none.
    pub(crate) fn adopt_default_project(&self, project: &str, agents: &[String]) {
        let agents: Vec<String> =
            if agents.is_empty() { self.providers().keys().cloned().collect() } else { agents.to_vec() };
        let _g = self.defaults_mu.lock().unwrap(); // with set_agent_defaults (工单 #239 R-L05)
        let mut changed = Vec::new();
        {
            let mut c = self.mu.lock().unwrap();
            for a in &agents {
                let d = c.defaults.get(a);
                if d.is_some_and(|d| !d.project.is_empty()) || self.provider(a).is_none() {
                    continue;
                }
                let mut n = d.cloned().unwrap_or_else(|| AgentDefaults { agent: a.clone(), ..Default::default() });
                n.project = project.into();
                c.defaults.insert(a.clone(), n.clone());
                changed.push(n);
            }
        }
        self.store_defaults(changed, "setting a default workspace");
    }

    /// `forgetDefaultProject`: clears project as every agent's default
    /// workspace, once it is removed.
    pub(crate) fn forget_default_project(&self, project: &str) {
        self.move_default_project(project, "");
    }

    /// `moveDefaultProject`: makes project to the default workspace of
    /// every agent whose default is project from ("": none), as from is
    /// merged into to (工单 #297) or removed.
    pub(crate) fn move_default_project(&self, from: &str, to: &str) {
        let _g = self.defaults_mu.lock().unwrap();
        let mut changed = Vec::new();
        {
            let mut c = self.mu.lock().unwrap();
            for d in c.defaults.values_mut() {
                if d.project == from {
                    d.project = to.into();
                    changed.push(d.clone());
                }
            }
        }
        self.store_defaults(changed, "moving or clearing a project as a default");
    }

    /// `pruneDefaultProject`: clears project as the default workspace of
    /// any agent no longer allowed to use it after AddProject narrows the
    /// project's agent list.
    pub(crate) fn prune_default_project(&self, project: &str, agents: &[String]) {
        if agents.is_empty() {
            return;
        }
        let _g = self.defaults_mu.lock().unwrap();
        let mut changed = Vec::new();
        {
            let mut c = self.mu.lock().unwrap();
            for (a, d) in c.defaults.iter_mut() {
                if d.project == project && !agents.contains(a) {
                    d.project.clear();
                    changed.push(d.clone());
                }
            }
        }
        self.store_defaults(changed, "clearing a narrowed project as a default");
    }

    /// `defaultProject`: the project agent's sessions start in when the
    /// client names none (工单 #230); "" for none.
    pub(crate) fn default_project(&self, agent: &str) -> String {
        self.mu.lock().unwrap().defaults.get(agent).map(|d| d.project.clone()).unwrap_or_default()
    }

    /// `agentModels`: fills in what a's status says of models: the ones it
    /// offers, this machine's defaults and the agent's own configuration.
    /// mu is held (c).
    pub(crate) fn agent_models(&self, c: &Core, a: &mut AgentStatus, i: &Info) {
        for m in &i.models {
            a.models.push(self.enrich_agent_model(agent_model(m)));
        }
        if let Some(d) = c.defaults.get(&a.name) {
            a.defaults = buffa::MessageField::some(d.clone());
        }
        for m in &i.modes {
            a.modes.push(AgentMode { id: m.id.clone(), name: m.name.clone(), ..Default::default() });
        }
        if !i.own.is_empty() {
            a.own = buffa::MessageField::some(AgentDefaults {
                agent: a.name.clone(),
                model: i.own.model.clone(),
                effort: i.own.effort.clone(),
                speed: i.own.speed,
                mode: i.own.mode.clone(),
                ..Default::default()
            });
        }
        if let Some(p) = self.provider(&a.name) {
            for cat in p.model_catalogs() {
                let mut v = AgentModelCatalog {
                    scope: cat.scope.clone(),
                    source: cat.source.clone(),
                    state: cat.state.clone(),
                    default_model: cat.default_model.clone(),
                    current_model: cat.current_model.clone(),
                    ..Default::default()
                };
                if let Some(obs) = cat.observed_at {
                    v.observed_at_unix_ms = unix_ms(obs);
                    v.expires_at_unix_ms = cat.expires_at.map(unix_ms).unwrap_or(GO_ZERO_UNIX_MS);
                }
                for m in &cat.models {
                    v.models.push(self.enrich_agent_model(agent_model(m)));
                }
                a.model_catalogs.push(v);
            }
        }
    }

    /// `enrichAgentModel`: fills open model metadata (context window,
    /// output limit, capabilities, reference USD pricing) on strict exact
    /// match only (工单 #114). Unknown or custom models are left untouched.
    pub(crate) fn enrich_agent_model(&self, mut m: AgentModel) -> AgentModel {
        let Some(e) = self.catalog.lookup(&m.id, &m.resolved) else { return m };
        m.context_window = e.context_window;
        m.max_output_tokens = e.max_output_tokens;
        m.capabilities = e.capabilities;
        m.input_cost_per_million = e.input_cost_per_million;
        m.output_cost_per_million = e.output_cost_per_million;
        m
    }
}

/// `p.(*acp.Provider).DSHPresets`.
pub(crate) fn dsh_presets(p: &dyn Provider) -> bool {
    p.as_any().downcast_ref::<aide_provider::acp::Provider>().is_some_and(|a| a.agent.dsh_presets)
}

/// `p.(*acp.Provider)`: an ACP agent.
pub(crate) fn is_acp(p: &dyn Provider) -> bool {
    p.as_any().is::<aide_provider::acp::Provider>()
}

/// Go's `time.Time{}.UnixMilli()`.
const GO_ZERO_UNIX_MS: i64 = crate::store::GO_ZERO_UNIX * 1000;

fn unix_ms(t: SystemTime) -> i64 {
    match t.duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => d.as_millis() as i64,
        Err(e) => -(e.duration().as_millis() as i64),
    }
}

fn agent_model(m: &Model) -> AgentModel {
    AgentModel {
        id: m.id.clone(),
        name: m.name.clone(),
        efforts: m.efforts.clone().unwrap_or_default(),
        resolved: m.resolved.clone(),
        source: m.source.clone(),
        context_window: m.context_window,
        input_cost_per_million: m.input_cost_per_million,
        output_cost_per_million: m.output_cost_per_million,
        ..Default::default()
    }
}

/// `withOffers`: i with what the agent's sessions offered, for an agent
/// that tells it only there (DSH tells its modes without a session, not
/// its models). Models a check kept from an earlier one (i.models_at:
/// DSH's probe) give way to those a session offered since (工单 #129
/// 返修). mu is held (c).
pub(crate) fn with_offers(c: &Core, agent: &str, mut i: Info) -> Info {
    let Some(o) = c.offers.get(agent) else { return i };
    if let Some(models_at) = i.models_at
        && c.offers_at.get(agent).copied().flatten().is_some_and(|at| at > models_at)
        && !o.models.is_empty()
    {
        i.models.clear();
        i.models_at = None;
    }
    if i.models.is_empty() {
        i.models = o.models.clone();
        i.own.model = o.own.model.clone();
        i.own.effort = o.own.effort.clone();
        i.some_efforts = !o.models.is_empty();
    }
    if i.modes.is_empty() {
        i.modes = o.modes.clone();
        i.own.mode = o.own.mode.clone();
    }
    i
}

/// `hasMode`: whether the agent offers mode here.
pub(crate) fn has_mode(i: &Info, mode: &str) -> bool {
    i.modes.iter().any(|m| m.id == mode)
}

/// `claudeCeiling`: the preset a Claude Code session in proj is held to
/// whatever its mode (工单 #200): the project's permission preset, when it
/// is one of the three; "" for none, or another agent.
pub(crate) fn claude_ceiling(agent: &str, proj: Option<&Project>) -> String {
    match proj {
        Some(p) if agent == "claude" && claude::tier(&p.dsh_preset) == p.dsh_preset => p.dsh_preset.clone(),
        _ => String::new(),
    }
}

/// `checkCeiling`: refuses a Claude Code mode that goes past its project's
/// preset (工单 #200: the project's is the ceiling, and a session is never
/// quietly started in less than was chosen), naming both and the way out.
pub(crate) fn check_ceiling(agent: &str, proj: Option<&Project>, mode: &str) -> Result<()> {
    let c = claude_ceiling(agent, proj);
    if claude::within(mode, &c) {
        return Ok(());
    }
    let id = proj.map(|p| p.id.clone()).unwrap_or_default();
    let m = if mode.is_empty() { claude::DEFAULT_MODE } else { mode };
    Err(aide_peer::reason::new(
        ErrorCode::FailedPrecondition,
        "mode_above_project",
        format!(
            "project {} holds Claude Code sessions to {c}, and mode {} goes past it: choose a mode within it ({}), or raise the project's permission",
            aide_base::goquote::quote(&id),
            aide_base::goquote::quote(m),
            modes_within(&c).join(", ")
        ),
        &[("project", &id), ("ceiling", &c), ("mode", m)],
    ))
}

/// `modesWithin`: Claude Code's modes within ceiling.
pub(crate) fn modes_within(ceiling: &str) -> Vec<String> {
    claude::modes().into_iter().filter(|m| claude::within(&m.id, ceiling)).map(|m| m.id).collect()
}

/// `checkMode`: refuses a session mode the agent does not offer here (an
/// ACP agent's, as its last new session here offered them), naming the
/// ones it does.
pub(crate) fn check_mode(agent: &str, i: &Info, mode: &str) -> Result<()> {
    if mode.is_empty() || has_mode(i, mode) {
        return Ok(());
    }
    if i.modes.is_empty() {
        return Err(cerr(
            ErrorCode::InvalidArgument,
            format!(
                "{agent} on this machine offers no session modes (an ACP agent's show once a session of it has started here)"
            ),
        ));
    }
    let ids: Vec<&str> = i.modes.iter().map(|m| m.id.as_str()).collect();
    Err(cerr(
        ErrorCode::InvalidArgument,
        format!("{agent} on this machine has no mode {} (one of: {})", aide_base::goquote::quote(mode), ids.join(", ")),
    ))
}

/// `checkDefaultMode`: refuses to start a session whose mode, none named
/// for it, is none the agent offers here (工单 #280).
pub(crate) fn check_default_mode(agent: &str, i: &Info, mode: &str, own_mode: bool) -> Result<()> {
    if mode.is_empty() && (!own_mode || i.modes.is_empty()) || !mode.is_empty() && has_mode(i, mode) {
        return Ok(());
    }
    let ids: Vec<&str> = i.modes.iter().map(|m| m.id.as_str()).collect();
    let offers = if ids.is_empty() { "it offers none here".to_string() } else { format!("one of: {}", ids.join(", ")) };
    let msg = if mode.is_empty() {
        format!("no mode named, and {agent} has no default mode on this machine ({offers}): name a mode")
    } else {
        format!(
            "no mode named, and {agent}'s default mode on this machine, {}, is not one it offers ({offers}): name a mode, or change the agent's default mode",
            aide_base::goquote::quote(mode)
        )
    };
    Err(aide_peer::reason::new(
        ErrorCode::FailedPrecondition,
        "no_valid_mode",
        msg,
        &[("agent", agent), ("mode", mode)],
    ))
}

/// `checkSettings`: refuses a model or reasoning effort the agent does not
/// offer here, naming the ones it does. Only an agent that lists every
/// model it takes (Codex) has its model checked; an effort must be one the
/// model the session runs offers (runs: "" or unlisted, one any listed
/// model does), unless that is not known yet (some_efforts).
pub(crate) fn check_settings(agent: &str, i: &Info, model: &str, effort: &str, runs: &str) -> Result<()> {
    if !model.is_empty() && i.all_models && !i.models.iter().any(|m| m.id == model) {
        let ids: Vec<&str> = i.models.iter().map(|m| m.id.as_str()).collect();
        return Err(cerr(
            ErrorCode::InvalidArgument,
            format!(
                "{agent} on this machine has no model {} (one of: {})",
                aide_base::goquote::quote(model),
                ids.join(", ")
            ),
        ));
    }
    if effort.is_empty() {
        return Ok(());
    }
    let mut efforts: Vec<String> = Vec::new();
    if let Some(m) = i.models.iter().find(|m| m.id == runs) {
        efforts = m.efforts.clone().unwrap_or_default();
    } else {
        for m in &i.models {
            for e in m.efforts.iter().flatten() {
                if !efforts.contains(e) {
                    efforts.push(e.clone());
                }
            }
        }
    }
    let q = aide_base::goquote::quote(effort);
    let has = efforts.iter().any(|e| e == effort);
    let err = |m: String| -> Error { cerr(ErrorCode::InvalidArgument, m) };
    if efforts.is_empty() && i.some_efforts {
        Ok(()) // not known yet: the agent checks it
    } else if efforts.is_empty() {
        Err(err(format!("{agent} on this machine takes no reasoning effort")))
    } else if !has && !runs.is_empty() {
        Err(err(format!("{agent}'s model {runs} has no reasoning effort {q} (one of: {})", efforts.join(", "))))
    } else if !has {
        Err(err(format!("{agent} has no reasoning effort {q} (one of: {})", efforts.join(", "))))
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests;
