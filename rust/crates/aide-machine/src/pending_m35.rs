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

/// `ask` (questions.go): the agent's question is put to its session's
/// people; the turn waits for the answer. Before M3.5 it is declined at
/// once, so that the turn goes on.
pub(crate) async fn ask(
    _s: &crate::sessions::Sessions,
    _l: &std::sync::Arc<crate::sessions::Live>,
    ps: &std::sync::Arc<dyn aide_provider::Session>,
    q: aide_provider::Question,
) {
    let r = aide_provider::Reply { declined: true, ..Default::default() };
    let _ = ps.answer(&q.id, r).await;
}

/// `dropQuestions` (questions.go): the questions of the turn that ends are
/// let go.
pub(crate) fn drop_questions(_s: &crate::sessions::Sessions, _l: &std::sync::Arc<crate::sessions::Live>) {}

/// `expireQuestions` (questions.go): questions that waited too long
/// expire.
pub(crate) fn expire_questions(
    _s: &crate::sessions::Sessions,
    _l: &std::sync::Arc<crate::sessions::Live>,
    _now: std::time::SystemTime,
) {
}

#[allow(unused_imports)]
use aide_proto::aide::{machine::v1 as mv1, session::v1 as sv1};

// The calls of M3.5's, until it ports them (M1.5's dispatch calls them).
crate::services_m15::unported_rpcs! { "M3.5";
    unary rpc_answer_question(sv1::AnswerQuestionRequest) -> sv1::Session;
    unary rpc_set_session_auto_allow(sv1::SetSessionAutoAllowRequest) -> sv1::Session;
    unary rpc_list_hooks(mv1::ListHooksRequest) -> mv1::ListHooksResponse;
    unary rpc_create_hook(mv1::CreateHookRequest) -> mv1::HookSecret;
    unary rpc_renew_hook_secret(mv1::HookRef) -> mv1::HookSecret;
    unary rpc_delete_hook(mv1::HookRef) -> mv1::DeleteHookResponse;
    unary rpc_test_hook(mv1::HookRef) -> mv1::TestHookResult;
    unary rpc_list_automations(mv1::ListAutomationsRequest) -> mv1::ListAutomationsResponse;
    unary rpc_save_automation(mv1::SaveAutomationRequest) -> mv1::SaveAutomationResponse;
    unary rpc_delete_automation(mv1::DeleteAutomationRequest) -> mv1::DeleteAutomationResponse;
    unary rpc_run_automation(mv1::RunAutomationRequest) -> mv1::RunAutomationResponse;
    unary rpc_list_automation_runs(mv1::ListAutomationRunsRequest) -> mv1::ListAutomationRunsResponse;
}
