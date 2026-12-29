//! Stand-ins for what M4.1 (quota warm-up and recovery) ports, which
//! M1.4's sessions call: a session's resume that waits for the agent's
//! quota is called off (`quotaResumeOff`). M4.1 removes this file.

/// `quotaResumeOff`: session id's resume waiting for the quota is called
/// off. Nothing waits before M4.1.
pub(crate) fn quota_resume_off(_id: &str, _resumed: bool) {}

/// `buildLiveCacheStatus` (cachewarm.go): an Antigravity session's prompt
/// cache as it stands; none before M4.1.
pub(crate) fn live_cache_status(
    _context_tokens: u64,
    _meta: &crate::sessionmeta::SessionMeta,
    _now: std::time::SystemTime,
) -> Option<sv1::SessionCacheStatus> {
    None
}

/// `quotaResumeAt` (quotarecovery.go): when session id is resumed after
/// its agent's quota resets (工单 #293); none waits before M4.1.
pub(crate) fn quota_resume_at(_id: &str) -> Option<std::time::SystemTime> {
    None
}

/// `stampReset` (quotarecovery.go): a failure is given when it can be
/// tried again, as far as the machine knows (工单 #293).
pub(crate) fn stamp_reset(_agent: &str, _f: &mut sv1::Failure, _now: std::time::SystemTime) {}

/// `antigravityTurn` (cachewarm.go, unattended.go): what an Antigravity
/// turn's end records of its cache and of a turn nobody watched (its mu
/// held).
pub(crate) fn antigravity_turn(
    _s: &crate::sessions::Sessions,
    _st: &mut crate::sessions::LiveState,
    _tc: &sv1::TurnCompleted,
    _now: std::time::SystemTime,
    _owner_following: bool,
    _turn_started: std::time::SystemTime,
) {
}

/// `onQuotaFailure` (quotarecovery.go): a turn that ran out of quota is
/// resumed once the quota resets, by policy.
pub(crate) fn on_quota_failure(_s: &crate::sessions::Sessions, _id: &str, _agent: &str) {}

/// `maybeAutoWarmLocked` (cachewarm.go): whether the janitor warms the
/// session's cache now (its mu held); never before M4.1.
pub(crate) fn maybe_auto_warm_locked(
    _s: &crate::sessions::Sessions,
    _st: &mut crate::sessions::LiveState,
    _now: std::time::SystemTime,
) -> bool {
    false
}

/// `runAutoWarm` (cachewarm.go).
pub(crate) fn run_auto_warm(_s: &crate::sessions::Sessions, _l: &std::sync::Arc<crate::sessions::Live>) {}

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
