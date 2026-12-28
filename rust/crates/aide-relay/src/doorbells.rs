//! `doorbells.go`: doorbells are the MCP gateway's, which keeps them with
//! their keys in its vault. The relay hands their calls to it; without it,
//! they are refused Unimplemented.

use std::sync::Arc;

use aide_proto::aide::relay::v1::*;
use connectrpc::{ConnectError, ErrorCode};

use crate::rpc::{Call, errf};
use crate::server::Server;

fn no_doorbells() -> ConnectError {
    errf(ErrorCode::Unimplemented, "this relay keeps no doorbells: it runs without the MCP gateway")
}

/// The gateway's error, as the relay answers it.
pub(crate) fn connect_error(e: aide_mcpgw::CallError) -> ConnectError {
    use aide_mcpgw::CallCode as C;
    let code = match e.code {
        C::InvalidArgument => ErrorCode::InvalidArgument,
        C::NotFound => ErrorCode::NotFound,
        C::ResourceExhausted => ErrorCode::ResourceExhausted,
        C::FailedPrecondition => ErrorCode::FailedPrecondition,
        C::AlreadyExists => ErrorCode::AlreadyExists,
        C::Plain => ErrorCode::Unknown,
    };
    errf(code, e.message)
}

/// `ownerDoorbells`: the doorbells, for a trusted device of the owner.
fn owner_doorbells(s: &Server, c: &Call) -> Result<(Arc<aide_mcpgw::Gateway>, String), ConnectError> {
    let p = c.peer();
    if p.device_cert.is_none() {
        return Err(errf(ErrorCode::PermissionDenied, "only one of the owner's devices sets up doorbells"));
    }
    let g = s.gateway().cloned().ok_or_else(no_doorbells)?;
    Ok((g, p.t.owner_id.clone()))
}

pub(crate) async fn list_wakes(
    s: &Arc<Server>,
    c: &Call,
    req: ListWakesRequest,
) -> Result<ListWakesResponse, ConnectError> {
    let (g, owner) = owner_doorbells(s, c)?;
    let wakes = g.list_wakes(&owner, &req.client_id).map_err(connect_error)?;
    Ok(ListWakesResponse { wakes, ..Default::default() })
}

pub(crate) async fn set_wake(s: &Arc<Server>, c: &Call, req: SetWakeRequest) -> Result<SetWakeResponse, ConnectError> {
    let (g, owner) = owner_doorbells(s, c)?;
    if req.code.is_empty() && req.request_id.is_empty() && !req.client_id.starts_with("c_") {
        return Err(errf(ErrorCode::InvalidArgument, "a doorbell is an agent's (c_…), or a wake link's"));
    }
    g.set_wake(&owner, &req).await.map_err(connect_error)
}

pub(crate) async fn check_wake(
    s: &Arc<Server>,
    c: &Call,
    req: CheckWakeRequest,
) -> Result<CheckWakeResponse, ConnectError> {
    let (g, owner) = owner_doorbells(s, c)?;
    g.check_wake(&owner, &req.client_id, &req.name).await.map_err(connect_error)
}

pub(crate) async fn clear_wake(
    s: &Arc<Server>,
    c: &Call,
    req: ClearWakeRequest,
) -> Result<ClearWakeResponse, ConnectError> {
    let (g, owner) = owner_doorbells(s, c)?;
    g.clear_wake(&owner, &req.client_id, &req.name).map_err(connect_error)?;
    Ok(ClearWakeResponse::default())
}

pub(crate) async fn open_wake_link(
    s: &Arc<Server>,
    c: &Call,
    req: OpenWakeLinkRequest,
) -> Result<OpenWakeLinkResponse, ConnectError> {
    let (g, owner) = owner_doorbells(s, c)?;
    g.open_wake_link(&owner, &req.code, &req.request_id).map_err(connect_error)
}

pub(crate) async fn list_wake_requests(
    s: &Arc<Server>,
    c: &Call,
    _req: ListWakeRequestsRequest,
) -> Result<ListWakeRequestsResponse, ConnectError> {
    let (g, owner) = owner_doorbells(s, c)?;
    let requests = g.list_wake_requests(&owner).map_err(connect_error)?;
    Ok(ListWakeRequestsResponse { requests, ..Default::default() })
}

/// `WakeLink`: an agent asking for its own doorbell (`message wake`).
pub(crate) async fn message_wake_link(
    s: &Arc<Server>,
    c: &Call,
    req: WakeLinkRequest,
) -> Result<WakeLinkResponse, ConnectError> {
    let p = c.peer();
    if !p.subject.id.starts_with("c_") {
        return Err(errf(ErrorCode::PermissionDenied, "agents ask for doorbells"));
    }
    let g = s.gateway().cloned().ok_or_else(no_doorbells)?;
    g.wake_link(&p.t.owner_id, &p.subject.id, &req.name, &req.url, &req.authorization, &req.signing_secret)
        .map_err(connect_error)
}
