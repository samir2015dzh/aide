//! The snapshot built in (snapshot.go's `BuildSnapshot`).

use std::collections::BTreeSet;

use jiff::Timestamp;

use super::parse::{bare_id, decode_models_dev, family_of, parse_litellm, parse_models_dev};
use super::{SOURCE_SNAPSHOT, merge_sources};
use crate::gojson;

/// Models the app's agents report that models.dev's first-party providers
/// do not list but LiteLLM's first-party entries do: each is kept only if
/// upstream has it.
const SNAPSHOT_EXTRA_IDS: &[&str] = &[
    "gpt-5-codex",
    "gpt-5.1-codex",
    "gpt-5.1-codex-mini",
    "gpt-5.1-codex-max",
    "gpt-5.2-codex",
    "o4-mini",
    "gemini-3-pro-preview",
    "deepseek-chat",
    "deepseek-reasoner",
    "qwen3-coder-plus",
];

/// `BuildSnapshot`: the snapshot file from raw models.dev and LiteLLM data,
/// with the same parsing and merge as sync, minus the snapshot baseline. It
/// keeps the bare ids of the families the app ships with: text chat models
/// their first-party provider lists on models.dev, and the extra ids
/// upstream has; it also returns the extra ids upstream lacks, which are
/// left out rather than made up.
pub fn build_snapshot(
    models_dev: &[u8],
    litellm: &[u8],
    synced_at: Timestamp,
) -> Result<(Vec<u8>, Vec<String>), String> {
    let md = parse_models_dev(models_dev)?;
    let ll = parse_litellm(litellm)?;
    let merged = merge_sources(Default::default(), md, ll);

    let providers = decode_models_dev(models_dev)?;
    let mut want = BTreeSet::new();
    for (pk, p) in &providers {
        let pk = pk.trim().to_lowercase();
        for (mk, m) in &p.models {
            let mut id = m.id.trim();
            if id.is_empty() {
                id = mk.trim();
            }
            let lower = id.to_lowercase();
            let bare = bare_id(&lower);
            let Some(f) = family_of(bare) else { continue };
            if !f.snapshot || !f.models_dev.contains(&pk.as_str()) {
                continue;
            }
            if m.limit.context == 0
                || bare.contains("embedding")
                || !m.modalities.input.iter().any(|i| i == "text")
                || m.modalities.output != ["text"]
            {
                continue;
            }
            want.insert(bare.to_string());
        }
    }
    let mut missing = Vec::new();
    for id in SNAPSHOT_EXTRA_IDS {
        if merged.contains_key(*id) {
            want.insert(id.to_string());
        } else {
            missing.push(id.to_string());
        }
    }
    let ids: Vec<&String> = want.iter().filter(|id| merged.contains_key(*id)).collect();
    // One model a line keeps the file short and its diffs readable.
    let mut buf = format!(
        "{{\n  \"source\": \"{SOURCE_SNAPSHOT}\",\n  \"synced_at\": {},\n  \"models\": {{\n",
        gojson::time(Some(synced_at))
    );
    for (i, id) in ids.iter().enumerate() {
        buf.push_str(&format!("    {}: {}", gojson::string(id), merged[*id].to_json()));
        if i < ids.len() - 1 {
            buf.push(',');
        }
        buf.push('\n');
    }
    buf.push_str("  }\n}\n");
    Ok((buf.into_bytes(), missing))
}
