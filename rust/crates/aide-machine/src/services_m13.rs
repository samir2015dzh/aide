//! M1.3's services: MachineOpsService (ops.go's `opsService`), and the
//! router a tunnel serves. M1.5 writes the dispatch of the other services
//! (SessionService, MachineService, MachineAdminService) and registers
//! them in `tunnel_router` beside this one.

// The handlers name their response type; the trait leaves it open.
#![allow(refining_impl_trait)]

use std::sync::Arc;

use aide_proto::aide::machine::v1::{ExecRequest, ExecResponse, MachineOpsService, MachineOpsServiceExt};
use connectrpc::{RequestContext, Response, ServiceRequest, ServiceResult};

use crate::Machine;
use crate::pending_m14::Principal;

/// `opsService`.
struct OpsSvc(Arc<Machine>);

impl MachineOpsService for OpsSvc {
    async fn exec(&self, ctx: RequestContext, req: ServiceRequest<'_, ExecRequest>) -> ServiceResult<ExecResponse> {
        let p = ctx.extensions().get::<Principal>().cloned();
        Response::ok(self.0.exec(p.as_ref(), &req.to_owned_message()).await?)
    }
}

impl Machine {
    /// The services a tunnel serves (link.go's `handler`).
    pub(crate) fn tunnel_router(self: &Arc<Self>) -> connectrpc::Router {
        MachineOpsServiceExt::register(Arc::new(OpsSvc(self.clone())), connectrpc::Router::new())
    }
}
