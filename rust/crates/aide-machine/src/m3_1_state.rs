//! The machine's state of batch M3.1, rooms I (rooms.go): the rooms book and its members, charter and rounds.
//!
//! Held in `Machine::m3_1`; the batch fills this struct (its fields are
//! the Go `Machine` fields its files own) and touches no other batch's.

/// Batch M3.1's state.
#[derive(Default)]
pub(crate) struct State {}
