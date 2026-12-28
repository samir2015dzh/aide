//! M3.4's calls of the machine service: RescueSession (rescue.rs),
//! RestartSession (restart.rs) and HandoffSession (handoff.rs).

use std::sync::Arc;

use aide_proto::aide::session::v1 as sv1;

use crate::sessions::Principal;
use crate::{Machine, Result};

impl Machine {
    pub(crate) async fn rpc_rescue_session(
        self: &Arc<Self>,
        p: Principal,
        req: sv1::RescueSessionRequest,
    ) -> Result<sv1::Session> {
        self.sessions.rescue(&p, &req).await
    }

    pub(crate) async fn rpc_restart_session(
        self: &Arc<Self>,
        p: Principal,
        req: sv1::RestartSessionRequest,
    ) -> Result<sv1::RestartSessionResponse> {
        self.sessions.restart(&p, &req.session_id).await
    }

    pub(crate) async fn rpc_handoff_session(
        self: &Arc<Self>,
        p: Principal,
        req: sv1::HandoffSessionRequest,
    ) -> Result<sv1::HandoffSessionResponse> {
        self.sessions.handoff(&p, &req).await
    }
}
