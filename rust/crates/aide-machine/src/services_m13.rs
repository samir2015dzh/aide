//! M1.3's services: MachineOpsService (ops.go's `opsService`), which
//! M1.5's `tunnel_router` (services_m15.rs) registers beside the others.

// The handlers name their response type; the trait leaves it open.
#![allow(refining_impl_trait)]

use std::sync::Arc;

use aide_proto::aide::machine::v1::{ExecRequest, ExecResponse, MachineOpsService, MachineOpsServiceExt};
use connectrpc::{RequestContext, Response, ServiceRequest, ServiceResult};

use crate::Machine;
use crate::sessions::Principal;

/// `opsService`.
struct OpsSvc(Arc<Machine>);

impl MachineOpsService for OpsSvc {
    async fn exec(&self, ctx: RequestContext, req: ServiceRequest<'_, ExecRequest>) -> ServiceResult<ExecResponse> {
        let p = ctx.extensions().get::<Principal>().cloned();
        Response::ok(self.0.exec(p.as_ref(), &req.to_owned_message()).await?)
    }
}

/// r with MachineOpsService.
pub(crate) fn ops_router(n: &Arc<Machine>, r: connectrpc::Router) -> connectrpc::Router {
    MachineOpsServiceExt::register(Arc::new(OpsSvc(n.clone())), r)
}
