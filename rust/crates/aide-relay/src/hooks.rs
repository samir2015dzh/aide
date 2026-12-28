//! `hooks.go`: a machine's inbound webhooks (工单 #281 A), an endpoint per
//! hook, `<relay>/hooks/<hook id>`, which the MCP gateway serves and keeps.
//! A request it lets in becomes a HookEvent sealed to the machine's inbox
//! (`messages::deliver_hook_event`). The machine's calls go to the
//! gateway; without it, they are refused Unimplemented.

use std::sync::Arc;

use aide_proto::aide::relay::v1::*;
use connectrpc::{ConnectError, ErrorCode};

use crate::doorbells::connect_error;
use crate::rpc::{Call, errf};
use crate::server::Server;

/// `hookControl.hooks`: the gateway, for a machine.
fn hooks(s: &Server, c: &Call) -> Result<(Arc<aide_mcpgw::Gateway>, String, String), ConnectError> {
    let p = c.peer();
    if p.role != Role::ROLE_MACHINE {
        return Err(errf(ErrorCode::PermissionDenied, "a machine keeps its hooks"));
    }
    let g = s.gateway().cloned().ok_or_else(|| {
        errf(ErrorCode::Unimplemented, "this relay takes no webhooks: it runs without the MCP gateway")
    })?;
    Ok((g, p.t.owner_id.clone(), p.subject.id.clone()))
}

pub(crate) async fn register_hook(
    s: &Arc<Server>,
    c: &Call,
    req: RegisterHookRequest,
) -> Result<RegisterHookResponse, ConnectError> {
    let (g, owner, machine) = hooks(s, c)?;
    g.register_hook(&owner, &machine, &req).map_err(connect_error)
}

pub(crate) async fn remove_hook(
    s: &Arc<Server>,
    c: &Call,
    req: RemoveHookRequest,
) -> Result<RemoveHookResponse, ConnectError> {
    let (g, owner, machine) = hooks(s, c)?;
    g.remove_hook(&owner, &machine, &req.hook_id).map_err(connect_error)?;
    Ok(RemoveHookResponse::default())
}

pub(crate) async fn test_hook(
    s: &Arc<Server>,
    c: &Call,
    req: TestHookRequest,
) -> Result<TestHookResponse, ConnectError> {
    let (g, owner, machine) = hooks(s, c)?;
    let d = g.test_hook(&owner, &machine, &req.hook_id).map_err(connect_error)?;
    Ok(TestHookResponse { delivery: buffa::MessageField::some(d), ..Default::default() })
}

pub(crate) async fn list_hook_deliveries(
    s: &Arc<Server>,
    c: &Call,
    req: ListHookDeliveriesRequest,
) -> Result<ListHookDeliveriesResponse, ConnectError> {
    let (g, owner, machine) = hooks(s, c)?;
    let deliveries =
        g.list_hook_deliveries(&owner, &machine, &req.hook_id, i64::from(req.limit)).map_err(connect_error)?;
    Ok(ListHookDeliveriesResponse { deliveries, ..Default::default() })
}
