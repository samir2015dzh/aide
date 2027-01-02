//! M3.3's calls: ForkSession (fork.rs), StartSideChat and GetSideChat
//! (sidechat.rs), ListCheckpoints and
//! ClearCheckpoints (checkpoints.rs) of the session service, and the
//! Continue On calls of the admin service (continues.rs), owner only.

use std::sync::Arc;

use aide_proto::aide::machine::v1 as mv1;
use aide_proto::aide::session::v1 as sv1;
use buffa::MessageField;
use connectrpc::ErrorCode;

use crate::services_m15::Sender;
use crate::sessions::{Principal, PrincipalKind};
use crate::{Machine, Result, cerr};

/// Go's `connect.NewError(CodePermissionDenied, "owner only")`.
fn owner_only(p: &Principal) -> Result<()> {
    if p.kind != PrincipalKind::Owner {
        return Err(cerr(ErrorCode::PermissionDenied, "owner only"));
    }
    Ok(())
}

impl Machine {
    pub(crate) async fn rpc_fork_session(
        self: &Arc<Self>,
        p: Principal,
        req: sv1::ForkSessionRequest,
    ) -> Result<sv1::Session> {
        self.sessions.fork(&p, &req).await
    }

    pub(crate) async fn rpc_start_side_chat(
        self: &Arc<Self>,
        p: Principal,
        req: sv1::StartSideChatRequest,
    ) -> Result<sv1::Session> {
        owner_only(&p)?;
        self.sessions.start_side_chat(&p, &req).await
    }

    pub(crate) async fn rpc_get_side_chat(
        self: &Arc<Self>,
        p: Principal,
        req: sv1::GetSideChatRequest,
    ) -> Result<sv1::GetSideChatResponse> {
        owner_only(&p)?;
        self.sessions.get_side_chat(&p, &req.session_id)
    }

    pub(crate) async fn rpc_list_checkpoints(
        self: &Arc<Self>,
        p: Principal,
        req: sv1::ListCheckpointsRequest,
    ) -> Result<sv1::ListCheckpointsResponse> {
        self.sessions.list_checkpoints(&p, &req.session_id).await
    }

    pub(crate) async fn rpc_clear_checkpoints(
        self: &Arc<Self>,
        p: Principal,
        req: sv1::ClearCheckpointsRequest,
    ) -> Result<sv1::ClearCheckpointsResponse> {
        self.sessions.clear_checkpoints(&p, &req.session_id, req.keep_latest).await
    }

    pub(crate) async fn rpc_prepare_continue(
        self: &Arc<Self>,
        p: Principal,
        req: mv1::PrepareContinueRequest,
    ) -> Result<mv1::PrepareContinueResponse> {
        owner_only(&p)?;
        self.sessions.prepare_continue(&p, &req).await
    }

    pub(crate) async fn rpc_check_continue(
        self: &Arc<Self>,
        p: Principal,
        req: mv1::CheckContinueRequest,
    ) -> Result<mv1::CheckContinueResponse> {
        owner_only(&p)?;
        self.sessions.check_continue(&req).await
    }

    pub(crate) async fn rpc_read_continue_bundle(
        self: Arc<Self>,
        p: Principal,
        req: mv1::ReadContinueBundleRequest,
        tx: Sender<mv1::ContinueChunk>,
    ) -> Result<()> {
        owner_only(&p)?;
        self.sessions.read_continue(&req, &tx).await
    }

    pub(crate) async fn rpc_finish_continue(
        self: &Arc<Self>,
        p: Principal,
        req: mv1::FinishContinueRequest,
    ) -> Result<mv1::FinishContinueResponse> {
        owner_only(&p)?;
        let s = self.sessions.finish_continue(&p, &req).await?;
        Ok(mv1::FinishContinueResponse { session: MessageField::some(s), ..Default::default() })
    }

    pub(crate) async fn rpc_abort_continue(
        self: &Arc<Self>,
        p: Principal,
        req: mv1::AbortContinueRequest,
    ) -> Result<mv1::AbortContinueResponse> {
        owner_only(&p)?;
        let id = self.sessions.abort_continue(&req.continue_id).await?;
        Ok(mv1::AbortContinueResponse { session_id: id, ..Default::default() })
    }

    pub(crate) async fn rpc_receive_continue(
        self: &Arc<Self>,
        p: Principal,
        reqs: connectrpc::InboundStream<mv1::ContinueChunk>,
    ) -> Result<mv1::ReceiveContinueResponse> {
        owner_only(&p)?;
        use futures_util::StreamExt as _;
        let reqs = reqs.map(|r| r.map(|m| m.to_owned_message())).boxed();
        let s = self.sessions.receive_continue(&p, reqs).await?;
        Ok(mv1::ReceiveContinueResponse { session: MessageField::some(s), ..Default::default() })
    }
}
