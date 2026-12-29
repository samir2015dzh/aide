//! What an ACP session says of its configuration (`sessionConfig`): its
//! config options (model, thought_level, mode) and, from agents that
//! predate them, its modes and models; and how its models are listed
//! (`samemodels.go`, with dshnative's `ModelNames`).

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{Mode, Model, Offers, Settings};

/// `sessionConfig`: the session/new, /resume, /load and
/// session/set_config_option results' configuration.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct SessionConfig {
    #[serde(deserialize_with = "lenient")]
    pub config_options: Vec<ConfigOption>,
    #[serde(deserialize_with = "lenient")]
    pub modes: Option<Modes>,
    #[serde(deserialize_with = "lenient")]
    pub models: Option<Models>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Modes {
    #[serde(deserialize_with = "lenient")]
    pub current_mode_id: String,
    #[serde(deserialize_with = "lenient")]
    pub available_modes: Vec<ModeWire>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct ModeWire {
    #[serde(deserialize_with = "lenient")]
    pub id: String,
    #[serde(deserialize_with = "lenient")]
    pub name: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Models {
    #[serde(deserialize_with = "lenient")]
    pub current_model_id: String,
    #[serde(deserialize_with = "lenient")]
    pub available_models: Vec<ModelWire>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct ModelWire {
    #[serde(deserialize_with = "lenient")]
    pub model_id: String,
    #[serde(deserialize_with = "lenient")]
    pub name: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct ConfigOption {
    #[serde(deserialize_with = "lenient")]
    pub id: String,
    #[serde(deserialize_with = "lenient")]
    pub category: String,
    pub current_value: Value,
    #[serde(deserialize_with = "lenient")]
    pub options: Vec<Choice>,
}

/// `choice`: a value of an option, or a group of them.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub(crate) struct Choice {
    #[serde(deserialize_with = "lenient")]
    pub value: String,
    #[serde(deserialize_with = "lenient")]
    pub name: String,
    #[serde(rename = "group", deserialize_with = "lenient")]
    pub group_id: String,
    /// A group of choices; name (or group_id) is the group's.
    #[serde(deserialize_with = "lenient")]
    pub options: Vec<Choice>,
    /// The group it is in (choices).
    #[serde(skip)]
    pub group: String,
}

/// A field as Go decodes one into a struct whose decoding errors are
/// ignored: a null, or a value of another type, leaves it its default.
fn lenient<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned + Default,
{
    Ok(serde_json::from_value(Value::deserialize(d)?).unwrap_or_default())
}

impl SessionConfig {
    /// The configuration a result says ("" fields for what it does not).
    pub fn parse(raw: &[u8]) -> SessionConfig {
        serde_json::from_slice::<Option<SessionConfig>>(raw).ok().flatten().unwrap_or_default()
    }

    /// `option`: the option of a category ("model", "thought_level",
    /// "mode"), or with that id.
    pub fn option(&self, category: &str) -> Option<&ConfigOption> {
        self.config_options.iter().find(|o| o.category == category || o.id == category)
    }

    fn option_index(&self, category: &str) -> Option<usize> {
        self.config_options.iter().position(|o| o.category == category || o.id == category)
    }

    /// `modelOptions`: the options of the model category: an agent may
    /// offer its models in more than one (工单 #98 补充).
    pub fn model_options(&self) -> Vec<&ConfigOption> {
        self.config_options.iter().filter(|o| is_model_option(o)).collect()
    }

    /// `model`: the model the session runs ("" when it does not say).
    pub fn model(&self) -> String {
        let ms = self.model_options();
        if !ms.is_empty() {
            return ms.iter().map(|o| o.current()).find(|v| !v.is_empty()).unwrap_or_default();
        }
        self.models.as_ref().map(|m| m.current_model_id.clone()).unwrap_or_default()
    }

    /// `effort`: the session's reasoning effort ("" when it does not say).
    pub fn effort(&self) -> String {
        self.option("thought_level").map(ConfigOption::current).unwrap_or_default()
    }

    /// `mode`: the mode the session runs in, as it says ("" when it does
    /// not).
    pub fn mode(&self) -> String {
        match (self.option("mode"), &self.modes) {
            (Some(o), _) => o.current(),
            (None, Some(m)) => m.current_mode_id.clone(),
            (None, None) => String::new(),
        }
    }

    /// `offers`: what the session offers to choose from, and what it runs
    /// with unless told.
    pub fn offers(&self) -> Offers {
        let mut o = Offers {
            own: Settings { model: self.model(), effort: self.effort(), ..Default::default() },
            ..Default::default()
        };
        let ms = self.model_options();
        if !ms.is_empty() {
            let all: Vec<Choice> = ms.iter().flat_map(|m| m.choices()).collect();
            o.models = same_models_once(&all, &o.own.model);
        } else if let Some(m) = &self.models {
            o.models = m
                .available_models
                .iter()
                .map(|x| Model { id: x.model_id.clone(), name: x.name.clone(), ..Default::default() })
                .collect();
        }
        if let Some(m) = self.option("mode") {
            o.own.mode = m.current();
            o.modes = m.choices().iter().map(|x| Mode { id: x.value.clone(), name: x.label() }).collect();
        } else if let Some(m) = &self.modes {
            o.own.mode = m.current_mode_id.clone();
            o.modes = m.available_modes.iter().map(|x| Mode { id: x.id.clone(), name: x.name.clone() }).collect();
        }
        self.add_efforts(&mut o);
        o
    }

    /// `addEfforts`: the model the session runs gets its reasoning
    /// efforts: an agent offers those of the current model only. An empty
    /// value (the agent's own default) is no effort to name.
    pub fn add_efforts(&self, o: &mut Offers) {
        self.add_efforts_for(o, &self.model());
    }

    pub fn add_efforts_for(&self, o: &mut Offers, model_id: &str) {
        if model_id.is_empty() {
            return;
        }
        let Some(t) = self.option("thought_level") else { return };
        let efforts: Vec<String> = t.choices().into_iter().map(|x| x.value).filter(|v| !v.is_empty()).collect();
        for m in o.models.iter_mut().filter(|m| m.id == model_id) {
            m.efforts = Some(efforts.clone());
        }
    }

    /// What set changes: where the value is offered, and the option's id
    /// (None: the agent has no option of it).
    pub(crate) fn plan_set(&self, category: &str, value: &str) -> SetPlan {
        let mut idx = self.option_index(category);
        if category == "model" {
            // The option that offers it, of all its model options.
            for (i, o) in self.config_options.iter().enumerate() {
                if is_model_option(o) && o.choices().iter().any(|x| x.value == value) {
                    idx = Some(i);
                }
            }
        }
        let Some(idx) = idx else { return SetPlan::Method };
        let mut values = Vec::new();
        for (i, m) in self.config_options.iter().enumerate() {
            let counts = if category == "model" { is_model_option(m) } else { i == idx };
            if counts {
                values.extend(m.choices().into_iter().map(|x| x.value).filter(|v| !v.is_empty()));
            }
        }
        if !values.iter().any(|v| v == value) {
            return SetPlan::NotOffered(values);
        }
        SetPlan::Option(idx, self.config_options[idx].id.clone())
    }

    /// The option at idx now has value (its result said nothing more).
    pub(crate) fn set_current(&mut self, idx: usize, value: &str) {
        self.config_options[idx].current_value = Value::String(value.to_string());
    }
}

/// How a setting is set.
pub(crate) enum SetPlan {
    /// Through session/set_model or session/set_mode (no option of it).
    Method,
    /// Not among the values offered (they are given).
    NotOffered(Vec<String>),
    /// Through session/set_config_option: the option's index and id.
    Option(usize, String),
}

fn is_model_option(o: &ConfigOption) -> bool {
    o.category == "model" || o.id == "model" || o.id == "llm" || o.id == "custom_llm"
}

impl ConfigOption {
    /// `choices`: its values, each with the group it is in.
    pub fn choices(&self) -> Vec<Choice> {
        fn walk(cs: &[Choice], group: &str, out: &mut Vec<Choice>) {
            for c in cs {
                if !c.options.is_empty() {
                    let g = if c.name.is_empty() { &c.group_id } else { &c.name };
                    walk(&c.options, g, out);
                    continue;
                }
                out.push(Choice {
                    value: c.value.clone(),
                    name: if c.name.is_empty() { c.value.clone() } else { c.name.clone() },
                    group: group.to_string(),
                    ..Default::default()
                });
            }
        }
        let mut out = Vec::new();
        walk(&self.options, "", &mut out);
        out
    }

    /// `current`: its current value ("" when it is no string).
    pub fn current(&self) -> String {
        self.current_value.as_str().unwrap_or_default().to_string()
    }
}

impl Choice {
    /// `label`: a choice as a list names it: "name (group)".
    pub fn label(&self) -> String {
        if self.group.is_empty() { self.name.clone() } else { format!("{} ({})", self.name, self.group) }
    }
}

/// `sameModelsOnce`: each model an agent offers, once (工单 #98 补充,
/// #117). DSH offers its models by provider, and the same model can come
/// by more than one line of the same provider (its API and its account).
/// Two are one model by the same provider (the one its ID names, or its
/// group's name; punctuation and a trailing "account" aside) and the same
/// model ID (case, "_" and spaces aside; never its display name). Each is
/// listed once: as the one the session runs when it is that one, else the
/// first; its lines said in source. Models of different providers stay
/// apart.
///
/// Named provider first, "<provider> · <specific model ID>" (工单 #117),
/// the model ID alone when no provider is known; a routed ID without its
/// route (工单 #226).
pub(crate) fn same_models_once(xs: &[Choice], current: &str) -> Vec<Model> {
    let mut out: Vec<Model> = Vec::new();
    let mut canon: Vec<String> = Vec::new();
    let mut keys: HashMap<String, usize> = HashMap::new();
    for x in xs {
        let (vendor, model) = model_parts(&x.value);
        let mut ks: Vec<String> = [vendor.as_str(), x.group.as_str()]
            .iter()
            .filter(|v| !v.is_empty() && !is_generic_group(v))
            .map(|v| format!("{}\0{}", norm(v, true), norm(&model, false)))
            .collect();
        if ks.is_empty() {
            ks.push(format!("\0{}", norm(&model, false)));
        }
        let found = ks.iter().find_map(|k| keys.get(k).copied());
        let i = found.unwrap_or(out.len());
        if found.is_none() {
            out.push(Model { id: x.value.clone(), source: x.group.clone(), ..Default::default() });
            canon.push(norm(&model, false));
        }
        for k in ks {
            keys.insert(k, i);
        }
        if found.is_none() {
            continue;
        }
        let m = &mut out[i];
        if x.value == current {
            m.id = x.value.clone();
        }
        if !x.group.is_empty() && !m.source.split(" · ").any(|g| g == x.group) {
            m.source = format!("{} · {}", m.source, x.group).trim_start_matches(" · ").to_string();
        }
    }
    let prefixes: Vec<String> = out.iter().map(|m| provider_prefix(&m.source, &m.id)).collect();
    let named: Vec<NamedModel> = prefixes
        .iter()
        .zip(&canon)
        .map(|(p, c)| NamedModel { provider: p.clone(), id: c.clone(), name: String::new() })
        .collect();
    for (i, name) in model_names(&named).into_iter().enumerate() {
        out[i].name = if prefixes[i].is_empty() { name } else { format!("{} · {name}", prefixes[i]) };
    }
    out
}

/// `providerPrefix`: the provider named ahead of the model ID ("DeepSeek"
/// for "DeepSeek · DeepSeek Account" or "DeepSeek Account", else the vendor
/// its ID names), without a trailing "account", so that a provider's API
/// and account lines share one.
pub(super) fn provider_prefix(source: &str, id: &str) -> String {
    if !source.is_empty() {
        let mut first = String::new();
        for g in source.split(" · ") {
            let g = g.trim();
            if g.is_empty() || is_generic_group(g) {
                continue;
            }
            let clean = strip_account_suffix(g);
            if first.is_empty() {
                first = clean.clone();
            }
            if clean == g {
                return clean;
            }
        }
        if !first.is_empty() {
            return first;
        }
    }
    let (vendor, _) = model_parts(id);
    if vendor.is_empty() { String::new() } else { strip_account_suffix(&vendor) }
}

/// `isGenericGroup`: a label of a list that names no provider (a single
/// "Models" group).
fn is_generic_group(s: &str) -> bool {
    matches!(s.trim().to_lowercase().as_str(), "models" | "model" | "default" | "all")
}

pub(super) fn strip_account_suffix(s: &str) -> String {
    let s = s.trim();
    let low = s.to_lowercase();
    for suf in [" account", "-account", "_account"] {
        if low.ends_with(suf) && low.len() == s.len() {
            let trimmed = s[..s.len() - suf.len()].trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
    }
    s.to_string()
}

/// `NormalizeModels`: models an agent's session offered, kept from an
/// earlier Aide, as a session's are listed now (工单 #117): each once,
/// named one way, by where from. One kept before #98 补充 is named "name
/// (group)" with no source: its group is that. Their reasoning efforts
/// stay.
pub fn normalize_models(ms: &[Model], current: &str) -> Vec<Model> {
    let mut xs = Vec::new();
    for m in ms {
        let (mut name, mut groups) = (m.name.as_str(), m.source.split(" · ").collect::<Vec<_>>());
        if let Some(i) = name.rfind(" (")
            && m.source.is_empty()
            && i > 0
            && name.ends_with(')')
        {
            groups = vec![&name[i + 2..name.len() - 1]];
            name = &name[..i];
        }
        for g in groups {
            xs.push(Choice { value: m.id.clone(), name: name.to_string(), group: g.to_string(), ..Default::default() });
        }
    }
    let mut out = same_models_once(&xs, current);
    for o in out.iter_mut() {
        if let Some(k) = ms.iter().find(|m| m.id == o.id) {
            o.efforts = k.efforts.clone();
            o.resolved = k.resolved.clone();
            o.context_window = k.context_window;
            o.input_cost_per_million = k.input_cost_per_million;
            o.output_cost_per_million = k.output_cost_per_million;
        }
    }
    out
}

/// `modelParts`: the provider and the model a model ID names: DSH's
/// ["provider","model"], or provider/model; else no provider.
pub(super) fn model_parts(id: &str) -> (String, String) {
    if let Ok(pair) = serde_json::from_str::<Vec<String>>(id)
        && pair.len() >= 2
    {
        return (pair[0].clone(), pair[1..].join("/"));
    }
    match id.split_once('/') {
        Some((v, m)) => (v.to_string(), m.to_string()),
        None => (String::new(), id.to_string()),
    }
}

/// `norm`: a name as compared: lower case, "_" and spaces as "-"; a
/// provider's also without punctuation and a trailing "account".
fn norm(s: &str, vendor: bool) -> String {
    let s = s.trim().to_lowercase();
    if !vendor {
        return s.replace(['_', ' '], "-");
    }
    let s: String = s.chars().filter(|c| c.is_alphabetic() || c.is_numeric()).collect();
    s.strip_suffix("account").map(str::to_string).unwrap_or(s)
}

/// dshnative's `SplitRoute`: a model ID's route (a router's provider and
/// group: "group" of "group/deepseek-v4.1", "magpie" of
/// "magpie:deepseek-v4.1") and the model ("" route when it has none).
pub(crate) fn split_route(id: &str) -> (String, String) {
    if let Some(slash) = id.rfind('/') {
        if slash == id.len() - 1 {
            return (String::new(), id.to_string());
        }
        let prefix = id[..slash].trim_end_matches(['/', ':']);
        let tail = &id[slash + 1..];
        if let Some(colon) = tail.find(':')
            && colon > 0
            && colon < tail.len() - 1
        {
            let (seg, rest) = (&tail[..colon], &tail[colon + 1..]);
            if is_route_segment(seg) && !is_model_tag(rest) {
                if !prefix.is_empty() {
                    return (format!("{prefix}/{seg}"), rest.to_string());
                }
                return (seg.to_string(), rest.to_string());
            }
        }
        return (prefix.to_string(), tail.to_string());
    }
    if let Some(colon) = id.find(':')
        && colon > 0
        && colon < id.len() - 1
    {
        let (seg, rest) = (&id[..colon], &id[colon + 1..]);
        if is_route_segment(seg) && !is_model_tag(rest) {
            return (seg.to_string(), rest.to_string());
        }
    }
    (String::new(), id.to_string())
}

fn is_route_segment(seg: &str) -> bool {
    !seg.is_empty() && !seg.contains(['.', '-'])
}

/// `isModelTag`: what follows a colon is a model's tag ("free", "latest",
/// "8b", "q4"), not a model after its route.
fn is_model_tag(s: &str) -> bool {
    let t = s.trim().to_lowercase();
    if t.is_empty() {
        return false;
    }
    if t.bytes().all(|b| b.is_ascii_digit()) {
        return true;
    }
    let head = match t.find(['-', '_', ':']) {
        Some(i) => &t[..i],
        None => t.as_str(),
    };
    if matches!(
        head,
        "free"
            | "beta"
            | "latest"
            | "thinking"
            | "extended"
            | "nitro"
            | "floor"
            | "online"
            | "preview"
            | "exacto"
            | "instruct"
            | "chat"
            | "vision"
            | "base"
            | "mini"
            | "fp16"
            | "fp8"
            | "bf16"
            | "int8"
            | "int4"
    ) {
        return true;
    }
    let h = head.as_bytes();
    if h.len() >= 2 && h[0] == b'q' && h[1].is_ascii_digit() {
        return true;
    }
    if h.len() >= 2
        && h[0].is_ascii_digit()
        && matches!(h[h.len() - 1], b'b' | b'm' | b'k')
        && h[..h.len() - 1].iter().all(|c| c.is_ascii_digit() || *c == b'.' || *c == b'x')
    {
        return true;
    }
    false
}

/// dshnative's `ModelName`: a model as it reads: its name, unless that is
/// its ID or a path, else its ID without its route.
pub(crate) fn model_name(id: &str, name: &str) -> String {
    let name = name.trim();
    if !name.is_empty() && name != id && !name.contains('/') {
        return name.to_string();
    }
    split_route(id).1
}

/// dshnative's `NamedModel`.
pub(crate) struct NamedModel {
    pub provider: String,
    pub id: String,
    pub name: String,
}

/// dshnative's `ModelNames`: each model as it reads, told apart by its
/// route's first part, then its whole route, where two of a provider would
/// read alike.
pub(crate) fn model_names(ms: &[NamedModel]) -> Vec<String> {
    let mut names: Vec<String> = ms.iter().map(|m| model_name(&m.id, &m.name)).collect();
    for whole in [false, true] {
        let mut seen: HashMap<String, usize> = HashMap::new();
        for (i, m) in ms.iter().enumerate() {
            *seen.entry(format!("{}\0{}", m.provider, names[i])).or_default() += 1;
        }
        let mut alike = false;
        for (i, m) in ms.iter().enumerate() {
            if seen[&format!("{}\0{}", m.provider, names[i])] < 2 {
                continue;
            }
            alike = true;
            let (mut route, _) = split_route(&m.id);
            if !whole {
                route = route.split('/').next().unwrap_or("").split(':').next().unwrap_or("").to_string();
            }
            if !route.is_empty() {
                names[i] = format!("{} ({route})", model_name(&m.id, &m.name));
            }
        }
        if !alike {
            break;
        }
    }
    names
}
