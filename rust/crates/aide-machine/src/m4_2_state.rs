//! The machine's state of batch M4.2, usage, accounts, logins and agent updates (claudeusage, accountusage, burnmonitor, agentaccounts, agentlogin, agentupdate).
//!
//! Held in `Machine::m4_2`; the batch fills this struct (its fields are
//! the Go `Machine` fields its files own) and touches no other batch's.
//!
//! What Go keeps under `n.mu` is under `mu` here. Lock order: the
//! machine's `mu` (Core) first, then this one; never the other way.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use aide_proto::aide::machine::v1::ClaudeUsage;

/// Batch M4.2's state.
#[derive(Default)]
pub(crate) struct State {
    /// What Go's `n.mu` guards of M4.2's (an `Arc`: an account's hold
    /// lets go of it on its own).
    pub(crate) mu: Arc<Mutex<Acc>>,
    /// `burnMon` (burnmonitor.rs).
    pub(crate) burn: Mutex<crate::burnmonitor::BurnMonitor>,
    /// The burn monitor's part of each live session (`live`'s
    /// unattended* and offTurn* fields), by session id.
    pub(crate) burn_live: Mutex<HashMap<String, crate::burnmonitor::LiveBurn>>,
    /// The plan-usage sources (`usageSrc`, `usageCLI`, `usageCache`).
    pub(crate) sources: Mutex<crate::claudeusage::Sources>,
}

/// M4.2's fields of Go's `Machine` that `n.mu` guards.
#[derive(Default)]
pub(crate) struct Acc {
    // agentaccounts.go
    /// `accounts`: each agent's accounts, by name.
    pub(crate) accounts: BTreeMap<String, crate::agentaccounts::AgentAccounts>,
    /// `accountGen`: each agent's account selects.
    pub(crate) account_gen: HashMap<String, u64>,
    /// `accountHolds`, `accountUses` (holdAccount).
    pub(crate) account_holds: HashMap<String, i64>,
    pub(crate) account_uses: HashMap<String, u64>,

    // claudeusage.go
    /// `usage`: the last Claude plan usage reading; `usageAt`, when;
    /// `usageFetch`, one is being fetched.
    pub(crate) usage: Option<ClaudeUsage>,
    pub(crate) usage_at: Option<SystemTime>,
    pub(crate) usage_fetch: bool,
    /// `usageNoCLI`: Claude Code versions without /usage outside a
    /// terminal ("<binary>@<version>").
    pub(crate) usage_no_cli: HashMap<String, bool>,
    /// `agentUsage`: the other agents' readings.
    pub(crate) agent_usage: HashMap<String, ClaudeUsage>,
    /// `usageClosed`: the machine closed; no more readings.
    pub(crate) usage_closed: bool,
    /// `sessionUsageTokens`, `eventUsageAt`, `eventUsageTimers`.
    pub(crate) session_usage_tokens: HashMap<String, u64>,
    pub(crate) event_usage_at: HashMap<String, SystemTime>,
    pub(crate) event_usage_timers: HashMap<String, tokio::task::AbortHandle>,

    // accountusage.go
    /// `acctReads`, `acctNoUsage`, `acctRound`.
    pub(crate) acct_reads: HashMap<String, crate::accountusage::AccountRead>,
    pub(crate) acct_no_usage: HashMap<String, bool>,
    pub(crate) acct_round: bool,
    /// Tests' `accountReadGap` and `accountOutEvery`.
    #[cfg(test)]
    pub(crate) acct_gap: Option<std::time::Duration>,
    #[cfg(test)]
    pub(crate) acct_out_every: Option<std::time::Duration>,

    // agentlogin.go
    /// `logins`: the sign-ins from Aide, by agent.
    pub(crate) logins: HashMap<String, crate::agentlogin::AgentLogin>,

    // agentupdate.go
    /// `releases`, `updating`.
    pub(crate) releases: HashMap<String, crate::agentupdate::ReleaseRead>,
    pub(crate) updating: HashSet<String>,
    /// A test's own `updateTimeout`.
    #[cfg(test)]
    pub(crate) update_timeout: Option<std::time::Duration>,
}
