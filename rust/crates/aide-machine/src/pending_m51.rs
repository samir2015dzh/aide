//! Stand-ins for what M5.1 ports of `internal/agyignore`: the
//! .antigravityignore rules the kickoff pack's snapshot leaves out
//! (kickoff.rs). Before M5.1 no rules are read: nothing is left out but
//! .git and the rules' file. M5.1 removes this file.

/// `agyignore.FileName`.
pub(crate) const FILE_NAME: &str = ".antigravityignore";

/// `agyignore.Rules`.
#[derive(Clone, Debug, Default)]
pub(crate) struct Rules;

impl Rules {
    /// `Ignored`: rel (slash-separated, relative to the workspace) is left
    /// out.
    pub(crate) fn ignored(&self, _rel: &str, _is_dir: bool) -> bool {
        false
    }
}

/// `agyignore.Load`: the rules of the project and the workspace.
pub(crate) fn load(_project_path: &str, _work_dir: &str) -> Option<Rules> {
    None
}

/// `HasRules`: the project at path has an .antigravityignore (M5.1).
pub(crate) fn has_rules(_project_path: &str) -> bool {
    false
}
