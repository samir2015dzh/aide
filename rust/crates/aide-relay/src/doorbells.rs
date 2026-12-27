//! `doorbells.go`: doorbells are the MCP gateway's, which this relay does
//! not run (`serve --mcp` stays with the Go relay): their calls are refused
//! as the Go relay refuses them without it.

use std::sync::Arc;

use aide_proto::aide::relay::v1::*;
use connectrpc::{ConnectError, ErrorCode};

use crate::rpc::{Call, errf};
use crate::server::Server;

fn no_doorbells() -> ConnectError {
    errf(ErrorCode::Unimplemented, "this relay keeps no doorbells: it runs without the MCP gateway")
}

/// `ownerDoorbells`: for a trusted device of the owner.
fn owner_doorbells(c: &Call) -> Result<(), ConnectError> {
    if c.peer().device_cert.is_none() {
        return Err(errf(ErrorCode::PermissionDenied, "only one of the owner's devices sets up doorbells"));
    }
    Err(no_doorbells())
}

pub(crate) async fn list_wakes(
    _s: &Arc<Server>,
    c: &Call,
    _req: ListWakesRequest,
) -> Result<ListWakesResponse, ConnectError> {
    owner_doorbells(c)?;
    unreachable!()
}

pub(crate) async fn set_wake(_s: &Arc<Server>, c: &Call, req: SetWakeRequest) -> Result<SetWakeResponse, ConnectError> {
    owner_doorbells(c)?;
    if req.code.is_empty() && req.request_id.is_empty() && !req.client_id.starts_with("c_") {
        return Err(errf(ErrorCode::InvalidArgument, "a doorbell is an agent's (c_…), or a wake link's"));
    }
    unreachable!()
}

pub(crate) async fn check_wake(
    _s: &Arc<Server>,
    c: &Call,
    _req: CheckWakeRequest,
) -> Result<CheckWakeResponse, ConnectError> {
    owner_doorbells(c)?;
    unreachable!()
}

pub(crate) async fn clear_wake(
    _s: &Arc<Server>,
    c: &Call,
    _req: ClearWakeRequest,
) -> Result<ClearWakeResponse, ConnectError> {
    owner_doorbells(c)?;
    unreachable!()
}

pub(crate) async fn open_wake_link(
    _s: &Arc<Server>,
    c: &Call,
    _req: OpenWakeLinkRequest,
) -> Result<OpenWakeLinkResponse, ConnectError> {
    owner_doorbells(c)?;
    unreachable!()
}

pub(crate) async fn list_wake_requests(
    _s: &Arc<Server>,
    c: &Call,
    _req: ListWakeRequestsRequest,
) -> Result<ListWakeRequestsResponse, ConnectError> {
    owner_doorbells(c)?;
    unreachable!()
}

/// An agent asking for its own doorbell (`message wake`).
pub(crate) async fn message_wake_link(
    _s: &Arc<Server>,
    c: &Call,
    _req: WakeLinkRequest,
) -> Result<WakeLinkResponse, ConnectError> {
    if !c.peer().subject.id.starts_with("c_") {
        return Err(errf(ErrorCode::PermissionDenied, "agents ask for doorbells"));
    }
    Err(no_doorbells())
}
