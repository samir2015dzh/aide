//! The machine's state of batch M3.5, automations, hooks, questions, notify (automations, automationruns, hooks, questions, notify, autoallow).
//!
//! Held in `Machine::m3_5`; the batch fills this struct (its fields are
//! the Go `Machine` fields its files own) and touches no other batch's.

use std::sync::{Mutex, OnceLock};

/// Batch M3.5's state.
#[derive(Default)]
pub(crate) struct State {
    /// `notices` (notify.go): the push targets and the notices the relay
    /// has not taken.
    pub(crate) notices: Mutex<crate::notify::Notices>,
    /// `notices.hand`: a test's own way of handing the relay a notice.
    pub(crate) hand: Mutex<Option<crate::notify::Hand>>,
    /// `hooksBook` (hooks.go), read on first use.
    pub(crate) hooks: OnceLock<Mutex<crate::hooks::HookBook>>,
    /// `autos` (automations.go): the scheduler's state.
    pub(crate) autos: crate::automations::Autos,
}
