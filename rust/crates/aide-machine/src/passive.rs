//! Passive checks (工单 #112): a coding agent's models are
//! known only by starting it (Claude Code's initialize, `codex
//! app-server`). Only a check the owner asks for on purpose does that, or
//! one for an agent never asked before, or for a version of it never
//! asked; what it found is kept for each account (agent_models/<account
//! key>), and every other check shows that, starting nothing. Beside it,
//! what a session of an agent last showed of its sign-in (agent_signin/<account
//! key>, 工单 #180, #191).

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use aide_cli::json::Json;
use aide_provider::{Check, Info, Model, Provider, Settings, SignInSeen};
use serde::{Deserialize, Serialize};

use crate::Machine;
use crate::agentaccounts::AccountCheck;
use crate::defaults::{KeptOffers, model_json, settings_json};

/// `kAgentSignIn`: what a session of an agent last showed of its sign-in,
/// as a SignInSeen (JSON); the bare "in"/"out" earlier versions kept says
/// no more than that.
pub(crate) const K_AGENT_SIGN_IN: &str = "agent_signin/";

/// `kAgentModels`.
pub(crate) const K_AGENT_MODELS: &str = "agent_models/";

/// `keptModels`: what the last check that asked an agent for its models
/// found, for the version it then was.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct KeptModels {
    pub(crate) version: String,
    pub(crate) models: Vec<Model>,
    pub(crate) own: Settings,
    pub(crate) all_models: bool,
}

impl KeptModels {
    /// Go's `json.Marshal(keptModels{…})`.
    fn to_json(&self) -> String {
        let models: Vec<Json> = self.models.iter().map(model_json).collect();
        crate::go_json(&aide_cli::obj! {
            "Version" => self.version.as_str(),
            "Models" => if models.is_empty() { Json::Null } else { Json::Arr(models) },
            "Own" => settings_json(&self.own),
            "AllModels" => self.all_models,
        })
    }

    /// Go's `json.Unmarshal` into a keptModels: its models and settings are
    /// written as kept offers' are.
    fn from_json(b: &[u8]) -> Option<KeptModels> {
        let o = KeptOffers::from_json(b)?.offers;
        let v: serde_json::Value = serde_json::from_slice(b).ok()?;
        Some(KeptModels {
            version: v["Version"].as_str().unwrap_or_default().into(),
            models: o.models,
            own: o.own,
            all_models: v["AllModels"].as_bool().unwrap_or_default(),
        })
    }
}

#[derive(Serialize, Deserialize)]
struct SeenJson {
    #[serde(default, rename = "in")]
    signed_in: bool,
    #[serde(default)]
    at: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    why: String,
}

impl Machine {
    /// `signInKept`: what the last run of the agent here showed of its
    /// sign-in. A bare "out" kept by an earlier version is no evidence (工单
    /// #180); a bare "in" stands.
    pub(crate) fn sign_in_kept(&self, key: &str) -> Option<SignInSeen> {
        let b = self.st.get(&format!("{K_AGENT_SIGN_IN}{key}")).ok().flatten().unwrap_or_default();
        match b.as_slice() {
            b"" | b"out" => None,
            b"in" => Some(SignInSeen { signed_in: true, at: None, why: String::new() }),
            b => {
                let j: SeenJson = serde_json::from_slice(b).ok()?;
                let at = if j.at.is_empty() || j.at.starts_with("0001-01-01T00:00:00") {
                    None
                } else {
                    crate::parse_go_time(&j.at)
                };
                Some(SignInSeen { signed_in: j.signed_in, at, why: j.why })
            }
        }
    }

    /// `sawSignIn`: keeps what a session of the agent (its account key)
    /// showed of its sign-in, when, and what it said failing "not signed
    /// in" (why).
    pub(crate) fn saw_sign_in_kept(&self, key: &str, signed_in: bool, why: &str) -> SignInSeen {
        if let Some(old) = self.sign_in_kept(key)
            && signed_in
            && old.signed_in
            && old.at.is_some()
        {
            return old; // signed in since then: no write per turn
        }
        let now = SystemTime::now();
        let secs = now.duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let at = UNIX_EPOCH + Duration::from_secs(secs);
        let seen = SignInSeen { signed_in, at: Some(at), why: why.into() };
        let j = SeenJson { signed_in, at: crate::go_time_json(at), why: why.into() };
        let b = serde_json::to_vec(&j).unwrap_or_default();
        if let Err(e) = self.st.set(&format!("{K_AGENT_SIGN_IN}{key}"), &b) {
            self.warn(
                "keeping what a session showed of an agent's sign-in",
                &[("agent", key.into()), ("err", crate::go_text(&e))],
            );
        }
        seen
    }

