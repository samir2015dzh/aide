//! The machine's state of batch M4.1, quota warm-up and recovery (quotawarm, quotarecovery, quotareset, cachewarm).
//!
//! Held in `Machine::m4_1`; the batch fills this struct (its fields are
//! the Go `Machine` fields its files own) and touches no other batch's.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// Batch M4.1's state.
#[derive(Default)]
pub(crate) struct State {
    /// The warm-up turn under way of each session warming its prompt
    /// cache (`live.warmTurn`, cachewarm.rs).
    pub(crate) warm_turns: Mutex<HashMap<String, Arc<crate::cachewarm::WarmupCapture>>>,
    /// `n.qr` (quotarecovery.rs).
    pub(crate) qr: Mutex<crate::quotarecovery::Qr>,
    /// `n.qw` (quotawarm.rs).
    pub(crate) qw: Mutex<crate::quotawarm::Qw>,
}
