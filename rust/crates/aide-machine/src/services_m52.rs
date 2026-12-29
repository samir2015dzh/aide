//! M5.2's calls: the Antigravity app's conversations here (ListAntigravity
//! Sessions, ReadAntigravitySession, SearchAntigravitySessions; owner only)
//! and an Aide session's detailed stats (GetSessionStats), agysessions.rs.

use std::sync::Arc;

use aide_proto::aide::{machine::v1 as mv1, session::v1 as sv1};
use connectrpc::ErrorCode;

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
    pub(crate) async fn rpc_get_session_stats(
        self: &Arc<Self>,
        p: Principal,
        req: sv1::GetSessionStatsRequest,
    ) -> Result<sv1::AntigravitySessionStats> {
        self.sessions.session_stats(&p, &req.session_id).await
    }

    pub(crate) async fn rpc_list_antigravity_sessions(
        self: &Arc<Self>,
        p: Principal,
        _req: mv1::ListAntigravitySessionsRequest,
    ) -> Result<mv1::ListAntigravitySessionsResponse> {
        owner_only(&p)?;
        let n = self.clone();
        tokio::task::spawn_blocking(move || n.antigravity_sessions()).await.map_err(crate::plain)
    }

    pub(crate) async fn rpc_read_antigravity_session(
        self: &Arc<Self>,
        p: Principal,
        req: mv1::ReadAntigravitySessionRequest,
    ) -> Result<mv1::ReadAntigravitySessionResponse> {
        owner_only(&p)?;
        let n = self.clone();
        tokio::task::spawn_blocking(move || n.read_antigravity_session(&req))
            .await
            .unwrap_or_else(|e| Err(crate::plain(e)))
    }

    pub(crate) async fn rpc_search_antigravity_sessions(
        self: &Arc<Self>,
        p: Principal,
        req: mv1::SearchAntigravitySessionsRequest,
    ) -> Result<mv1::SearchAntigravitySessionsResponse> {
        owner_only(&p)?;
        let _ = self.sessions.sync(crate::writer::WriteOp::default()).await;
        let n = self.clone();
        tokio::task::spawn_blocking(move || n.search_antigravity_sessions(&req)).await.map_err(crate::plain)
    }
}