    /// Forgets what a session showed of an agent's sign-in, where its own check now says otherwise.
    fn outdated_sign_in(&self, key: &str, signed_in: bool) {
        if self.sign_in_kept(key).is_some_and(|seen| seen.signed_in != signed_in)
            && let Err(e) = self.st.delete(&format!("{K_AGENT_SIGN_IN}{key}"))
        {
            self.warn(
                "forgetting what a session showed of an agent's sign-in",
                &[("agent", key.into()), ("err", crate::go_text(&e))],
            );
        }
    }

    /// `discover` checks the coding agent name: passively unless
    /// on_purpose, then with what was kept of its models; asking it (once)
    /// when nothing was kept for it, or for another version than it now is.
    /// What is kept is the active account's (工单 #191): another's models or
    /// sign-in never stand for it. Also told: the account it ran under; the
    /// caller takes the info only while still_locked, and one selected
    /// meanwhile has its own check.
    pub(crate) async fn discover_as(&self, name: &str, p: &dyn Provider, on_purpose: bool) -> (Info, AccountCheck) {
        let c = self.account_now(name);
        let kept = self.kept_for(&c.key);
        let mut check = Check::default();
        if on_purpose || kept.is_none() {
            check = check.on_purpose();
        }
        // Reading plan usage here, a check that starts the agent asks it
        // that too (工单 #143), taken into the one reading.
        if self.usage_on() {
            check = check.ask_usage();
        }
        let mut info = p.discover(check).await;
        if info.models_skipped && info.available && kept.as_ref().is_none_or(|k| k.version != info.version) {
            info = p.discover(check.on_purpose()).await; // a version never asked: once
        }
        if !self.still(&c) {
            // Another account was selected while it ran: what it found may
            // be either's, kept for neither (the caller drops it).
            return (info, c);
        }
        self.checked_usage(&c, &info);
        if info.available && info.models_skipped {
            let k = kept.unwrap_or_default();
            info.models = k.models;
            info.own = k.own;
            info.all_models = k.all_models;
        } else if info.available {
            let k = KeptModels {
                version: info.version.clone(),
                models: info.models.clone(),
                own: info.own.clone(),
                all_models: info.all_models,
            };
            self.keep(&c.key, k);
        }
        if info.available
            && info.login_unconfirmed
            && let Some(seen) = self.sign_in_kept(&c.key)
        {
            info.logged_in = seen.signed_in;
            info.login_unconfirmed = false;
            info.sign_in_seen = Some(seen);
        }
        // What the check itself told ends what an earlier session showed otherwise: a later check that cannot tell is
        // not to bring that back.
        if info.available && !info.login_unconfirmed && info.sign_in_seen.is_none() {
            self.outdated_sign_in(&c.key, info.logged_in);
        }
        // One check alone does not decide what shows (工单 #201).
        (self.steadied(name, &c.key, info, on_purpose), c)
    }

    /// `keptFor`: what was kept for key (account_key: an agent's name, or
    /// its name and an account's id).
    pub(crate) fn kept_for(&self, key: &str) -> Option<KeptModels> {
        if let Some(k) = self.mu.lock().unwrap().kept.get(key) {
            return Some(k.clone());
        }
        let b = self.st.get(&format!("{K_AGENT_MODELS}{key}")).ok().flatten()?;
        let k = KeptModels::from_json(&b)?;
        self.mu.lock().unwrap().kept.insert(key.into(), k.clone());
        Some(k)
    }

    pub(crate) fn keep(&self, key: &str, k: KeptModels) {
        let b = k.to_json();
        self.mu.lock().unwrap().kept.insert(key.into(), k);
        if let Err(e) = self.st.set(&format!("{K_AGENT_MODELS}{key}"), b.as_bytes()) {
            self.warn("keeping an agent's models", &[("agent", key.into()), ("err", crate::go_text(&e))]);
        }
    }
}

#[cfg(test)]
#[path = "passive_tests.rs"]
mod tests;
