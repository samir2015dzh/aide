//! M3.5's calls: a question's answer and a session's auto-allow scope
//! (services.go's `sessionService`), and the owner's hooks and automations
//! (the admin service's, owner only).

use std::sync::Arc;

use aide_proto::aide::{machine::v1 as mv1, session::v1 as sv1};
use connectrpc::ErrorCode;

use crate::sessions::{Principal, PrincipalKind};
use crate::{Machine, Result, cerr};

/// Go's `ownerOnly`.
fn owner_only(p: &Principal) -> Result<()> {
    if p.kind != PrincipalKind::Owner {
        return Err(cerr(ErrorCode::PermissionDenied, "owner only"));
    }
    Ok(())
}

impl Machine {
    pub(crate) async fn rpc_answer_question(
        self: &Arc<Self>,
        p: Principal,
        req: sv1::AnswerQuestionRequest,
    ) -> Result<sv1::Session> {
        self.sessions.answer_question(&p, &req).await
    }

    pub(crate) async fn rpc_set_session_auto_allow(
        self: &Arc<Self>,
        p: Principal,
        req: sv1::SetSessionAutoAllowRequest,
    ) -> Result<sv1::Session> {
        self.sessions.set_auto_allow(&p, &req.session_id, &req.acp_auto_allow)
    }

    pub(crate) async fn rpc_list_hooks(
        self: &Arc<Self>,
        p: Principal,
        req: mv1::ListHooksRequest,
    ) -> Result<mv1::ListHooksResponse> {
        owner_only(&p)?;
        self.list_hooks(&req.room_id).await
    }

    pub(crate) async fn rpc_create_hook(
        self: &Arc<Self>,
        p: Principal,
        req: mv1::CreateHookRequest,
    ) -> Result<mv1::HookSecret> {
        owner_only(&p)?;
        self.create_hook(&req).await
    }

    pub(crate) async fn rpc_renew_hook_secret(
        self: &Arc<Self>,
        p: Principal,
        req: mv1::HookRef,
    ) -> Result<mv1::HookSecret> {
        owner_only(&p)?;
        self.renew_hook_secret(&req.hook_id).await
    }

    pub(crate) async fn rpc_delete_hook(
        self: &Arc<Self>,
        p: Principal,
        req: mv1::HookRef,
    ) -> Result<mv1::DeleteHookResponse> {
        owner_only(&p)?;
        self.delete_hook(&req.hook_id).await?;
        Ok(Default::default())
    }

    pub(crate) async fn rpc_test_hook(
        self: &Arc<Self>,
        p: Principal,
        req: mv1::HookRef,
    ) -> Result<mv1::TestHookResult> {
        owner_only(&p)?;
        self.test_hook(&req.hook_id).await
    }

    pub(crate) async fn rpc_list_automations(
        self: &Arc<Self>,
        p: Principal,
        _req: mv1::ListAutomationsRequest,
    ) -> Result<mv1::ListAutomationsResponse> {
        owner_only(&p)?;
        self.automations()
    }

    pub(crate) async fn rpc_save_automation(
        self: &Arc<Self>,
        p: Principal,
        req: mv1::SaveAutomationRequest,
    ) -> Result<mv1::SaveAutomationResponse> {
        owner_only(&p)?;
        let a = self.save_automation(req.automation.as_option()).await?;
        Ok(mv1::SaveAutomationResponse { automation: buffa::MessageField::some(a), ..Default::default() })
    }

    pub(crate) async fn rpc_delete_automation(
        self: &Arc<Self>,
        p: Principal,
        req: mv1::DeleteAutomationRequest,
    ) -> Result<mv1::DeleteAutomationResponse> {
        owner_only(&p)?;
        self.delete_automation(&req.automation_id)?;
        Ok(Default::default())
    }

    pub(crate) async fn rpc_run_automation(
        self: &Arc<Self>,
        p: Principal,
        req: mv1::RunAutomationRequest,
    ) -> Result<mv1::RunAutomationResponse> {
        owner_only(&p)?;
        self.run_automation(&req.automation_id).await
    }

    pub(crate) async fn rpc_list_automation_runs(
        self: &Arc<Self>,
        p: Principal,
        req: mv1::ListAutomationRunsRequest,
    ) -> Result<mv1::ListAutomationRunsResponse> {
        owner_only(&p)?;
        self.automation_runs(&req.automation_id)
    }
}
