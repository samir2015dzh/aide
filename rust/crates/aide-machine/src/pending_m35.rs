//! Stand-ins for what M3.5 (notify.go) ports: the push targets the relay
//! sends this machine (`acceptPushTargets`), and those a revocation drops
//! (`prunePushTargets`). M3.5 removes this file.

use aide_proto::aide::relay::v1::PushTargets;

use crate::Machine;

impl Machine {
    /// `acceptPushTargets`.
    pub(crate) fn accept_push_targets(&self, _t: &PushTargets) {}

    /// `prunePushTargets`.
    pub(crate) fn prune_push_targets(&self) {}
}

/// `turnActive` (questions.go): a turn is under way (running, or paused on
/// a question).
pub(crate) fn turn_active(st: buffa::EnumValue<aide_proto::aide::session::v1::SessionStatus>) -> bool {
    use aide_proto::aide::session::v1::SessionStatus;
    st == SessionStatus::SESSION_STATUS_RUNNING || st == SessionStatus::SESSION_STATUS_WAITING_INPUT
}

/// `question` (questions.go): a question the agent waits on. M3.5 gives it
/// its fields (the Question, the provider's id, its session, since when).
#[derive(Clone, Debug, Default)]
pub(crate) struct Question;

/// `answerWithText` (questions.go): text by who answers the oldest
/// question of the session; false: none waits. None waits before M3.5.
pub(crate) async fn answer_with_text(
    _s: &crate::sessions::Sessions,
    _l: &std::sync::Arc<crate::sessions::Live>,
    _by: &str,
    _text: String,
    _client_ids: &[String],
) -> bool {
    false
}

/// `s.notice(ns, queued)` (notify.go): the owner hears of a session an
/// agent started. M3.5 takes what it tells of the session before dispatch,
/// as Go does.
pub(crate) fn notice_started(_s: &crate::sessions::Sessions, _l: &std::sync::Arc<crate::sessions::Live>) {}
