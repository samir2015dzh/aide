//! Stand-ins for what M2.6 ports: the open model catalog
//! (`modelcatalog.Catalog.Lookup`, 工单 #114) and the custom agents' files
//! (customagents.go: agents.json and their sealed secrets, loaded as the
//! machine opens). The custom agents' data, which the configuration file
//! exports, is here already; M2.6 moves what it ports over it and removes
//! this file.

use std::collections::HashMap;
use std::sync::LazyLock;

/// `secretNameRE`: a variable named like this holds a secret, whatever the
/// owner said.
static SECRET_NAME: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new("(?i)KEY|TOKEN|SECRET|PASSW|CREDENTIAL|AUTH|COOKIE|PRIVATE").unwrap());

/// `looksSecret`: a variable's value is a secret by its name.
pub(crate) fn looks_secret(name: &str) -> bool {
    SECRET_NAME.is_match(name)
}

/// `customAgent`: an agent as agents.json keeps it; a secret variable has
/// no value there.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct CustomAgent {
    pub(crate) name: String,
    pub(crate) command: String,
    pub(crate) args: Vec<String>,
    pub(crate) env: Vec<CustomEnv>,
    pub(crate) dir: String,
    pub(crate) source: String,
    pub(crate) registry_id: String,
    pub(crate) registry_version: String,
    pub(crate) distribution: String,
}

/// `customEnv`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct CustomEnv {
    pub(crate) name: String,
    pub(crate) value: String,
    pub(crate) secret: bool,
}

/// `customAgents`: this machine's, with the values of their secrets.
#[derive(Clone, Debug, Default)]
pub(crate) struct CustomAgents {
    pub(crate) list: Vec<CustomAgent>,
    pub(crate) secrets: HashMap<String, HashMap<String, String>>,
}

/// An entry of the open model catalog.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct CatalogEntry {
    pub(crate) context_window: u32,
    pub(crate) max_output_tokens: u32,
    pub(crate) capabilities: Vec<String>,
    pub(crate) input_cost_per_million: f64,
    pub(crate) output_cost_per_million: f64,
}

/// `Catalog.Lookup`: none known before M2.6.
pub(crate) fn catalog_lookup(_id: &str, _resolved: &str) -> Option<CatalogEntry> {
    None
}

/// `defaultCapabilitiesFor(agent, nil).Steer` (acpregistry.go): whether the
/// agent takes a message mid-turn, as far as its provider session does not
/// say.
pub(crate) fn default_steer(agent: &str) -> bool {
    matches!(agent, "claude" | "codex" | "fake")
}

/// `agentPausedUntil` (pausedagents.go): the owner paused agent here, until
/// a time when it resumes by itself (None: until they resume it). No agent
/// is paused before M2.6.
pub(crate) fn agent_paused(_agent: &str) -> (bool, Option<std::time::SystemTime>) {
    (false, None)
}
