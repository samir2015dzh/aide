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

#[allow(unused_imports)]
use aide_proto::aide::{machine::v1 as mv1, session::v1 as sv1};

// The calls of M3.2's, until it ports them (M1.5's dispatch calls them).
crate::services_m15::unported_rpcs! { "M3.2";
    unary rpc_deliver_message(sv1::DeliverMessageRequest) -> sv1::DeliverMessageResponse;
    unary rpc_check_room_members(mv1::CheckRoomMembersRequest) -> mv1::CheckRoomMembersResponse;
    unary rpc_pause_room(mv1::PauseRoomRequest) -> mv1::Room;
    unary rpc_resume_room(mv1::ResumeRoomRequest) -> mv1::Room;
    unary rpc_reveal_independent_round(mv1::RevealIndependentRoundRequest) -> mv1::Room;
}
