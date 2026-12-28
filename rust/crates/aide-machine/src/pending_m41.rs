//! Stand-ins for what M4.1 (quota warm-up and recovery) ports, which
//! M1.4's sessions call: a session's resume that waits for the agent's
//! quota is called off (`quotaResumeOff`). M4.1 removes this file.

/// `quotaResumeOff`: session id's resume waiting for the quota is called
/// off. Nothing waits before M4.1.
pub(crate) fn quota_resume_off(_id: &str, _resumed: bool) {}
