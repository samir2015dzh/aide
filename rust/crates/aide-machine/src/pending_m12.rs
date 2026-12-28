//! Stand-ins for `internal/provider`, until M1.2's aide-provider: the data
//! types the machine's defaults, gate and titles take from it, as the Go
//! package has them. M1.2 replaces this file with aide-provider's own
//! types (re-exported under the same names) and removes it.

use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock};
use std::time::SystemTime;

use aide_proto::aide::identity::v1::AgentSpeed;
use buffa::EnumValue;

/// `provider.Model`: one model an agent offers.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Model {
    pub(crate) id: String,
    pub(crate) name: String,
    /// None: not told (Go's nil); Some(empty): none.
    pub(crate) efforts: Option<Vec<String>>,
    pub(crate) resolved: String,
    pub(crate) source: String,
    pub(crate) context_window: u32,
    pub(crate) input_cost_per_million: f64,
    pub(crate) output_cost_per_million: f64,
}

/// `provider.Mode`: one session mode an agent offers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Mode {
    pub(crate) id: String,
    pub(crate) name: String,
}

/// `provider.Settings`: what a session runs with; empty ones follow the
/// agent's own configuration.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Settings {
    pub(crate) model: String,
    pub(crate) effort: String,
    pub(crate) speed: EnumValue<AgentSpeed>,
    /// ACP agents.
    pub(crate) mode: String,
}

impl Settings {
    pub(crate) fn is_empty(&self) -> bool {
        *self == Settings::default()
    }
}

/// `provider.Offers`: what an ACP agent's new session offers to choose
/// from, and what it runs with unless told.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Offers {
    pub(crate) models: Vec<Model>,
    pub(crate) modes: Vec<Mode>,
    pub(crate) own: Settings,
}

/// `provider.Info`, as far as the defaults read it: what a check of an
/// agent found.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Info {
    pub(crate) available: bool,
    pub(crate) models: Vec<Model>,
    pub(crate) modes: Vec<Mode>,
    pub(crate) own: Settings,
    /// When a check on purpose (DSH's probe) found its models; None: none.
    pub(crate) models_at: Option<SystemTime>,
    /// Where that probe failed, when it found none.
    pub(crate) models_probe: String,
    /// The agent takes reasoning efforts not all known yet.
    pub(crate) some_efforts: bool,
    /// It lists every model it takes (Codex).
    pub(crate) all_models: bool,
}

/// `provider.ModelCatalog`: one of an agent's model catalogs (its scoped
/// models).
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct ModelCatalog {
    pub(crate) scope: String,
    pub(crate) source: String,
    pub(crate) state: String,
    pub(crate) default_model: String,
    pub(crate) current_model: String,
    pub(crate) observed_at: Option<SystemTime>,
    pub(crate) expires_at: Option<SystemTime>,
    pub(crate) models: Vec<Model>,
}

/// A coding agent this machine has (`provider.Provider`), as far as the
/// defaults ask it: its optional interfaces' answers.
#[derive(Clone, Debug, Default)]
pub struct Provider {
    /// `ScopedModels`: its sessions' choices stay theirs.
    pub(crate) scoped_models: bool,
    /// An ACP agent with DSH's presets (`acp.Provider.DSHPresets`).
    pub(crate) dsh_presets: bool,
    /// `ModelCatalogs`.
    pub(crate) model_catalogs: Vec<ModelCatalog>,
}

/// `Config.Providers`: the coding agents, by name.
pub type Providers = BTreeMap<String, Provider>;

/// `provider.ToolKind`.
pub(crate) type ToolKind = String;

/// `provider.ToolAction`: a tool call the gate decides.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ToolAction {
    pub(crate) kind: ToolKind,
    pub(crate) name: String,
    pub(crate) summary: String,
}

/// `provider.Decision`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Decision {
    pub(crate) allow: bool,
    pub(crate) reason: String,
}

/// `provider.Gate`.
pub(crate) type Gate = Arc<dyn Fn(&ToolAction) -> Decision + Send + Sync>;

/// `provider.Event`'s part a title takes: its text, and whether the agent
/// made it up (a title it generated) rather than was told it (a rename).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct TitleEvent {
    pub(crate) text: String,
    pub(crate) generated: bool,
}

/// `provider.PresetReadOnly` and the others: the presets a project or a
/// session holds an agent to.
pub(crate) const PRESET_READ_ONLY: &str = "read-only";
pub(crate) const PRESET_WORKSPACE_WRITE: &str = "workspace-write";
pub(crate) const PRESET_FULL_ACCESS: &str = "danger-full-access";

/// `provider.PresetModes`.
pub(crate) fn preset_modes() -> Vec<Mode> {
    [PRESET_READ_ONLY, PRESET_WORKSPACE_WRITE, PRESET_FULL_ACCESS]
        .iter()
        .map(|p| Mode { id: p.to_string(), name: p.to_string() })
        .collect()
}

// Go's \s is [\t\n\f\r ], its \w [0-9A-Za-z_], its \d [0-9].
static MD_SKIP: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"^(```|~~~|(-[\t\n\f\r ]*){3,}$|(\*[\t\n\f\r ]*){3,}$|(_[\t\n\f\r ]*){3,}$)").unwrap()
});
static MD_BLOCK: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(
        r"^(#{1,6}[\t\n\f\r ]+|>[\t\n\f\r ]*|[-*+][\t\n\f\r ]+|[0-9]+[.)][\t\n\f\r ]+|\[[ xX]\][\t\n\f\r ]+)+",
    )
    .unwrap()
});
static MD_LINK: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"!?\[([^\]]*)\]\([^)]*\)").unwrap());
static MD_STRONG: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"(\*\*|~~)([^\t\n\f\r ](?:.*?[^\t\n\f\r ])?)(\*\*|~~)").unwrap());
static MD_EM: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"(^|[^0-9A-Za-z_*])\*([^\t\n\f\r ](?:[^*]*?[^\t\n\f\r ])?)\*").unwrap());
static MD_SPACE: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"[\t\n\f\r ]+").unwrap());

/// `provider.CleanTitle`: the first line of s with text, its Markdown
/// taken off, at most 40 characters ("…" after one cut).
pub(crate) fn clean_title(s: &str) -> String {
    for line in s.split('\n') {
        let t = line.trim();
        if MD_SKIP.is_match(t) {
            continue;
        }
        let t = MD_BLOCK.replace_all(t, "");
        let t = MD_LINK.replace_all(&t, "$1");
        let t = MD_STRONG.replace_all(&t, "$2");
        let t = MD_EM.replace_all(&t, "$1$2");
        let t = t.replace('`', "");
        let t = MD_SPACE.replace_all(t.trim(), " ").to_string();
        let t = t.trim_end_matches(['。', '.']);
        let t = t.trim_matches(['"', '\'', '“', '”', '‘', '’', '「', '」']).trim();
        let t = t.trim_end_matches(['。', '.']).trim();
        if t.is_empty() {
            continue;
        }
        let r: Vec<char> = t.chars().collect();
        if r.len() > 40 {
            return r[..40].iter().collect::<String>().trim().to_string() + "…";
        }
        return t.to_string();
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_titles() {
        for (in_, want) in [
            ("# Fix the **login** bug.", "Fix the login bug"),
            ("```\ncode\n```", "code"),
            ("\n\n  - [docs](http://x) and *more*  \n", "docs and more"),
            ("“引号”。", "引号"),
            ("", ""),
        ] {
            assert_eq!(clean_title(in_), want, "{in_:?}");
        }
        let long = "a".repeat(50);
        assert_eq!(clean_title(&long), "a".repeat(40) + "…");
    }
}
