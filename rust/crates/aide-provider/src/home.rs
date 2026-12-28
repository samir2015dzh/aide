//! `home.go`: the folder a coding agent keeps its own sign-in and settings
//! in, when the owner chose one of its accounts in Aide (工单 #191,
//! docs/agent-accounts.md).

use std::sync::RwLock;

/// `Home`: the folder an agent is told by an environment variable (Claude
/// Code's CLAUDE_CONFIG_DIR, Codex's CODEX_HOME, Antigravity's
/// GEMINI_HOME); it writes its sign-in there itself. Aide never reads,
/// copies or moves what it writes. The default is none: the agent's normal
/// home, as without accounts.
///
/// It applies to what the provider runs on its own (its check, its
/// sign-in, its models, its plan usage); a session is given its account's
/// folder by the machine, in StartSpec::env, so one keeps the account it
/// started with.
#[derive(Debug, Default)]
pub struct Home {
    dir: RwLock<String>,
}

impl Home {
    /// `SetHome`: the folder from the next process on ("" the agent's own).
    pub fn set_home(&self, dir: &str) {
        *self.dir.write().unwrap_or_else(|p| p.into_inner()) = dir.to_string();
    }

    /// `HomeDir`: the folder set, "" for none.
    pub fn home_dir(&self) -> String {
        self.dir.read().unwrap_or_else(|p| p.into_inner()).clone()
    }

    /// `WithHome`: env with `name=<the folder>` added, when one is set: added
    /// last, it wins over one env already has.
    pub fn with_home(&self, env: &[String], name: &str) -> Vec<String> {
        let mut out = env.to_vec();
        let d = self.home_dir();
        if !d.is_empty() && !name.is_empty() {
            out.push(format!("{name}={d}"));
        }
        out
    }
}

/// `Homed`: a provider whose agent can be pointed at another folder
/// (Home). home_var names the variable it reads the folder from; "" when
/// this one takes none.
pub trait Homed: Send + Sync {
    fn home_var(&self) -> String;
    fn set_home(&self, dir: &str);
    fn home_dir(&self) -> String;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home() {
        let h = Home::default();
        let env = vec!["A=1".to_string()];
        assert_eq!(h.home_dir(), "");
        assert_eq!(h.with_home(&env, "CODEX_HOME"), env, "no folder: env as it was");
        h.set_home("/accounts/work");
        assert_eq!(h.home_dir(), "/accounts/work");
        let got = h.with_home(&["CODEX_HOME=/old".to_string()], "CODEX_HOME");
        assert_eq!(got, vec!["CODEX_HOME=/old", "CODEX_HOME=/accounts/work"], "added last, it wins");
        assert_eq!(h.with_home(&env, ""), env, "an agent that takes no folder");
        h.set_home("");
        assert_eq!(h.with_home(&env, "CODEX_HOME"), env);
    }
}
