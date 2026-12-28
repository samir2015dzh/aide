//! M4.2's calls: signing a coding agent in from Aide (StartAgentLogin), an
//! agent's accounts (ChangeAgentAccount) and its CLI's own update
//! (UpdateAgent). Owner only, as Go's adminService has them.

use std::sync::Arc;

use aide_proto::aide::machine::v1 as mv1;
use buffa::MessageField;
use connectrpc::ErrorCode;

use crate::sessions::{Principal, PrincipalKind};
use crate::{Machine, Result, cerr};

fn owner_only(p: &Principal) -> Result<()> {
    if p.kind != PrincipalKind::Owner {
        return Err(cerr(ErrorCode::PermissionDenied, "owner only"));
    }
    Ok(())
}

impl Machine {
    pub(crate) async fn rpc_start_agent_login(
        self: &Arc<Self>,
        p: Principal,
        req: mv1::StartAgentLoginRequest,
    ) -> Result<mv1::StartAgentLoginResponse> {
        owner_only(&p)?;
        let l = self.start_agent_login_to(&req.agent, &req.account, req.cancel, &req.code, req.relogin).await?;
        Ok(mv1::StartAgentLoginResponse { login: l.map(MessageField::some).unwrap_or_default(), ..Default::default() })
    }

    /// ChangeAgentAccount: an account of a coding agent here (工单 #191).
    /// Owner only: it makes and deletes folders here, and picks whose
    /// sign-in the agent runs with.
    pub(crate) async fn rpc_change_agent_account(
        self: &Arc<Self>,
        p: Principal,
        req: mv1::ChangeAgentAccountRequest,
    ) -> Result<mv1::ChangeAgentAccountResponse> {
        owner_only(&p)?;
        self.change_agent_account(&req).await
    }

    pub(crate) async fn rpc_update_agent(
        self: &Arc<Self>,
        p: Principal,
        req: mv1::UpdateAgentRequest,
    ) -> Result<mv1::UpdateAgentResponse> {
        owner_only(&p)?;
        self.update_agent(&req.name).await
    }
}
