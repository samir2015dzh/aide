//! M3.1's calls: the rooms (the admin service's, owner only).

use std::sync::Arc;

use aide_proto::aide::machine::v1 as mv1;
use connectrpc::ErrorCode;

use crate::sessions::{Principal, PrincipalKind};
use crate::{Machine, Result, cerr};

/// Go's `ownerOnly`.
fn owner_only(p: &Principal) -> Result<()> {
    if p.kind != PrincipalKind::Owner {
        return Err(cerr(ErrorCode::PermissionDenied, "owner only"));
    }
    Ok(())
}

impl Machine {
    pub(crate) async fn rpc_list_rooms(
        self: &Arc<Self>,
        p: Principal,
        _req: mv1::ListRoomsRequest,
    ) -> Result<mv1::ListRoomsResponse> {
        owner_only(&p)?;
        Ok(self.list_rooms())
    }

    pub(crate) async fn rpc_open_direct_room(
        self: &Arc<Self>,
        p: Principal,
        req: mv1::OpenDirectRoomRequest,
    ) -> Result<mv1::Room> {
        owner_only(&p)?;
        self.open_direct_room(&req.client_id)
    }

    pub(crate) async fn rpc_list_room_messages(
        self: &Arc<Self>,
        p: Principal,
        req: mv1::ListRoomMessagesRequest,
    ) -> Result<mv1::ListRoomMessagesResponse> {
        owner_only(&p)?;
        self.list_room_messages(&req)
    }

    pub(crate) async fn rpc_post_room_message(
        self: &Arc<Self>,
        p: Principal,
        req: mv1::PostRoomMessageRequest,
    ) -> Result<mv1::RoomMessage> {
        owner_only(&p)?;
        self.post_room_message(req).await
    }

    pub(crate) async fn rpc_create_room(
        self: &Arc<Self>,
        p: Principal,
        req: mv1::CreateRoomRequest,
    ) -> Result<mv1::Room> {
        owner_only(&p)?;
        self.create_room(&req)
    }

    pub(crate) async fn rpc_update_room(
        self: &Arc<Self>,
        p: Principal,
        req: mv1::UpdateRoomRequest,
    ) -> Result<mv1::Room> {
        owner_only(&p)?;
        self.update_room(&req)
    }

    pub(crate) async fn rpc_stop_room(self: &Arc<Self>, p: Principal, req: mv1::StopRoomRequest) -> Result<mv1::Room> {
        owner_only(&p)?;
        self.stop_room(&req.room_id)
    }

    pub(crate) async fn rpc_mark_room_seen(
        self: &Arc<Self>,
        p: Principal,
        req: mv1::MarkRoomSeenRequest,
    ) -> Result<mv1::Room> {
        owner_only(&p)?;
        self.mark_room_seen(&req.room_id)
    }

    pub(crate) async fn rpc_delete_room(
        self: &Arc<Self>,
        p: Principal,
        req: mv1::DeleteRoomRequest,
    ) -> Result<mv1::DeleteRoomResponse> {
        owner_only(&p)?;
        self.delete_room(&req.room_id)?;
        Ok(mv1::DeleteRoomResponse::default())
    }

    pub(crate) async fn rpc_delete_room_message(
        self: &Arc<Self>,
        p: Principal,
        req: mv1::DeleteRoomMessageRequest,
    ) -> Result<mv1::DeleteRoomMessageResponse> {
        owner_only(&p)?;
        self.delete_room_message(&req.room_id, &req.message_id)?;
        Ok(mv1::DeleteRoomMessageResponse::default())
    }

    pub(crate) async fn rpc_pause_room(
        self: &Arc<Self>,
        p: Principal,
        req: mv1::PauseRoomRequest,
    ) -> Result<mv1::Room> {
        owner_only(&p)?;
        self.pause_room(&req.room_id)
    }

    pub(crate) async fn rpc_resume_room(
        self: &Arc<Self>,
        p: Principal,
        req: mv1::ResumeRoomRequest,
    ) -> Result<mv1::Room> {
        owner_only(&p)?;
        self.resume_room(&req.room_id).await
    }

    pub(crate) async fn rpc_reveal_independent_round(
        self: &Arc<Self>,
        p: Principal,
        req: mv1::RevealIndependentRoundRequest,
    ) -> Result<mv1::Room> {
        owner_only(&p)?;
        self.reveal_independent_round(&req.room_id)
    }
}
