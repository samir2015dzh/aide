//! `accountread.go`: asking an agent of one of its accounts.

use async_trait::async_trait;

use crate::{Check, PlanUsage};

/// `AccountReader`: a coding agent that takes accounts (Homed) and can be
/// asked of one of them apart from the one its checks run with (工单
/// #294): home is that account's folder ("" the agent's normal one), given
/// to what it runs for this alone, never set on the provider (Home), so its
/// checks, sign-in and sessions go on with the active account. What it says
/// is only what the agent itself says; no credential is read.
#[async_trait]
pub trait AccountReader: Send + Sync {
    /// `ReadAccount`: asks the agent at home whether it is signed in and as
    /// whom and, when usage and it is signed in, its plan usage. version is
    /// the agent's version as its last check found it ("" unknown).
    async fn read_account(&self, check: Check, home: &str, version: &str, usage: bool) -> AccountReading;
}

/// `AccountReading`: what an agent said of one of its accounts. told: it
/// said whether it is signed in (signed_in); r#as: the account as it names
/// it, "" none named. usage: its plan usage, None when not asked (not
/// signed in, or the machine reads it another way: Claude Code's,
/// docs/claude-usage.md).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AccountReading {
    pub signed_in: bool,
    pub told: bool,
    pub r#as: String,
    pub usage: Option<PlanUsage>,
}
