//! Reading models.dev's and LiteLLM's catalogs, and
//! the first-party rule: a bare model id (no "provider/")
//! takes its metadata only from the publisher of its family; resellers that
//! list the same id stay addressable under their provider-qualified key and
//! never overwrite a first-party field (审计 G, 工单 #114).

use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Deserializer};
use serde_json::value::RawValue;

use super::{Entries, Entry, capability_set, clean_price, is_empty_entry, merge_entry};
use crate::gojson::nd;

/// `family`: the first-party publishers of a model family in each source.
pub(crate) struct Family {
    /// Id stems: "claude" matches "claude-opus-4-5".
    pub stems: &'static [&'static str],
    /// models.dev provider keys, in precedence order.
    pub models_dev: &'static [&'static str],
    /// LiteLLM `litellm_provider` values, in precedence order.
    pub litellm: &'static [&'static str],
    /// The families of the agents the app ships with: only these go into
    /// the snapshot.
    pub snapshot: bool,
}

pub(crate) static FAMILIES: &[Family] = &[
    Family { stems: &["claude"], models_dev: &["anthropic"], litellm: &["anthropic"], snapshot: true },
    Family {
        stems: &["gpt", "chatgpt", "codex", "o1", "o3", "o4"],
        models_dev: &["openai"],
        litellm: &["openai", "text-completion-openai"],
        snapshot: true,
    },
    Family {
        stems: &["gemini", "gemma"],
        models_dev: &["google"],
        litellm: &["vertex_ai-language-models", "vertex_ai", "gemini"],
        snapshot: true,
    },
    Family { stems: &["deepseek"], models_dev: &["deepseek"], litellm: &["deepseek"], snapshot: true },
    Family {
        stems: &["kimi", "moonshot"],
        models_dev: &["moonshotai", "moonshotai-cn"],
        litellm: &["moonshot"],
        snapshot: true,
    },
    Family { stems: &["qwen", "qwq"], models_dev: &["alibaba", "alibaba-cn"], litellm: &["dashscope"], snapshot: true },
    Family { stems: &["grok"], models_dev: &["xai"], litellm: &["xai"], snapshot: true },
    Family { stems: &["glm"], models_dev: &["zai", "zhipuai"], litellm: &["zai"], snapshot: false },
    Family {
        stems: &["mistral", "codestral", "devstral", "magistral", "ministral", "pixtral", "voxtral"],
        models_dev: &["mistral"],
        litellm: &["mistral"],
        snapshot: false,
    },
    Family { stems: &["minimax"], models_dev: &["minimax", "minimax-cn"], litellm: &["minimax"], snapshot: false },
    Family { stems: &["command"], models_dev: &["cohere"], litellm: &["cohere_chat", "cohere"], snapshot: false },
];

/// `familyOf`: the family a bare, lower-case model id is of, if its
/// publisher is known.
pub(crate) fn family_of(id: &str) -> Option<&'static Family> {
    FAMILIES.iter().find(|f| {
        f.stems.iter().any(|s| id == *s || (id.starts_with(s) && b"-.0123456789".contains(&id.as_bytes()[s.len()])))
    })
}

