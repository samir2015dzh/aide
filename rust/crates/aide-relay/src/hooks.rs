//! `hooks.go`: webhooks are the MCP gateway's, which this relay does not run:
//! their calls are refused as the Go relay refuses them without it.

use std::sync::Arc;

use aide_proto::aide::relay::v1::*;
use connectrpc::{ConnectError, ErrorCode};

use crate::rpc::{Call, errf};
use crate::server::Server;

fn hooks(c: &Call) -> ConnectError {
    if c.peer().role != Role::ROLE_MACHINE {
        return errf(ErrorCode::PermissionDenied, "a machine keeps its hooks");
    }
    errf(ErrorCode::Unimplemented, "this relay takes no webhooks: it runs without the MCP gateway")
}

pub(crate) async fn register_hook(
    _s: &Arc<Server>,
    c: &Call,
    _req: RegisterHookRequest,
) -> Result<RegisterHookResponse, ConnectError> {
    Err(hooks(c))
}

pub(crate) async fn remove_hook(
    _s: &Arc<Server>,
    c: &Call,
    _req: RemoveHookRequest,
) -> Result<RemoveHookResponse, ConnectError> {
    Err(hooks(c))
}

pub(crate) async fn test_hook(
    _s: &Arc<Server>,
    c: &Call,
    _req: TestHookRequest,
) -> Result<TestHookResponse, ConnectError> {
    Err(hooks(c))
}

pub(crate) async fn list_hook_deliveries(
    _s: &Arc<Server>,
    c: &Call,
    _req: ListHookDeliveriesRequest,
) -> Result<ListHookDeliveriesResponse, ConnectError> {
    Err(hooks(c))
}
