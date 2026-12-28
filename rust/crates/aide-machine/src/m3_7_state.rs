//! The machine's state of batch M3.7, held, todos, CLI sessions and the small features (held, herlegacy, todos, clisessions, miniassistant, sessiontools, resources, setup, erase, projectmerge, ignore).
//!
//! Held in `Machine::m3_7`; the batch fills this struct (its fields are
//! the Go `Machine` fields its files own) and touches no other batch's.

/// Batch M3.7's state.
#[derive(Default)]
pub(crate) struct State {}
