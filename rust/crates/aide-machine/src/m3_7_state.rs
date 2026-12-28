//! The machine's state of batch M3.7, held, todos, CLI sessions and the small features (held, herlegacy, todos, clisessions, miniassistant, sessiontools, resources, setup, erase, projectmerge, ignore).
//!
//! Held in `Machine::m3_7`; the batch fills this struct (its fields are
//! the Go `Machine` fields its files own) and touches no other batch's.

/// Batch M3.7's state.
#[derive(Default)]
pub(crate) struct State {
    /// `watchMu`, `watchers`: the WatchSessions streams (sessionlist.rs).
    pub(crate) watchers: crate::sessionlist::Watchers,
    /// `tools`: the sessions' tools socket and tokens (sessiontools.rs).
    pub(crate) tools: crate::sessiontools::ToolsState,
    /// `heldMu`: the held messages' queue changes one at a time (held.rs).
    pub(crate) held_mu: std::sync::Mutex<()>,
    /// The owner's information boundary the held messages are checked
    /// against: the contact book's checker (news.go, M3.6, keeps it).
    pub(crate) boundary: std::sync::Mutex<Option<std::sync::Arc<aide_cli::boundary::Checker>>>,
}
