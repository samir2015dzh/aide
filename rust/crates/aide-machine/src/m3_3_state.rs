//! The machine's state of batch M3.3, continue, fork, checkpoints, rollback (continue, fork, checkpoints, rollbackplan, inplacediff).
//!
//! Held in `Machine::m3_3`; the batch fills this struct (its fields are
//! the Go `Machine` fields its files own) and touches no other batch's.

/// Batch M3.3's state.
#[derive(Default)]
pub(crate) struct State {}
