//! The machine's state of batch M3.2, rooms II (rooms_modes, roomwatch, roomcheck, roommove, roomresend, letters).
//!
//! Held in `Machine::m3_2`; the batch fills this struct (its fields are
//! the Go `Machine` fields its files own) and touches no other batch's.

/// Batch M3.2's state.
#[derive(Default)]
pub(crate) struct State {}
