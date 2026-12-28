//! Stand-ins for what M3.2 (rooms II, roomwatch.go) ports: asking the post
//! office what became of messages (`Machine.messageStates`), which the
//! receipts' acknowledgements (receiptack.rs) ask. Before M3.2 the machine
//! cannot ask: the receipts are asked after again later. M3.2 removes this
//! file.

use std::collections::HashMap;

use crate::{Machine, Result, plain};

impl Machine {
    /// `messageStates`: what became of messages ids ("handled", "refused",
    /// ...), by id.
    pub(crate) async fn message_states(&self, _ids: &[String]) -> Result<HashMap<String, String>> {
        Err(plain("not connected to the relay"))
    }
}

/// `turnEnded`'s acknowledgement (chains.go): the messages from the post
/// office a session's turn took are acknowledged handled, over the relay
/// connection the batch with the post office's client keeps (M3.2). Before
/// it they are let go.
pub(crate) fn ack_handled(_n: &Machine, _session: &str, _ids: Vec<String>) {}
