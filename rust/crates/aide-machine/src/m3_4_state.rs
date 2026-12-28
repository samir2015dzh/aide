//! The machine's state of batch M3.4, workspace, rescue, handoff, restart (workspace, workspacereq, rescue, handoff, restart, archivesync).
//!
//! Held in `Machine::m3_4`; the batch fills this struct (its fields are
//! the Go `Machine` fields its files own) and touches no other batch's.

use std::collections::HashMap;
use std::sync::Mutex;

/// Batch M3.4's state.
#[derive(Default)]
pub(crate) struct State {
    /// `wsReqs`: the managed workspaces' requests (workspacereq.rs).
    pub(crate) ws_reqs: Mutex<crate::workspacereq::Requests>,
    /// `archives`: what each agent's app said at the last look (archivesync.rs).
    pub(crate) archives: Mutex<ArchiveSync>,
}

/// `archiveSync`: provider ref → archived in its app, at the last look;
/// read: archive-sync.json was read.
#[derive(Default)]
pub(crate) struct ArchiveSync {
    pub(crate) seen: HashMap<String, bool>,
    pub(crate) read: bool,
}
