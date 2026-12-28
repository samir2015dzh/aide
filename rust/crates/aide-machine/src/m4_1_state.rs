//! The machine's state of batch M4.1, quota warm-up and recovery (quotawarm, quotarecovery, quotareset, cachewarm).
//!
//! Held in `Machine::m4_1`; the batch fills this struct (its fields are
//! the Go `Machine` fields its files own) and touches no other batch's.

/// Batch M4.1's state.
#[derive(Default)]
pub(crate) struct State {}
