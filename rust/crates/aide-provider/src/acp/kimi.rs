//! `kimi.go`: Kimi Code's models, from its own configuration (工单 #259):
//! shown as soon as it is found, without a session to ask.

use std::sync::LazyLock;

use regex::Regex;

use crate::Model;

static SECTION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^\s*\[models\.([^\]]+)\]").expect("section"));
static DEFAULT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?m)^\s*default_model\s*=\s*"([^"]+)""#).expect("default_model"));

/// `discoverKimiModels`: the models $KIMI_CODE_HOME/config.toml, else
/// ~/.kimi/config.toml, else ~/.kimi-code/config.toml configures (the
/// first that reads), and its default one.
pub(crate) fn discover_kimi_models() -> (Vec<Model>, String) {
    kimi_models_in(std::env::var("KIMI_CODE_HOME").unwrap_or_default().trim(), &super::home_dir())
}

/// discover_kimi_models with $KIMI_CODE_HOME kimi_home and home the
/// user's folder.
pub(crate) fn kimi_models_in(kimi_home: &str, home: &str) -> (Vec<Model>, String) {
    let mut candidates = Vec::new();
    if !kimi_home.is_empty() {
        candidates.push(aide_base::paths::join(&[kimi_home, "config.toml"]));
    }
    if !home.is_empty() {
        candidates.push(aide_base::paths::join(&[home, ".kimi", "config.toml"]));
        candidates.push(aide_base::paths::join(&[home, ".kimi-code", "config.toml"]));
    }
    for p in candidates {
        if let Ok(b) = std::fs::read(&p) {
            return parse_kimi_config_models(&String::from_utf8_lossy(&b));
        }
    }
    (Vec::new(), String::new())
}

/// `parseKimiConfigModels`: its [models.<id>] sections, each once, the
/// default_model first when no section names it.
fn parse_kimi_config_models(raw: &str) -> (Vec<Model>, String) {
    let def = DEFAULT.captures(raw).map(|c| c[1].trim().to_string()).unwrap_or_default();
    let mut models: Vec<Model> = Vec::new();
    for c in SECTION.captures_iter(raw) {
        let id = c[1].trim().trim_matches(['"', '\'']).to_string();
        if id.is_empty() || models.iter().any(|m| m.id == id) {
            continue;
        }
        models.push(Model { id: id.clone(), name: id, ..Default::default() });
    }
    if !def.is_empty() && !models.iter().any(|m| m.id == def) {
        models.insert(0, Model { id: def.clone(), name: def.clone(), ..Default::default() });
    }
    (models, def)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `TestDiscoverKimiModelsAndBatchAgents`.
    #[test]
    fn discover_kimi_models_and_batch_agents() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = r#"
default_model = "kimi-k2-thinking"

[models.kimi-k2-thinking]
provider = "moonshot"
model = "kimi-k2-thinking"

[models.kimi-k2-0905-preview]
provider = "moonshot"
model = "kimi-k2-0905-preview"
"#;
        std::fs::write(dir.path().join("config.toml"), cfg).unwrap();
        let (models, def) = kimi_models_in(&dir.path().to_string_lossy(), "");
        assert_eq!(def, "kimi-k2-thinking");
        assert_eq!(models.len(), 2, "{models:?}");
        // Its own folder unread: ~/.kimi's, then ~/.kimi-code's.
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join(".kimi-code")).unwrap();
        std::fs::write(home.path().join(".kimi-code/config.toml"), "default_model = \"k3\"\n[models.'k2']\n").unwrap();
        let (models, def) = kimi_models_in("", &home.path().to_string_lossy());
        assert_eq!(def, "k3");
        assert_eq!(models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["k3", "k2"]);
        // Verify #259 and #269 ACP catalog registrations exist.
        for want in ["kimi", "cursor", "opencode", "gemini", "kiro", "qoder", "qodercn", "mcode"] {
            assert!(super::super::AGENTS.iter().any(|a| a.name == want), "{want} is not in Agents");
        }
    }
}
