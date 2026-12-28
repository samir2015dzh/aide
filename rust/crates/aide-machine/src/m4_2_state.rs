//! The machine's state of batch M4.2, usage, accounts, logins and agent updates (claudeusage, accountusage, burnmonitor, agentaccounts, agentlogin, agentupdate).
//!
//! Held in `Machine::m4_2`; the batch fills this struct (its fields are
//! the Go `Machine` fields its files own) and touches no other batch's.

/// Batch M4.2's state.
#[derive(Default)]
pub(crate) struct State {}
