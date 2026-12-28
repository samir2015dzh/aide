//! The machine's state of batch M3.6, news, insights, PR, messages MCP, work (news, newsoutbox, insights, pullrequest, messagemcp, feed, work, receipts277).
//!
//! Held in `Machine::m3_6`; the batch fills this struct (its fields are
//! the Go `Machine` fields its files own) and touches no other batch's.

/// Batch M3.6's state.
#[derive(Default)]
pub(crate) struct State {}
