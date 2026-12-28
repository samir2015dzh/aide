//! The machine's state of batch M3.6, news, insights, PR, messages MCP, work (news, newsoutbox, insights, pullrequest, messagemcp, feed, work, receipts277).
//!
//! Held in `Machine::m3_6`; the batch fills this struct (its fields are
//! the Go `Machine` fields its files own) and touches no other batch's.

use std::sync::{Arc, Mutex};

/// Batch M3.6's state.
#[derive(Default)]
pub(crate) struct State {
    /// `Sessions.changeLog` (feed.go): the changes Watch resumes from; a
    /// test puts a new one in as aided starting again would.
    pub(crate) changes: Mutex<Arc<crate::feed::ChangeLog>>,
    /// `newsOut` (newsoutbox.go).
    pub(crate) news_out: crate::newsoutbox::NewsOutbox,
    /// `contacts` (news.go): the owner's contacts, kept for a minute.
    pub(crate) contacts: Mutex<crate::news::ContactBook>,
    /// `conn` (Machine.conn, link.go): the relay connection while there is
    /// one, with the number of its start, for what news and later batches
    /// send on it.
    pub(crate) conn: Mutex<Option<(u64, aide_peer::RelayConn)>>,
    /// `receiptPR` (machine.go): reads the pull request of a session's
    /// branch for its receipt; None: the sessions' PullRequest as the
    /// owner (a test's own otherwise).
    pub(crate) receipt_pr: Mutex<Option<crate::news::ReceiptPr>>,
}
