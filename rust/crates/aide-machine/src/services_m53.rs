//! M5.3's calls: DSH's own sessions here (ListDSHSessions, ReadDSHSession;
//! the owner's and, within its grant, an agent's), taking one over
//! (SetDSHTakeover, SendDSHMessage, DSHSessionOptions, InterruptDSHSession)
//! and the Aide plugin in DSH Desktop (PrepareDSHBridge, InstallDSHBridge):
//! dshsessions.rs, dshtakeover.rs, dshinstall.rs.

use std::sync::Arc;

use aide_proto::aide::machine::v1 as mv1;
use connectrpc::ErrorCode;

use crate::sessions::{Principal, PrincipalKind};
use crate::{Machine, Result, cerr};

/// Go's `ownerOnly` / `connect.NewError(CodePermissionDenied, "owner only")`.
fn owner_only(p: &Principal) -> Result<()> {
    if p.kind != PrincipalKind::Owner {
        return Err(cerr(ErrorCode::PermissionDenied, "owner only"));
    }
    Ok(())
}

fn joined<T>(r: std::result::Result<Result<T>, tokio::task::JoinError>) -> Result<T> {
    r.unwrap_or_else(|e| Err(crate::plain(e)))
}

impl Machine {
    // The owner's (adminService).

    pub(crate) async fn rpc_list_dsh_sessions(
        self: &Arc<Self>,
        p: Principal,
        _req: mv1::ListDSHSessionsRequest,
    ) -> Result<mv1::ListDSHSessionsResponse> {
        owner_only(&p)?;
        self.dsh_sessions_owner().await
    }

    pub(crate) async fn rpc_read_dsh_session(
        self: &Arc<Self>,
        p: Principal,
        req: mv1::ReadDSHSessionRequest,
    ) -> Result<mv1::ReadDSHSessionResponse> {
        owner_only(&p)?;
        let n = self.clone();
        joined(tokio::task::spawn_blocking(move || n.read_dsh_session(&req, None)).await)
    }

    pub(crate) async fn rpc_set_dsh_takeover(
        self: &Arc<Self>,
        p: Principal,
        req: mv1::SetDSHTakeoverRequest,
    ) -> Result<mv1::SetDSHTakeoverResponse> {
        owner_only(&p)?;
        self.set_dsh_takeover(&req)
    }

    pub(crate) async fn rpc_send_dsh_message(
        self: &Arc<Self>,
        p: Principal,
        req: mv1::SendDSHMessageRequest,
    ) -> Result<mv1::SendDSHMessageResponse> {
        owner_only(&p)?;
        self.send_dsh_message(&req, &p).await
    }

    pub(crate) async fn rpc_dsh_session_options(
        self: &Arc<Self>,
        p: Principal,
        req: mv1::DSHSessionOptionsRequest,
    ) -> Result<mv1::DSHSessionOptionsResponse> {
        owner_only(&p)?;
        self.dsh_session_options(&req.session_id).await
    }

    pub(crate) async fn rpc_interrupt_dsh_session(
        self: &Arc<Self>,
        p: Principal,
        req: mv1::InterruptDSHSessionRequest,
    ) -> Result<mv1::InterruptDSHSessionResponse> {
        owner_only(&p)?;
        self.interrupt_dsh_session(&req).await
    }

    pub(crate) async fn rpc_dsh_session_queue(
        self: &Arc<Self>,
        p: Principal,
        req: mv1::DSHSessionQueueRequest,
    ) -> Result<mv1::DSHSessionQueueResponse> {
        owner_only(&p)?;
        self.dsh_session_queue(&req).await
    }

    pub(crate) async fn rpc_update_dsh_queue(
        self: &Arc<Self>,
        p: Principal,
        req: mv1::UpdateDSHQueueRequest,
    ) -> Result<mv1::DSHSessionQueueResponse> {
        owner_only(&p)?;
        self.update_dsh_queue(&req).await
    }

    pub(crate) async fn rpc_prepare_dsh_bridge(
        self: &Arc<Self>,
        p: Principal,
        _req: mv1::PrepareDSHBridgeRequest,
    ) -> Result<mv1::PrepareDSHBridgeResponse> {
        owner_only(&p)?;
        self.prepare_dsh_bridge()
    }

    pub(crate) async fn rpc_install_dsh_bridge(
        self: &Arc<Self>,
        p: Principal,
        _req: mv1::InstallDSHBridgeRequest,
    ) -> Result<mv1::InstallDSHBridgeResponse> {
        owner_only(&p)?;
        self.install_dsh_bridge().await
    }

    // An agent's, within its grant (machineService): it sends to a DSH
    // session only one it may read that the owner took over; its messages
    // show as its own. It can't turn takeover on, nor stop a turn.

    pub(crate) async fn rpc_machine_list_dsh_sessions(
        self: &Arc<Self>,
        p: Principal,
        _req: mv1::ListDSHSessionsRequest,
    ) -> Result<mv1::ListDSHSessionsResponse> {
        let n = self.clone();
        joined(
            tokio::task::spawn_blocking(move || match n.dsh_visible(&p)? {
                None => Ok(mv1::ListDSHSessionsResponse::default()),
                Some(v) => n.dsh_sessions(&*v),
            })
            .await,
        )
    }

    pub(crate) async fn rpc_machine_read_dsh_session(
        self: &Arc<Self>,
        p: Principal,
        req: mv1::ReadDSHSessionRequest,
    ) -> Result<mv1::ReadDSHSessionResponse> {
        let n = self.clone();
        joined(
            tokio::task::spawn_blocking(move || match n.dsh_visible(&p)? {
                None => Err(cerr(
                    ErrorCode::NotFound,
                    format!("DSH has no session {} here", aide_base::goquote::quote(&req.session_id)),
                )),
                Some(v) => n.read_dsh_session(&req, Some(&*v)),
            })
            .await,
        )
    }

    pub(crate) async fn rpc_machine_send_dsh_message(
        self: &Arc<Self>,
        p: Principal,
        req: mv1::SendDSHMessageRequest,
    ) -> Result<mv1::SendDSHMessageResponse> {
        self.dsh_agent_may(&p, &req.session_id)?;
        self.send_dsh_message(&req, &p).await
    }

    pub(crate) async fn rpc_machine_dsh_session_options(
        self: &Arc<Self>,
        p: Principal,
        req: mv1::DSHSessionOptionsRequest,
    ) -> Result<mv1::DSHSessionOptionsResponse> {
        self.dsh_agent_may(&p, &req.session_id)?;
        self.dsh_session_options(&req.session_id).await
    }
}
