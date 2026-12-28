//! The machine's state of batch M3.5, automations, hooks, questions, notify (automations, automationruns, hooks, questions, notify, autoallow).
//!
//! Held in `Machine::m3_5`; the batch fills this struct (its fields are
//! the Go `Machine` fields its files own) and touches no other batch's.

/// Batch M3.5's state.
#[derive(Default)]
pub(crate) struct State {}
