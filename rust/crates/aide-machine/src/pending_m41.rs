//! Stand-ins for what M4.1 (quota warm-up and recovery) ports, which
//! M1.4's sessions call: a session's resume that waits for the agent's
//! quota is called off (`quotaResumeOff`). M4.1 removes this file.

/// `quotaResumeOff`: session id's resume waiting for the quota is called
/// off. Nothing waits before M4.1.
pub(crate) fn quota_resume_off(_id: &str, _resumed: bool) {}

#[allow(unused_imports)]
use aide_proto::aide::{machine::v1 as mv1, session::v1 as sv1};

// The calls of M4.1's, until it ports them (M1.5's dispatch calls them).
crate::services_m15::unported_rpcs! { "M4.1";
    unary rpc_warm_session_cache(sv1::WarmSessionCacheRequest) -> sv1::Session;
    unary rpc_set_session_auto_warmup(sv1::SetSessionAutoWarmupRequest) -> sv1::Session;
    unary rpc_get_quota_recovery_policy(mv1::GetQuotaRecoveryPolicyRequest) -> mv1::GetQuotaRecoveryPolicyResponse;
    unary rpc_set_quota_recovery_policy(mv1::SetQuotaRecoveryPolicyRequest) -> mv1::SetQuotaRecoveryPolicyResponse;
    unary rpc_list_account_switch_log(mv1::ListAccountSwitchLogRequest) -> mv1::ListAccountSwitchLogResponse;
    unary rpc_trigger_quota_recovery(mv1::TriggerQuotaRecoveryRequest) -> mv1::TriggerQuotaRecoveryResponse;
}