/// `bareID`: a lower-case key's part after its last '/'.
pub(crate) fn bare_id(key: &str) -> &str {
    match key.rfind('/') {
        Some(i) => &key[i + 1..],
        None => key,
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub(crate) struct Modalities {
    #[serde(deserialize_with = "nd")]
    pub input: Vec<String>,
    #[serde(deserialize_with = "nd")]
    pub output: Vec<String>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub(crate) struct Limit {
    #[serde(deserialize_with = "nd")]
    pub context: u32,
    #[serde(deserialize_with = "nd")]
    pub output: u32,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub(crate) struct Cost {
    #[serde(deserialize_with = "nd")]
    pub input: f64,
    #[serde(deserialize_with = "nd")]
    pub output: f64,
}

/// `modelsDevModel`.
#[derive(Default, Deserialize)]
#[serde(default)]
pub(crate) struct ModelsDevModel {
    #[serde(deserialize_with = "nd")]
    pub id: String,
    #[serde(rename = "canonical_model_id", deserialize_with = "nd")]
    pub canonical: String,
    #[serde(deserialize_with = "nd")]
    pub tool_call: bool,
    #[serde(deserialize_with = "nd")]
    pub reasoning: bool,
    #[serde(deserialize_with = "nd")]
    pub attachment: bool,
    #[serde(rename = "structured_output", deserialize_with = "nd")]
    pub structured: bool,
    #[serde(deserialize_with = "nd")]
    pub modalities: Modalities,
    #[serde(deserialize_with = "nd")]
    pub limit: Limit,
    #[serde(deserialize_with = "nd")]
    pub cost: Cost,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub(crate) struct ModelsDevProvider {
    #[serde(deserialize_with = "nd")]
    pub models: BTreeMap<String, ModelsDevModel>,
}

/// `decodeModelsDev`: f takes each provider, in key order: one is in memory
/// at a time, for all of them take several times their text.
pub(crate) fn decode_models_dev(data: &[u8], mut f: impl FnMut(&str, ModelsDevProvider)) -> Result<(), String> {
    let all: Option<BTreeMap<String, &RawValue>> = serde_json::from_slice(data).map_err(|e| e.to_string())?;
    for (k, p) in all.unwrap_or_default() {
        f(&k, serde_json::from_str(p.get()).map_err(|e| e.to_string())?);
    }
    Ok(())
}

impl ModelsDevModel {
    fn entry(&self, id: &str) -> Entry {
        let mut caps = Vec::new();
        if self.attachment {
            caps.push("attachments");
        }
        if self.reasoning {
            caps.push("reasoning");
        }
        if self.structured {
            caps.push("structured_output");
        }
        if self.tool_call {
            caps.push("tools");
        }
        if self.modalities.input.iter().any(|m| m.eq_ignore_ascii_case("image")) {
            caps.push("vision");
        }
        Entry {
            id: id.to_string(),
            context_window: self.limit.context,
            max_output_tokens: self.limit.output,
            capabilities: capability_set(caps),
            input_cost_per_million: clean_price(self.cost.input),
            output_cost_per_million: clean_price(self.cost.output),
        }
    }
}

/// `ParseModelsDev`: anomalyco/models.dev's api.json, normalized (its
/// prices are already USD per 1M tokens).
///
/// models.dev lists a model under every provider that serves it, resellers
/// included, each with its own price and limits. Every listing is kept
/// under its provider-qualified key ("opencode/kimi-k2"), but the bare id
/// ("kimi-k2") is taken whole from the model's first-party provider only:
/// the publisher its family names or, for families not listed, models.dev's
/// canonical_model_id. With no first-party listing there is no bare id.
pub fn parse_models_dev(data: &[u8]) -> Result<Entries, String> {
    struct Listing {
        provider: String,
        key: String,
        entry: Entry,
    }
    let mut out = Entries::new();
    let mut listings: BTreeMap<String, Vec<Listing>> = BTreeMap::new();
    let mut canonical: HashMap<String, Vec<String>> = HashMap::new();
    decode_models_dev(data, |pk, p| {
        let pk = pk.trim().to_lowercase();
        for (mk, m) in &p.models {
            let mut id = m.id.trim();
            if id.is_empty() {
                id = mk.trim();
            }
            let key = id.to_lowercase();
            if key.is_empty() {
                continue;
            }
            let e = m.entry(id);
            if is_empty_entry(&e) {
                continue;
            }
            let bare = bare_id(&key).to_string();
            if bare.is_empty() {
                continue;
            }
            if !pk.is_empty() {
                let scoped = if key.starts_with(&format!("{pk}/")) { key.clone() } else { format!("{pk}/{key}") };
                out.entry(scoped.clone()).or_insert_with(|| Entry { id: scoped, ..e.clone() });
            }
            // A family's publisher alone gives the bare id its entry.
            if family_of(&bare).is_none_or(|f| f.models_dev.contains(&pk.as_str())) {
                listings.entry(bare.clone()).or_default().push(Listing { provider: pk.clone(), key, entry: e });
            }
            let canon = m.canonical.trim().to_lowercase();
            if let Some((owner, _)) = canon.split_once('/')
                && !owner.is_empty()
            {
                let c = canonical.entry(bare).or_default();
                if !c.iter().any(|o| o == owner) {
                    c.push(owner.to_string());
                }
            }
        }
    })?;
    for (bare, ls) in listings {
        let owners: Vec<String> = match family_of(&bare) {
            Some(f) => f.models_dev.iter().map(|s| s.to_string()).collect(),
            None => {
                let mut o = canonical.get(&bare).cloned().unwrap_or_default();
                o.sort();
                o
            }
        };
        let mut found = false;
        for owner in &owners {
            for l in &ls {
                if &l.provider != owner {
                    continue;
                }
                // A provider may list a model both bare and under its own
                // namespace; the bare listing is the one to keep.
                if !found || l.key == bare {
                    let mut e = l.entry.clone();
                    if let Some(i) = e.id.rfind('/') {
                        e.id = e.id[i + 1..].to_string();
                    }
                    out.insert(bare.clone(), e);
                    found = true;
                }
            }
            if found {
                break;
            }
        }
    }
    Ok(out)
}

/// `flexUint32`: an integer, a float or a string number; anything else, or
/// out of range, is 0.
fn flex_u32<'de, D: Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    let n = match &v {
        serde_json::Value::Number(n) => n.as_f64(),
        serde_json::Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    };
    Ok(match n {
        Some(n) if n > 0.0 && n <= u32::MAX as f64 => n as u32,
        _ => 0,
    })
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct LitellmItem {
    #[serde(deserialize_with = "flex_u32")]
    max_tokens: u32,
    #[serde(deserialize_with = "flex_u32")]
    max_input_tokens: u32,
    #[serde(deserialize_with = "flex_u32")]
    max_output_tokens: u32,
    #[serde(deserialize_with = "nd")]
    input_cost_per_token: f64,
    #[serde(deserialize_with = "nd")]
    output_cost_per_token: f64,
    #[serde(deserialize_with = "nd")]
    supports_vision: bool,
    #[serde(deserialize_with = "nd")]
    supports_function_calling: bool,
    #[serde(deserialize_with = "nd")]
    supports_reasoning: bool,
    #[serde(deserialize_with = "nd")]
    supports_response_schema: bool,
    #[serde(rename = "litellm_provider", deserialize_with = "nd")]
    provider: String,
}

/// `ParseLiteLLM`: BerriAI/litellm's model_prices_and_context_window.json,
/// normalized (its prices per token scaled to per 1M tokens).
///
/// Keys are kept as LiteLLM names them ("azure/gpt-5"). For a family with
/// a known publisher the bare id comes only from a first-party
/// litellm_provider: its unprefixed key first, then a first-party prefixed
/// one such as "deepseek/deepseek-chat". An unprefixed key someone else
/// serves is kept under that provider's prefix instead.
pub fn parse_litellm(data: &[u8]) -> Result<Entries, String> {
    struct Candidate {
        prefixed: bool,
        rank: usize,
        entry: Entry,
    }
    let raw: Option<BTreeMap<String, &RawValue>> = serde_json::from_slice(data).map_err(|e| e.to_string())?;
    let raw = raw.unwrap_or_default();
    let mut first_party: BTreeMap<String, Candidate> = BTreeMap::new();
    let mut out = Entries::new();
    for (k, v) in &raw {
        if k == "sample_spec" {
            continue;
        }
        let Ok(item) = serde_json::from_str::<Option<LitellmItem>>(v.get()) else { continue };
        let item = item.unwrap_or_default();
        let mut key = k.trim().to_lowercase();
        if key.is_empty() {
            continue;
        }
        let mut ctx = item.max_input_tokens;
        let mut max_out = item.max_output_tokens;
        if ctx == 0 {
            ctx = item.max_tokens;
        } else if max_out == 0 {
            max_out = item.max_tokens;
        }
        let mut caps = Vec::new();
        if item.supports_reasoning {
            caps.push("reasoning");
        }
        if item.supports_response_schema {
            caps.push("structured_output");
        }
        if item.supports_function_calling {
            caps.push("tools");
        }
        if item.supports_vision {
            caps.push("vision");
        }
        let mut e = Entry {
            id: k.clone(),
            context_window: ctx,
            max_output_tokens: max_out,
            capabilities: capability_set(caps),
            input_cost_per_million: clean_price(item.input_cost_per_token * 1_000_000.0),
            output_cost_per_million: clean_price(item.output_cost_per_token * 1_000_000.0),
        };
        if is_empty_entry(&e) {
            continue;
        }
        let bare = bare_id(&key).to_string();
        let prefixed = bare != key;
        if let Some(f) = family_of(&bare) {
            let prov = item.provider.trim().to_lowercase();
            if let Some(rank) = f.litellm.iter().position(|p| *p == prov) {
                let better = match first_party.get(&bare) {
                    None => true,
                    Some(c) => (c.prefixed && !prefixed) || (c.prefixed == prefixed && rank < c.rank),
                };
                if better {
                    let t = k.trim();
                    let id = t[t.rfind('/').map_or(0, |i| i + 1)..].to_string();
                    first_party.insert(bare.clone(), Candidate { prefixed, rank, entry: Entry { id, ..e.clone() } });
                }
                if !prefixed {
                    continue;
                }
            } else if !prefixed {
                if prov.is_empty() {
                    continue;
                }
                key = format!("{prov}/{key}");
                e.id = key.clone();
            }
        }
        let cur = out.remove(&key).unwrap_or_default();
        out.insert(key, merge_entry(cur, e));
    }
    for (bare, c) in first_party {
        out.insert(bare, c.entry);
    }
    Ok(out)
}
