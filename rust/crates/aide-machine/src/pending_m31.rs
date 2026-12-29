//! Stand-in for what M3.1 (rooms I) ports: `moveRooms`, which gives an
//! agent that connected again its rooms back (工单 #234), and the rooms the
//! hooks (M3.5) put their events in.

use crate::machine::Machine;

impl Machine {
    /// `moveRooms`.
    pub(crate) fn move_rooms(&self) {}

    /// `roomBook().get` as the hooks (M3.5) read it: the name of a room
    /// this machine hosts, and whether it is a shadow conversation. No
    /// room is hosted here before M3.1.
    pub(crate) fn hook_room(&self, id: &str) -> crate::Result<(String, bool)> {
        Err(no_room(id))
    }

    /// `postRoomMessage` of a hook's event (hooks.go's hookPost): the id
    /// of the room's message it became.
    pub(crate) async fn post_hook_message(
        &self,
        req: mv1::PostRoomMessageRequest,
        _hook_name: &str,
        _ev: mv1::RoomHookEvent,
    ) -> crate::Result<String> {
        Err(no_room(&req.room_id))
    }
}

/// `roomBook.get`'s refusal.
fn no_room(id: &str) -> crate::Error {
    crate::sessions::reason(connectrpc::ErrorCode::NotFound, "room_not_found", format!("no room {id} here"), &[])
}

#[allow(unused_imports)]
use aide_proto::aide::{machine::v1 as mv1, session::v1 as sv1};

// The calls of M3.1's, until it ports them (M1.5's dispatch calls them).
crate::services_m15::unported_rpcs! { "M3.1";
    unary rpc_list_rooms(mv1::ListRoomsRequest) -> mv1::ListRoomsResponse;
    unary rpc_open_direct_room(mv1::OpenDirectRoomRequest) -> mv1::Room;
    unary rpc_list_room_messages(mv1::ListRoomMessagesRequest) -> mv1::ListRoomMessagesResponse;
    unary rpc_post_room_message(mv1::PostRoomMessageRequest) -> mv1::RoomMessage;
    unary rpc_create_room(mv1::CreateRoomRequest) -> mv1::Room;
    unary rpc_update_room(mv1::UpdateRoomRequest) -> mv1::Room;
    unary rpc_stop_room(mv1::StopRoomRequest) -> mv1::Room;
    unary rpc_mark_room_seen(mv1::MarkRoomSeenRequest) -> mv1::Room;
    unary rpc_delete_room(mv1::DeleteRoomRequest) -> mv1::DeleteRoomResponse;
    unary rpc_delete_room_message(mv1::DeleteRoomMessageRequest) -> mv1::DeleteRoomMessageResponse;
}
