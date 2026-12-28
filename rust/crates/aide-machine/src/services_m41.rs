//! M4.1's calls: a session's prompt cache warmed (WarmSessionCache,
//! SetSessionAutoWarmup) and the owner's quota recovery (its policy, the
//! log of account switches, a recovery started by hand), with the glue the
//! sessions and the status reach them by.

use std::sync::Arc;
use std::time::SystemTime;

use aide_proto::aide::machine::v1 as mv1;
use aide_proto::aide::session::v1 as sv1;
use buffa::MessageField;
use connectrpc::ErrorCode;

use crate::sessions::{Principal, PrincipalKind, Sessions};
use crate::{Machine, Result, cerr};

fn owner_only(p: &Principal) -> Result<()> {
    if p.kind != PrincipalKind::Owner {
        return Err(cerr(ErrorCode::PermissionDenied, "owner only"));
    }
    Ok(())
}

impl Machine {
    pub(crate) async fn rpc_warm_session_cache(
        self: &Arc<Self>,
        p: Principal,
        req: sv1::WarmSessionCacheRequest,
    ) -> Result<sv1::Session> {
        self.sessions.warm_cache(&p, &req.session_id).await
    }

    pub(crate) async fn rpc_set_session_auto_warmup(
        self: &Arc<Self>,
        p: Principal,
        req: sv1::SetSessionAutoWarmupRequest,
    ) -> Result<sv1::Session> {
        self.sessions.set_auto_warmup(&p, &req.session_id, req.auto_warmup)
    }

    pub(crate) async fn rpc_get_quota_recovery_policy(
        self: &Arc<Self>,
        p: Principal,
        req: mv1::GetQuotaRecoveryPolicyRequest,
    ) -> Result<mv1::GetQuotaRecoveryPolicyResponse> {
        owner_only(&p)?;
        Ok(self.get_quota_recovery_policy(&req))
    }

    pub(crate) async fn rpc_set_quota_recovery_policy(
        self: &Arc<Self>,
        p: Principal,
        req: mv1::SetQuotaRecoveryPolicyRequest,
    ) -> Result<mv1::SetQuotaRecoveryPolicyResponse> {
        owner_only(&p)?;
        self.set_quota_recovery_policy(&req)
    }

    pub(crate) async fn rpc_list_account_switch_log(
        self: &Arc<Self>,
        p: Principal,
        req: mv1::ListAccountSwitchLogRequest,
    ) -> Result<mv1::ListAccountSwitchLogResponse> {
        owner_only(&p)?;
        Ok(self.list_account_switch_log(&req))
    }

    pub(crate) async fn rpc_trigger_quota_recovery(
        self: &Arc<Self>,
        p: Principal,
        req: mv1::TriggerQuotaRecoveryRequest,
    ) -> Result<mv1::TriggerQuotaRecoveryResponse> {
        owner_only(&p)?;
        self.trigger_quota_recovery(&p, &req).await
    }

    /// M4.1's part of the machine's status (machine.go's Status, n.mu let
    /// go): each agent's quota warm-up and recovery policy, and its usage
    /// with each window's burn rate and forecast.
    pub(crate) fn m4_1_status(&self, st: &mut mv1::MachineStatus) {
        self.quota_warm_in_status(&mut st.agents);
        let now = SystemTime::now();
        for a in &mut st.agents {
            a.quota_recovery = MessageField::some(self.quota_recovery_policy(&a.name));
            if let Some(u) = a.usage.as_option() {
                let u = self.observe_and_annotate_usage(&a.name, &a.active_account, u, now);
                a.usage = MessageField::some(u);
            }
        }
    }
}

impl Sessions {
    /// `quotaResumeOff`: session id's resume waiting for the quota called
    /// off (all: its count of auto-resumes in a row too).
    pub(crate) fn quota_resume_off(&self, id: &str, all: bool) {
        if let Some(n) = self.machine() {
            n.drop_quota_resume(id, all);
        }
    }
}
