//! `antigravity.go`: Antigravity's own ways: its permission presets,
//! enforced by Aide's gate, its models' names and its sign-in state.
//!
//! First-class permission presets for Antigravity, aligned with DSH's
//! three-tier presets (工单 #111 升级补充). On the ACP wire Aide keeps
//! modeId="default" so Antigravity routes tool permissions through Aide's
//! gate, where the selected preset is enforced. A session started without a
//! mode gets the default it advertises (workspace-write), never a
//! pass-through (审计 C).
//!
//! Antigravity has no sandbox Aide can configure, so the presets are what
//! the gate can check: workspace-write takes edits inside the session's
//! workspace (symlinks resolved), and denies shell commands and network
//! fetches, which Aide cannot confine to the workspace or keep offline.
//! danger-full-access allows them. A denial stops a call only when the
//! agent asks permission for it; one the agent runs without asking is
//! reported, and its turn cancelled (`unasked_denied`).

use std::sync::{Arc, Mutex};

use crate::{Gate, Mode, live_preset_gate, preset_modes};

/// `antigravityDefaultMode`.
pub(crate) const DEFAULT_MODE: &str = crate::PRESET_WORKSPACE_WRITE;

/// `antigravityModes`: read-only, workspace-write, danger-full-access.
pub(crate) fn modes() -> Vec<Mode> {
    preset_modes()
}

/// `antigravityValidMode`: "" is the default.
pub(crate) fn valid_mode(mode: &str) -> bool {
    mode.is_empty() || modes().iter().any(|m| m.id == mode)
}

/// What an invalid mode is told.
pub(crate) const MODES_OFFERED: &str =
    "not offered by the agent (available: read-only, workspace-write, danger-full-access)";

/// `antigravityLiveGate`: the permission gate with the mode the session
/// has now, each call (工单 #170: a mode changed while it runs decides its
/// next call).
pub(crate) fn live_gate(mode: Arc<Mutex<String>>, work_dir: &str, next: Option<Gate>) -> Gate {
    live_preset_gate(move || or_default(&super::lock(&mode)), work_dir, next)
}

/// `antigravityPermissionGate`.
#[cfg(test)]
pub(crate) fn permission_gate(mode: &str, work_dir: &str, next: Option<Gate>) -> Gate {
    crate::preset_gate(&or_default(mode), work_dir, next)
}

fn or_default(mode: &str) -> String {
    if mode.is_empty() { DEFAULT_MODE.to_string() } else { mode.to_string() }
}

/// `antigravityModelLabel`: "Provider · model" (工单 #117): the provider
/// its group or id names, else the vendor its id infers; else its own
/// name, else its id.
pub(crate) fn model_label(id: &str, group: &str, name: &str) -> String {
    let prefix = super::config::provider_prefix(group, id);
    if !prefix.is_empty() {
        return format!("{prefix} · {}", super::config::model_parts(id).1);
    }
    let vendor = infer_model_vendor(id);
    if !vendor.is_empty() {
        return format!("{vendor} · {id}");
    }
    if !name.is_empty() { name.to_string() } else { id.to_string() }
}

/// `inferModelVendor`: the vendor a model id's family names ("" none).
pub(crate) fn infer_model_vendor(id: &str) -> &'static str {
    let l = id.trim().to_lowercase();
    let has = |ps: &[&str]| ps.iter().any(|p| l.starts_with(p));
    if has(&["gemini-", "gemini_", "gemma-"]) {
        "Google"
    } else if has(&["claude-", "claude_"]) {
        "Anthropic"
    } else if has(&["gpt-", "o1-", "o3-", "o4-", "codex-"]) {
        "OpenAI"
    } else if has(&["deepseek-"]) {
        "DeepSeek"
    } else {
        ""
    }
}

/// `antigravityAuthState`: what its settings say of its sign-in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AuthState {
    /// Missing, unreadable or malformed: a session decides (工单 #180).
    Unconfirmed,
    /// auth.type names a way to sign in.
    Configured,
    /// auth.type emptied: signed out (工单 #111).
    Unconfigured,
}

/// `antigravityAuthState`: <GEMINI_HOME, else ~/.gemini>/antigravity-acp/
/// settings.json, GEMINI_HOME as env (the check's) has it.
pub(crate) fn auth_state(env: &[String]) -> AuthState {
    let home = gemini_home(env);
    if home.is_empty() {
        return AuthState::Unconfirmed;
    }
    let file = aide_base::paths::join(&[&home, "antigravity-acp", "settings.json"]);
    let Ok(b) = std::fs::read(file) else { return AuthState::Unconfirmed };
    // As Go's encoding/json reads {"auth":{"type":…}}: null anywhere is
    // nothing said, another kind of value an error.
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(&b) else { return AuthState::Unconfirmed };
    let field = |v: &serde_json::Value, k: &str| -> Result<Option<serde_json::Value>, ()> {
        match v {
            serde_json::Value::Null => Ok(None),
            serde_json::Value::Object(m) => Ok(m.get(k).filter(|x| !x.is_null()).cloned()),
            _ => Err(()),
        }
    };
    let kind = match field(&v, "auth").and_then(|a| a.map_or(Ok(None), |a| field(&a, "type"))) {
        Err(()) => return AuthState::Unconfirmed,
        Ok(None) => String::new(),
        Ok(Some(serde_json::Value::String(s))) => s,
        Ok(Some(_)) => return AuthState::Unconfirmed,
    };
    if kind.is_empty() { AuthState::Unconfigured } else { AuthState::Configured }
}

/// The folder Antigravity's server keeps its own in: GEMINI_HOME as env
/// has it (the last one), else ~/.gemini; "" none known.
pub(crate) fn gemini_home(env: &[String]) -> String {
    let home = env.iter().rev().filter_map(|e| e.strip_prefix("GEMINI_HOME=")).find(|v| !v.is_empty());
    match home {
        Some(h) => h.to_string(),
        None => {
            let h = super::home_dir();
            if h.is_empty() { h } else { aide_base::paths::join(&[&h, ".gemini"]) }
        }
    }
}

#[cfg(all(test, unix))] // its agents are shell scripts, reached by links
pub(crate) mod tests;
