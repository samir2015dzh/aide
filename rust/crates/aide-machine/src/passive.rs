//! `passive.go`'s part that goes with the accounts (工单 #112, #180, #191):
//! what a session of an agent last showed of its sign-in, kept for each
//! account (agent_signin/<account key>), and the check that runs under an
//! account. (The models a check found, kept for a passive one, are not
//! ported yet: a passive check here shows what it found itself.)

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use aide_provider::{Check, Info, Provider, SignInSeen};
use serde::{Deserialize, Serialize};

use crate::Machine;
use crate::agentaccounts::AccountCheck;

/// `kAgentSignIn`: what a session of an agent last showed of its sign-in,
/// as a SignInSeen (JSON); the bare "in"/"out" earlier versions kept says
/// no more than that.
pub(crate) const K_AGENT_SIGN_IN: &str = "agent_signin/";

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

    /// `discover` under the account active now: what a check of the agent
    /// finds, and the account it ran under (the caller takes it only while
    /// still_locked). Its plan usage is taken into the usage sources'
    /// reading; an agent whose check cannot tell its sign-in shows what its
    /// last run here showed.
    pub(crate) async fn discover_as(&self, name: &str, p: &dyn Provider, on_purpose: bool) -> (Info, AccountCheck) {
        let c = self.account_now(name);
        let mut check = Check::default();
        if on_purpose {
            check = check.on_purpose();
        }
        if self.usage_on() {
            check = check.ask_usage();
        }
        let mut info = p.discover(check).await;
        if !self.still(&c) {
            // Another account was selected while it ran: what it found
            // may be either's, kept for neither (the caller drops it).
            return (info, c);
        }
        self.checked_usage(&c, &info);
        if info.available
            && info.login_unconfirmed
            && let Some(seen) = self.sign_in_kept(&c.key)
        {
            info.logged_in = seen.signed_in;
            info.login_unconfirmed = false;
            info.sign_in_seen = Some(seen);
        }
        (info, c)
    }
}
