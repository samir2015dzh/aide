//! The machine's state of batch M3.2, rooms II (rooms_modes, roomwatch, roomcheck, roommove, roomresend, letters).
//!
//! Held in `Machine::m3_2`; the batch fills this struct (its fields are
//! the Go `Machine` fields its files own) and touches no other batch's.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use crate::Result;
use crate::roomcheck::InboxReach;
use crate::rooms::BoxFuture;

/// `roomBook.states`: what the post office says of messages (tests set it).
pub(crate) type StatesHook = Arc<dyn Fn(Vec<String>) -> BoxFuture<Result<HashMap<String, String>>> + Send + Sync>;

/// `roomBook.reach`: what the post office says of an inbox (tests set it).
pub(crate) type ReachHook = Arc<dyn Fn(String) -> BoxFuture<Result<InboxReach>> + Send + Sync>;

/// Batch M3.2's state.
#[derive(Default)]
pub(crate) struct State {
    pub(crate) states: Mutex<Option<StatesHook>>,
    pub(crate) reach: Mutex<Option<ReachHook>>,
    /// `inboxWake`: tells the inbox's follower to try the messages it
    /// holds again now (the machine resumed).
    pub(crate) inbox_wake: tokio::sync::Notify,
}
