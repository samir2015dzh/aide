//! When a failure can be tried again (quotareset.go, 工单 #293).

use std::time::{Duration, SystemTime};

use aide_proto::aide::machine::v1::ClaudeUsage;
use aide_proto::aide::session::v1::{Failure, FailureKind, ResetSource};
use buffa::MessageField;

use crate::Machine;
use crate::rooms::time_of;

/// `quotaResetGuess`: how long after a quota failure nothing tells of its
/// reset is guessed to be (工单 #265).
pub(crate) const QUOTA_RESET_GUESS: Duration = Duration::from_secs(15 * 60);

/// `resetOf`: when f, a failure recorded at at, can be tried again, and
/// where that comes from: the agent's own word first; for a quota, then
/// the reset of the usage window used up (the latest, when more than one
/// is), else an estimate: the first window to reset, else
/// QUOTA_RESET_GUESS. None for a failure that is not a quota or rate
/// limit, or a rate limit that says nothing.
pub(crate) fn reset_of(f: &Failure, at: SystemTime, u: Option<&ClaudeUsage>) -> Option<(SystemTime, ResetSource)> {
    let kind = f.kind;
    if kind != FailureKind::FAILURE_KIND_QUOTA && kind != FailureKind::FAILURE_KIND_RATE_LIMIT {
        return None;
    }
    if f.retry_after_seconds > 0 {
        return Some((at + Duration::from_secs(f.retry_after_seconds as u64), ResetSource::RESET_SOURCE_AGENT));
    }
    if kind != FailureKind::FAILURE_KIND_QUOTA {
        return None;
    }
    let (mut first, mut spent): (Option<SystemTime>, Option<SystemTime>) = (None, None);
    for w in u.map(|u| u.windows.as_slice()).unwrap_or_default() {
        if !w.resets_at.is_set() {
            continue;
        }
        let r = time_of(&w.resets_at);
        if r <= at {
            continue;
        }
        if first.is_none_or(|f| r < f) {
            first = Some(r);
        }
        if w.utilization >= 100.0 && spent.is_none_or(|s| r > s) {
            spent = Some(r);
        }
    }
    Some(match (spent, first) {
        (Some(s), _) => (s, ResetSource::RESET_SOURCE_USAGE_WINDOW),
        (None, Some(f)) => (f, ResetSource::RESET_SOURCE_ESTIMATE),
        (None, None) => (at + QUOTA_RESET_GUESS, ResetSource::RESET_SOURCE_ESTIMATE),
    })
}

impl Machine {
    /// The usage the machine last read of agent (Claude Code's own
    /// reading, the others' at their checks).
    pub(crate) fn usage_of(&self, agent: &str) -> Option<ClaudeUsage> {
        let acc = self.acc();
        if agent == "claude" { acc.usage.clone() } else { acc.agent_usage.get(agent).cloned() }
    }

    /// `stampReset`: f's resets_at and reset_source filled in; a failure
    /// that has them keeps them.
    pub(crate) fn stamp_reset(&self, agent: &str, f: &mut Failure, at: SystemTime) {
        if f.resets_at.is_set() {
            return;
        }
        if let Some((t, src)) = reset_of(f, at, self.usage_of(agent).as_ref()) {
            f.resets_at = MessageField::some(crate::checks::timestamp(t));
            f.reset_source = src.into();
        }
    }

    /// `quotaResumeAt`: when session id is resumed after its quota resets;
    /// None when it is not.
    pub(crate) fn quota_resume_at(&self, id: &str) -> Option<SystemTime> {
        self.m4_1.qr.lock().unwrap().resume_at.get(id).copied()
    }
}
