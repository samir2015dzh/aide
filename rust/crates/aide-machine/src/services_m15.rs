//! M1.5's services: the dispatch of SessionService, MachineService and
//! MachineAdminService (services.go's `sessionService`, `machineService`
//! and `adminService`), registered in the router a tunnel serves beside
//! M1.3's MachineOpsService, and the handlers of services.go 1–345 (the
//! sessions' calls, GetInfo, ListProjects) with the admin calls whose
//! parts are here (ApplyAdminCommand, PushRevocations, ListExecLog,
//! UpdateMachine).
//!
//! Every call goes to a `Machine::rpc_<name>` method, the same shape for
//! each (the caller and its request; a stream's sender; a client stream's
//! messages). The methods of the calls a later batch ports are stand-ins in
//! its `pending_<batch>.rs` ([`unported_rpcs`]), which answer
//! Unimplemented: the batch writes the real one in its own
//! `services_<batch>.rs` and takes the stand-in out, and this file stays
//! as it is.

// The handlers name their response type; the trait leaves it open.
#![allow(refining_impl_trait)]

use std::sync::Arc;

use aide_proto::aide::machine::v1 as mv1;
use aide_proto::aide::machine::v1::{MachineAdminService, MachineAdminServiceExt, MachineService, MachineServiceExt};
use aide_proto::aide::session::v1 as sv1;
use aide_proto::aide::session::v1::{SessionService, SessionServiceExt};
use connectrpc::{ErrorCode, RequestContext, Response, ServiceRequest, ServiceResult, ServiceStream};

use crate::sessions::Principal;
use crate::{Error, Machine, Result, cerr};

/// What a later batch's call answers until the batch ports it.
pub(crate) fn unported(name: &str, batch: &str) -> Error {
    let call = name.strip_prefix("rpc_machine_").or_else(|| name.strip_prefix("rpc_")).unwrap_or(name);
    cerr(ErrorCode::Unimplemented, format!("{call} is not on this machine yet ({batch})"))
}

/// Stand-ins of a later batch's calls: `unported_rpcs! { "M3.3"; unary
/// rpc_x(Req) -> Resp; stream rpc_y(Req) -> Msg; client rpc_z(Msg) ->
/// Resp; }` in its `pending_<batch>.rs`, each answering Unimplemented.
macro_rules! unported_rpcs {
    ($batch:literal; $($kind:ident $fn:ident($req:ty) -> $resp:ty;)*) => {
        impl crate::Machine {
            $( $crate::services_m15::unported_rpcs!(@one $batch $kind $fn $req, $resp); )*
        }
    };
    (@one $batch:literal unary $fn:ident $req:ty, $resp:ty) => {
        pub(crate) async fn $fn(
            self: &std::sync::Arc<Self>,
            _p: crate::sessions::Principal,
            _req: $req,
        ) -> crate::Result<$resp> {
            Err(crate::services_m15::unported(stringify!($fn), $batch))
        }
    };
    (@one $batch:literal stream $fn:ident $req:ty, $resp:ty) => {
        pub(crate) async fn $fn(
            self: std::sync::Arc<Self>,
            _p: crate::sessions::Principal,
            _req: $req,
            _tx: crate::services_m15::Sender<$resp>,
        ) -> crate::Result<()> {
            Err(crate::services_m15::unported(stringify!($fn), $batch))
        }
    };
    (@one $batch:literal client $fn:ident $req:ty, $resp:ty) => {
        pub(crate) async fn $fn(
            self: &std::sync::Arc<Self>,
            _p: crate::sessions::Principal,
            _reqs: connectrpc::InboundStream<$req>,
        ) -> crate::Result<$resp> {
            Err(crate::services_m15::unported(stringify!($fn), $batch))
        }
    };
}
pub(crate) use unported_rpcs;

/// What a streaming call's handler sends its messages with: Go's
/// `stream.Send`, which waits while the client is behind; an error once
/// the call went away.
pub(crate) struct Sender<T>(tokio::sync::mpsc::Sender<Result<T>>);

impl<T> Sender<T> {
    /// A sender, and what the call's answer reads.
    pub(crate) fn channel() -> (Sender<T>, tokio::sync::mpsc::Receiver<Result<T>>) {
        let (tx, rx) = tokio::sync::mpsc::channel(16);
        (Sender(tx), rx)
    }

    pub(crate) async fn send(&self, m: T) -> Result<()> {
        self.0.send(Ok(m)).await.map_err(|_| cerr(ErrorCode::Canceled, "the call went away"))
    }

    /// Resolves once the call went away.
    pub(crate) async fn closed(&self) {
        self.0.closed().await
    }

    /// send, from a blocking task.
    pub(crate) fn blocking_send(&self, m: T) -> Result<()> {
        self.0.blocking_send(Ok(m)).map_err(|_| cerr(ErrorCode::Canceled, "the call went away"))
    }
}

/// The task a streaming call runs in, ended when its answer goes.
struct Abort(tokio::task::JoinHandle<()>);

impl Drop for Abort {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Runs a streaming call's handler in a task of its own: its messages are
/// the answer's, its error, if any, the answer's end.
fn spawn_stream<T, F, Fut>(f: F) -> ServiceStream<T>
where
    T: Send + 'static,
    F: FnOnce(Sender<T>) -> Fut,
    Fut: std::future::Future<Output = Result<()>> + Send + 'static,
{
    let (tx, rx) = Sender::channel();
    let errs = tx.0.clone();
    let run = f(tx);
    let task = tokio::spawn(async move {
        if let Err(e) = run.await {
            let _ = errs.send(Err(e)).await;
        }
    });
    Box::pin(futures_util::stream::unfold((rx, Abort(task)), |(mut rx, a)| async move {
        rx.recv().await.map(|m| (m, (rx, a)))
    }))
}

/// `principalFrom`: who called, as the tunnel's handshake and grant said
/// (link.rs puts it on each request, and checks it).
fn principal(ctx: &RequestContext) -> Result<Principal> {
    ctx.extensions().get::<Principal>().cloned().ok_or_else(|| cerr(ErrorCode::Unauthenticated, "unauthenticated"))
}

/// The handlers of a service's calls, each calling the Machine's method:
/// `unary name(Req) -> Resp => method;`, `stream …`, `client …`.
macro_rules! dispatch {
    ($($kind:ident $name:ident($req:ty) -> $resp:ty => $fn:ident;)*) => {
        $( dispatch!(@one $kind $name $fn $req, $resp); )*
    };
    (@one unary $name:ident $fn:ident $req:ty, $resp:ty) => {
        async fn $name(&self, ctx: RequestContext, req: ServiceRequest<'_, $req>) -> ServiceResult<$resp> {
            let p = principal(&ctx)?;
            Response::ok(self.0.$fn(p, req.to_owned_message()).await?)
        }
    };
    (@one stream $name:ident $fn:ident $req:ty, $resp:ty) => {
        async fn $name(&self, ctx: RequestContext, req: ServiceRequest<'_, $req>) -> ServiceResult<ServiceStream<$resp>> {
            let p = principal(&ctx)?;
            let (n, req) = (self.0.clone(), req.to_owned_message());
            Response::ok(spawn_stream(move |tx| n.$fn(p, req, tx)))
        }
    };
    (@one client $name:ident $fn:ident $req:ty, $resp:ty) => {
        async fn $name(&self, ctx: RequestContext, reqs: connectrpc::InboundStream<$req>) -> ServiceResult<$resp> {
            let p = principal(&ctx)?;
            Response::ok(self.0.$fn(p, reqs).await?)
        }
    };
}

/// `sessionService`.
struct SessionSvc(Arc<Machine>);

impl SessionService for SessionSvc {
    dispatch! {
        unary start_session(sv1::StartSessionRequest) -> sv1::StartSessionResponse => rpc_start_session;
        unary get_session(sv1::GetSessionRequest) -> sv1::Session => rpc_get_session;
        unary list_sessions(sv1::ListSessionsRequest) -> sv1::ListSessionsResponse => rpc_list_sessions;
        stream watch_sessions(sv1::WatchSessionsRequest) -> sv1::WatchSessionsResponse => rpc_watch_sessions;
        stream stream_events(sv1::StreamEventsRequest) -> sv1::SessionEvent => rpc_stream_events;
        unary list_events(sv1::ListEventsRequest) -> sv1::ListEventsResponse => rpc_list_events;
        unary send_message(sv1::SendMessageRequest) -> sv1::SendMessageResponse => rpc_send_message;
        unary deliver_message(sv1::DeliverMessageRequest) -> sv1::DeliverMessageResponse => rpc_deliver_message;
        unary interrupt_session(sv1::InterruptSessionRequest) -> sv1::Session => rpc_interrupt_session;
        unary archive_session(sv1::ArchiveSessionRequest) -> sv1::Session => rpc_archive_session;
        unary unarchive_session(sv1::UnarchiveSessionRequest) -> sv1::Session => rpc_unarchive_session;
        unary delete_session(sv1::DeleteSessionRequest) -> sv1::DeleteSessionResponse => rpc_delete_session;
        unary rename_session(sv1::RenameSessionRequest) -> sv1::Session => rpc_rename_session;
        unary get_diff(sv1::GetDiffRequest) -> sv1::GetDiffResponse => rpc_get_diff;
        unary answer_question(sv1::AnswerQuestionRequest) -> sv1::Session => rpc_answer_question;
        stream read_tool_output(sv1::ReadToolOutputRequest) -> sv1::ToolOutputChunk => rpc_read_tool_output;
        unary push_session(sv1::PushSessionRequest) -> sv1::PushSessionResponse => rpc_push_session;
        unary rollback_session(sv1::RollbackSessionRequest) -> sv1::Session => rpc_rollback_session;
        unary preview_rollback(sv1::PreviewRollbackRequest) -> sv1::RollbackPreview => rpc_preview_rollback;
        unary fork_session(sv1::ForkSessionRequest) -> sv1::Session => rpc_fork_session;
        unary list_checkpoints(sv1::ListCheckpointsRequest) -> sv1::ListCheckpointsResponse => rpc_list_checkpoints;
        unary clear_checkpoints(sv1::ClearCheckpointsRequest) -> sv1::ClearCheckpointsResponse => rpc_clear_checkpoints;
        unary mark_session_seen(sv1::MarkSessionSeenRequest) -> sv1::Session => rpc_mark_session_seen;
        unary set_session_pinned(sv1::SetSessionPinnedRequest) -> sv1::Session => rpc_set_session_pinned;
        unary set_interruption_dismissed(sv1::SetInterruptionDismissedRequest) -> sv1::Session => rpc_set_interruption_dismissed;
        unary set_session_draft(sv1::SetSessionDraftRequest) -> sv1::Session => rpc_set_session_draft;
        unary get_session_insights(sv1::GetSessionInsightsRequest) -> sv1::SessionInsights => rpc_get_session_insights;
        unary get_session_pull_request(sv1::GetSessionPullRequestRequest) -> sv1::SessionPullRequest => rpc_get_session_pull_request;
        unary read_attachment(sv1::ReadAttachmentRequest) -> sv1::ReadAttachmentResponse => rpc_read_attachment;
        unary set_session_mode(sv1::SetSessionModeRequest) -> sv1::Session => rpc_set_session_mode;
        unary set_session_model(sv1::SetSessionModelRequest) -> sv1::Session => rpc_set_session_model;
        unary rescue_session(sv1::RescueSessionRequest) -> sv1::Session => rpc_rescue_session;
        unary set_session_auto_allow(sv1::SetSessionAutoAllowRequest) -> sv1::Session => rpc_set_session_auto_allow;
        unary warm_session_cache(sv1::WarmSessionCacheRequest) -> sv1::Session => rpc_warm_session_cache;
        unary set_session_auto_warmup(sv1::SetSessionAutoWarmupRequest) -> sv1::Session => rpc_set_session_auto_warmup;
        unary get_session_stats(sv1::GetSessionStatsRequest) -> sv1::AntigravitySessionStats => rpc_get_session_stats;
        unary restart_session(sv1::RestartSessionRequest) -> sv1::RestartSessionResponse => rpc_restart_session;
        unary handoff_session(sv1::HandoffSessionRequest) -> sv1::HandoffSessionResponse => rpc_handoff_session;
        unary list_agent_todos(sv1::ListAgentTodosRequest) -> sv1::ListAgentTodosResponse => rpc_list_agent_todos;
        unary upsert_agent_todo(sv1::UpsertAgentTodoRequest) -> sv1::UpsertAgentTodoResponse => rpc_upsert_agent_todo;
        unary delete_agent_todo(sv1::DeleteAgentTodoRequest) -> sv1::DeleteAgentTodoResponse => rpc_delete_agent_todo;
    }
}

/// `machineService`.
struct MachineSvc(Arc<Machine>);

impl MachineService for MachineSvc {
    dispatch! {
        unary get_info(mv1::GetInfoRequest) -> mv1::GetInfoResponse => rpc_get_info;
        unary list_projects(mv1::ListProjectsRequest) -> mv1::ListProjectsResponse => rpc_list_projects;
        stream watch(mv1::WatchRequest) -> mv1::WatchResponse => rpc_watch;
        unary pull_work(mv1::PullWorkRequest) -> mv1::PullWorkResponse => rpc_pull_work;
        unary list_dsh_sessions(mv1::ListDSHSessionsRequest) -> mv1::ListDSHSessionsResponse => rpc_machine_list_dsh_sessions;
        unary read_dsh_session(mv1::ReadDSHSessionRequest) -> mv1::ReadDSHSessionResponse => rpc_machine_read_dsh_session;
        unary send_dsh_message(mv1::SendDSHMessageRequest) -> mv1::SendDSHMessageResponse => rpc_machine_send_dsh_message;
        unary dsh_session_options(mv1::DSHSessionOptionsRequest) -> mv1::DSHSessionOptionsResponse => rpc_machine_dsh_session_options;
        unary list_claude_sessions(mv1::ListClaudeSessionsRequest) -> mv1::ListClaudeSessionsResponse => rpc_machine_list_claude_sessions;
    }
}

/// `adminService`: the owner's alone (link.rs refuses an agent's call).
struct AdminSvc(Arc<Machine>);

impl MachineAdminService for AdminSvc {
    dispatch! {
        unary list_rooms(mv1::ListRoomsRequest) -> mv1::ListRoomsResponse => rpc_list_rooms;
        unary open_direct_room(mv1::OpenDirectRoomRequest) -> mv1::Room => rpc_open_direct_room;
        unary list_room_messages(mv1::ListRoomMessagesRequest) -> mv1::ListRoomMessagesResponse => rpc_list_room_messages;
        unary post_room_message(mv1::PostRoomMessageRequest) -> mv1::RoomMessage => rpc_post_room_message;
        unary create_room(mv1::CreateRoomRequest) -> mv1::Room => rpc_create_room;
        unary update_room(mv1::UpdateRoomRequest) -> mv1::Room => rpc_update_room;
        unary stop_room(mv1::StopRoomRequest) -> mv1::Room => rpc_stop_room;
        unary mark_room_seen(mv1::MarkRoomSeenRequest) -> mv1::Room => rpc_mark_room_seen;
        unary delete_room(mv1::DeleteRoomRequest) -> mv1::DeleteRoomResponse => rpc_delete_room;
        unary delete_room_message(mv1::DeleteRoomMessageRequest) -> mv1::DeleteRoomMessageResponse => rpc_delete_room_message;
        unary check_room_members(mv1::CheckRoomMembersRequest) -> mv1::CheckRoomMembersResponse => rpc_check_room_members;
        unary list_hooks(mv1::ListHooksRequest) -> mv1::ListHooksResponse => rpc_list_hooks;
        unary create_hook(mv1::CreateHookRequest) -> mv1::HookSecret => rpc_create_hook;
        unary renew_hook_secret(mv1::HookRef) -> mv1::HookSecret => rpc_renew_hook_secret;
        unary delete_hook(mv1::HookRef) -> mv1::DeleteHookResponse => rpc_delete_hook;
        unary test_hook(mv1::HookRef) -> mv1::TestHookResult => rpc_test_hook;
        unary apply_admin_command(mv1::ApplyAdminCommandRequest) -> mv1::ApplyAdminCommandResponse => rpc_apply_admin_command;
        unary push_revocations(mv1::PushRevocationsRequest) -> mv1::PushRevocationsResponse => rpc_push_revocations;
        unary list_repos(mv1::ListReposRequest) -> mv1::ListReposResponse => rpc_list_repos;
        unary list_folders(mv1::ListFoldersRequest) -> mv1::ListFoldersResponse => rpc_list_folders;
        unary start_agent_login(mv1::StartAgentLoginRequest) -> mv1::StartAgentLoginResponse => rpc_start_agent_login;
        unary change_agent_account(mv1::ChangeAgentAccountRequest) -> mv1::ChangeAgentAccountResponse => rpc_change_agent_account;
        unary test_agent(mv1::TestAgentRequest) -> mv1::TestAgentResponse => rpc_test_agent;
        unary list_exec_log(mv1::ListExecLogRequest) -> mv1::ListExecLogResponse => rpc_list_exec_log;
        unary list_dsh_sessions(mv1::ListDSHSessionsRequest) -> mv1::ListDSHSessionsResponse => rpc_list_dsh_sessions;
        unary read_dsh_session(mv1::ReadDSHSessionRequest) -> mv1::ReadDSHSessionResponse => rpc_read_dsh_session;
        unary dsh_session_options(mv1::DSHSessionOptionsRequest) -> mv1::DSHSessionOptionsResponse => rpc_dsh_session_options;
        unary list_claude_sessions(mv1::ListClaudeSessionsRequest) -> mv1::ListClaudeSessionsResponse => rpc_list_claude_sessions;
        unary read_claude_session(mv1::ReadClaudeSessionRequest) -> mv1::ReadClaudeSessionResponse => rpc_read_claude_session;
        unary continue_claude_session(mv1::ContinueClaudeSessionRequest) -> mv1::ContinueClaudeSessionResponse => rpc_continue_claude_session;
        unary list_antigravity_sessions(mv1::ListAntigravitySessionsRequest) -> mv1::ListAntigravitySessionsResponse => rpc_list_antigravity_sessions;
        unary read_antigravity_session(mv1::ReadAntigravitySessionRequest) -> mv1::ReadAntigravitySessionResponse => rpc_read_antigravity_session;
        unary search_antigravity_sessions(mv1::SearchAntigravitySessionsRequest) -> mv1::SearchAntigravitySessionsResponse => rpc_search_antigravity_sessions;
        unary get_project_ignore(mv1::GetProjectIgnoreRequest) -> mv1::GetProjectIgnoreResponse => rpc_get_project_ignore;
        unary set_project_ignore(mv1::SetProjectIgnoreRequest) -> mv1::SetProjectIgnoreResponse => rpc_set_project_ignore;
        unary list_automations(mv1::ListAutomationsRequest) -> mv1::ListAutomationsResponse => rpc_list_automations;
        unary save_automation(mv1::SaveAutomationRequest) -> mv1::SaveAutomationResponse => rpc_save_automation;
        unary delete_automation(mv1::DeleteAutomationRequest) -> mv1::DeleteAutomationResponse => rpc_delete_automation;
        unary run_automation(mv1::RunAutomationRequest) -> mv1::RunAutomationResponse => rpc_run_automation;
        unary list_automation_runs(mv1::ListAutomationRunsRequest) -> mv1::ListAutomationRunsResponse => rpc_list_automation_runs;
        unary list_held_messages(mv1::ListHeldMessagesRequest) -> mv1::ListHeldMessagesResponse => rpc_list_held_messages;
        unary release_held_message(mv1::ReleaseHeldMessageRequest) -> mv1::ReleaseHeldMessageResponse => rpc_release_held_message;
        unary set_dsh_takeover(mv1::SetDSHTakeoverRequest) -> mv1::SetDSHTakeoverResponse => rpc_set_dsh_takeover;
        unary send_dsh_message(mv1::SendDSHMessageRequest) -> mv1::SendDSHMessageResponse => rpc_send_dsh_message;
        unary interrupt_dsh_session(mv1::InterruptDSHSessionRequest) -> mv1::InterruptDSHSessionResponse => rpc_interrupt_dsh_session;
        unary prepare_dsh_bridge(mv1::PrepareDSHBridgeRequest) -> mv1::PrepareDSHBridgeResponse => rpc_prepare_dsh_bridge;
        unary install_dsh_bridge(mv1::InstallDSHBridgeRequest) -> mv1::InstallDSHBridgeResponse => rpc_install_dsh_bridge;
        unary list_custom_agents(mv1::ListCustomAgentsRequest) -> mv1::ListCustomAgentsResponse => rpc_list_custom_agents;
        unary save_custom_agent(mv1::SaveCustomAgentRequest) -> mv1::SaveCustomAgentResponse => rpc_save_custom_agent;
        unary remove_custom_agent(mv1::RemoveCustomAgentRequest) -> mv1::RemoveCustomAgentResponse => rpc_remove_custom_agent;
        unary test_custom_agent(mv1::TestCustomAgentRequest) -> mv1::TestCustomAgentResponse => rpc_test_custom_agent;
        unary list_acp_registry(mv1::ListACPRegistryRequest) -> mv1::ListACPRegistryResponse => rpc_list_acp_registry;
        unary install_acp_registry_agent(mv1::InstallACPRegistryAgentRequest) -> mv1::InstallACPRegistryAgentResponse => rpc_install_acp_registry_agent;
        unary update_agent(mv1::UpdateAgentRequest) -> mv1::UpdateAgentResponse => rpc_update_agent;
        unary update_machine(mv1::UpdateMachineRequest) -> mv1::UpdateMachineResponse => rpc_update_machine;
        unary prepare_continue(mv1::PrepareContinueRequest) -> mv1::PrepareContinueResponse => rpc_prepare_continue;
        unary check_continue(mv1::CheckContinueRequest) -> mv1::CheckContinueResponse => rpc_check_continue;
        stream read_continue_bundle(mv1::ReadContinueBundleRequest) -> mv1::ContinueChunk => rpc_read_continue_bundle;
        unary finish_continue(mv1::FinishContinueRequest) -> mv1::FinishContinueResponse => rpc_finish_continue;
        unary abort_continue(mv1::AbortContinueRequest) -> mv1::AbortContinueResponse => rpc_abort_continue;
        unary pause_room(mv1::PauseRoomRequest) -> mv1::Room => rpc_pause_room;
        unary resume_room(mv1::ResumeRoomRequest) -> mv1::Room => rpc_resume_room;
        unary reveal_independent_round(mv1::RevealIndependentRoundRequest) -> mv1::Room => rpc_reveal_independent_round;
        unary get_quota_recovery_policy(mv1::GetQuotaRecoveryPolicyRequest) -> mv1::GetQuotaRecoveryPolicyResponse => rpc_get_quota_recovery_policy;
        unary set_quota_recovery_policy(mv1::SetQuotaRecoveryPolicyRequest) -> mv1::SetQuotaRecoveryPolicyResponse => rpc_set_quota_recovery_policy;
        unary list_account_switch_log(mv1::ListAccountSwitchLogRequest) -> mv1::ListAccountSwitchLogResponse => rpc_list_account_switch_log;
        unary trigger_quota_recovery(mv1::TriggerQuotaRecoveryRequest) -> mv1::TriggerQuotaRecoveryResponse => rpc_trigger_quota_recovery;
        unary list_cli_sessions(mv1::ListCLISessionsRequest) -> mv1::ListCLISessionsResponse => rpc_list_cli_sessions;
        unary import_cli_session(mv1::ImportCLISessionRequest) -> mv1::ImportCLISessionResponse => rpc_import_cli_session;
        unary list_machine_resources(mv1::ListMachineResourcesRequest) -> mv1::ListMachineResourcesResponse => rpc_list_machine_resources;
        unary run_mini_assistant(mv1::RunMiniAssistantRequest) -> mv1::RunMiniAssistantResponse => rpc_run_mini_assistant;
        client receive_continue(mv1::ContinueChunk) -> mv1::ReceiveContinueResponse => rpc_receive_continue;
    }
}

impl Machine {
    /// The services a tunnel serves (link.go's `handler`).
    pub(crate) fn tunnel_router(self: &Arc<Self>) -> connectrpc::Router {
        let r = crate::services_m13::ops_router(self, connectrpc::Router::new());
        let r = SessionServiceExt::register(Arc::new(SessionSvc(self.clone())), r);
        let r = MachineServiceExt::register(Arc::new(MachineSvc(self.clone())), r);
        MachineAdminServiceExt::register(Arc::new(AdminSvc(self.clone())), r)
    }
}

/// Go's `connect.NewError(CodePermissionDenied, "owner only")`.
fn owner_only(p: &Principal) -> Result<()> {
    if p.kind != crate::sessions::PrincipalKind::Owner {
        return Err(cerr(ErrorCode::PermissionDenied, "owner only"));
    }
    Ok(())
}

// The sessions' calls (services.go's `sessionService`).
impl Machine {
    pub(crate) async fn rpc_start_session(
        self: &Arc<Self>,
        p: Principal,
        req: sv1::StartSessionRequest,
    ) -> Result<sv1::StartSessionResponse> {
        let s = self.sessions.start(&p, &req).await?;
        Ok(sv1::StartSessionResponse { session: buffa::MessageField::some(s), ..Default::default() })
    }

    pub(crate) async fn rpc_get_session(
        self: &Arc<Self>,
        p: Principal,
        req: sv1::GetSessionRequest,
    ) -> Result<sv1::Session> {
        self.sessions.get(&p, &req.session_id)
    }

    pub(crate) async fn rpc_list_sessions(
        self: &Arc<Self>,
        p: Principal,
        req: sv1::ListSessionsRequest,
    ) -> Result<sv1::ListSessionsResponse> {
        let (sessions, next) = self.sessions.list(&p, &req)?;
        Ok(sv1::ListSessionsResponse { sessions, next: next.into(), ..Default::default() })
    }

    pub(crate) async fn rpc_stream_events(
        self: Arc<Self>,
        p: Principal,
        req: sv1::StreamEventsRequest,
        tx: Sender<sv1::SessionEvent>,
    ) -> Result<()> {
        self.sessions.stream(&p, &req, &tx).await
    }

    pub(crate) async fn rpc_list_events(
        self: &Arc<Self>,
        p: Principal,
        req: sv1::ListEventsRequest,
    ) -> Result<sv1::ListEventsResponse> {
        self.sessions.list_events(&p, &req).await
    }

    pub(crate) async fn rpc_send_message(
        self: &Arc<Self>,
        p: Principal,
        req: sv1::SendMessageRequest,
    ) -> Result<sv1::SendMessageResponse> {
        let s = self.sessions.send_with_request(&p, &req).await?;
        Ok(sv1::SendMessageResponse { session: buffa::MessageField::some(s), ..Default::default() })
    }

    pub(crate) async fn rpc_interrupt_session(
        self: &Arc<Self>,
        p: Principal,
        req: sv1::InterruptSessionRequest,
    ) -> Result<sv1::Session> {
        self.sessions.interrupt_session(&p, &req.session_id)
    }

    pub(crate) async fn rpc_archive_session(
        self: &Arc<Self>,
        p: Principal,
        req: sv1::ArchiveSessionRequest,
    ) -> Result<sv1::Session> {
        self.sessions.archive(&p, &req.session_id).await
    }

    pub(crate) async fn rpc_unarchive_session(
        self: &Arc<Self>,
        p: Principal,
        req: sv1::UnarchiveSessionRequest,
    ) -> Result<sv1::Session> {
        self.sessions.unarchive(&p, &req.session_id).await
    }

    pub(crate) async fn rpc_delete_session(
        self: &Arc<Self>,
        p: Principal,
        req: sv1::DeleteSessionRequest,
    ) -> Result<sv1::DeleteSessionResponse> {
        self.sessions.delete(&p, &req.session_id).await?;
        Ok(sv1::DeleteSessionResponse::default())
    }

    pub(crate) async fn rpc_rename_session(
        self: &Arc<Self>,
        p: Principal,
        req: sv1::RenameSessionRequest,
    ) -> Result<sv1::Session> {
        self.sessions.rename(&p, &req.session_id, &req.title).await
    }

    pub(crate) async fn rpc_get_diff(
        self: &Arc<Self>,
        p: Principal,
        req: sv1::GetDiffRequest,
    ) -> Result<sv1::GetDiffResponse> {
        self.sessions.diff(&p, &req).await
    }

    pub(crate) async fn rpc_read_tool_output(
        self: Arc<Self>,
        p: Principal,
        req: sv1::ReadToolOutputRequest,
        tx: Sender<sv1::ToolOutputChunk>,
    ) -> Result<()> {
        self.sessions.find(&p, &req.session_id, false)?;
        let st = self.st.clone();
        let task = tokio::task::spawn_blocking(move || {
            crate::views::read_tool_output(&st, &req.session_id, &req.call_id, |c| tx.blocking_send(c))
        });
        task.await.unwrap_or_else(|e| Err(crate::plain(e)))
    }

    pub(crate) async fn rpc_push_session(
        self: &Arc<Self>,
        p: Principal,
        req: sv1::PushSessionRequest,
    ) -> Result<sv1::PushSessionResponse> {
        self.sessions.push(&p, &req.session_id).await
    }

    pub(crate) async fn rpc_rollback_session(
        self: &Arc<Self>,
        p: Principal,
        req: sv1::RollbackSessionRequest,
    ) -> Result<sv1::Session> {
        self.sessions.rollback(&p, &req).await
    }

    pub(crate) async fn rpc_preview_rollback(
        self: &Arc<Self>,
        p: Principal,
        req: sv1::PreviewRollbackRequest,
    ) -> Result<sv1::RollbackPreview> {
        self.sessions.preview_rollback(&p, &req).await
    }

    pub(crate) async fn rpc_mark_session_seen(
        self: &Arc<Self>,
        p: Principal,
        req: sv1::MarkSessionSeenRequest,
    ) -> Result<sv1::Session> {
        self.sessions.mark_seen(&p, &req).await
    }

    pub(crate) async fn rpc_set_session_pinned(
        self: &Arc<Self>,
        p: Principal,
        req: sv1::SetSessionPinnedRequest,
    ) -> Result<sv1::Session> {
        self.sessions.set_pinned(&p, &req.session_id, req.pinned)
    }

    pub(crate) async fn rpc_set_interruption_dismissed(
        self: &Arc<Self>,
        p: Principal,
        req: sv1::SetInterruptionDismissedRequest,
    ) -> Result<sv1::Session> {
        self.sessions.set_interruption_dismissed(&p, &req)
    }

    pub(crate) async fn rpc_set_session_mode(
        self: &Arc<Self>,
        p: Principal,
        req: sv1::SetSessionModeRequest,
    ) -> Result<sv1::Session> {
        self.sessions.set_mode(&p, &req.session_id, &req.mode).await
    }

    pub(crate) async fn rpc_set_session_model(
        self: &Arc<Self>,
        p: Principal,
        req: sv1::SetSessionModelRequest,
    ) -> Result<sv1::Session> {
        self.sessions.set_model(&p, &req.session_id, &req.model, &req.effort).await
    }
}

// The machine's calls (`machineService`) that are M1.5's.
impl Machine {
    /// `GetInfo`: an agent about to pick where to work waits for a fresh
    /// check of the coding agents; the owner's devices get what is known
    /// (and start the first check), or wait for a new one when the person
    /// asked (Check Again).
    pub(crate) async fn rpc_get_info(
        self: &Arc<Self>,
        p: Principal,
        req: mv1::GetInfoRequest,
    ) -> Result<mv1::GetInfoResponse> {
        use crate::sessions::PrincipalKind;
        match p.kind {
            PrincipalKind::Owner if req.recheck => {
                let agent = req.agent.trim();
                if !agent.is_empty() {
                    self.check_single_agent_on_purpose(agent).await?;
                } else {
                    // The owner's Check Again (工单 #112).
                    crate::wait_checked(self.check_agents_on_purpose()).await;
                }
                if req.rescan_hidden {
                    // The owner rescans on purpose.
                    crate::pending_m26::rescan_hidden(self);
                }
            }
            PrincipalKind::Client => crate::wait_checked(self.check_agents(false, crate::AGENTS_FRESH)).await,
            _ => {
                self.check_agents(false, crate::AGENTS_ONCE);
            }
        }
        Ok(mv1::GetInfoResponse {
            machine_id: self.machine_id.clone(),
            machine_name: self.name(),
            status: buffa::MessageField::some(self.status_for(Some(&p))),
            ..Default::default()
        })
    }

    /// `CheckSingleAgentOnPurpose`, as far as M1.3's checks go: an agent
    /// known here is checked on purpose with the others (one agent's check
    /// alone, with DSH's bridge and Claude's usage, comes with M2.6 and
    /// M4.2).
    async fn check_single_agent_on_purpose(self: &Arc<Self>, agent: &str) -> Result<()> {
        if !agent.is_empty() && self.provider(agent).is_none() {
            return Err(cerr(
                ErrorCode::InvalidArgument,
                format!("unknown agent {}", aide_base::goquote::quote(agent)),
            ));
        }
        crate::wait_checked(self.check_agents_on_purpose()).await;
        Ok(())
    }

    /// `statusFor`: the machine's status as p may see it: the screen's
    /// carries the name of a device, for the owner's devices only.
    pub(crate) fn status_for(self: &Arc<Self>, p: Option<&Principal>) -> mv1::MachineStatus {
        let mut st = self.status();
        let owner = p.is_some_and(|p| p.kind == crate::sessions::PrincipalKind::Owner);
        if owner {
            return st;
        }
        st.her = Default::default();
        st.screen = Default::default();
        st.rooms = Default::default();
        st.room_outbox = Default::default();
        st.silent_burns = Default::default();
        st.self_update = Default::default();
        for a in &mut st.agents {
            a.login = Default::default(); // its address to open is the owner's alone (工单 #118)
            a.signed_in_as.clear(); // the owner's account, theirs alone (工单 #238)
            for x in &mut a.accounts {
                x.signed_in_as.clear(); // and each of the others (工单 #294)
            }
            let name = a.name.clone();
            a.model_catalogs.retain(|c| {
                let Some(p) = p.filter(|p| p.grant.as_ref().is_some_and(|g| aide_identity::allows(&g.agents, &name)))
                else {
                    return false;
                };
                if c.scope == "isolated" {
                    return true;
                }
                let Some((_, id)) = c.scope.split_once('/') else { return false };
                self.sessions.find(p, id, false).is_ok()
            });
        }
        st
    }

    pub(crate) async fn rpc_list_projects(
        self: &Arc<Self>,
        p: Principal,
        _req: mv1::ListProjectsRequest,
    ) -> Result<mv1::ListProjectsResponse> {
        self.projects(&p, true).await
    }

    /// `projects`: the projects p may see; with base, each one's base
    /// branch (a git call per project).
    pub(crate) async fn projects(&self, p: &Principal, base: bool) -> Result<mv1::ListProjectsResponse> {
        let projects = self.st.projects()?;
        let active = self.sessions.active_by_project();
        let keeps = crate::projectname::folder_keeps(&projects);
        let mut merged = self.st.merged_projects()?;
        let mut out = mv1::ListProjectsResponse::default();
        for pr in projects {
            // The DSH plugin's install project is Aide's own, in no one's
            // list, the owner's included (工单 #283): the install card says
            // it is used.
            if pr.id == crate::projectname::AIDE_BRIDGE_PROJECT
                || p.kind == crate::sessions::PrincipalKind::Client
                    && !aide_identity::allows(&p.g().project_ids, &pr.id)
            {
                continue;
            }
            let mut mp = mv1::Project {
                project_id: pr.id.clone(),
                default_base_ref: pr.default_base_ref.clone(),
                workspace: pr.workspace,
                path: pr.path.clone(),
                description: pr.description.clone(),
                active_sessions: active.get(&pr.id).copied().unwrap_or(0),
                agents: pr.agents.clone(),
                name: pr.name.clone(),
                dsh_preset: pr.dsh_preset.clone(),
                acp_auto_allow: crate::sessionmeta::project_auto_allow(&self.st, &pr.id),
                has_antigravity_ignore: crate::pending_m51::has_rules(&pr.path),
                duplicate_of: keeps.get(&pr.id).cloned().unwrap_or_default(),
                merged_project_ids: merged.remove(&pr.id).unwrap_or_default(),
                ..Default::default()
            };
            if base {
                mp.base = crate::pending_m34::project_base(&pr).await;
            }
            out.projects.push(mp);
        }
        Ok(out)
    }
}

// The admin calls (`adminService`) whose parts are here.
impl Machine {
    pub(crate) async fn rpc_apply_admin_command(
        self: &Arc<Self>,
        p: Principal,
        req: mv1::ApplyAdminCommandRequest,
    ) -> Result<mv1::ApplyAdminCommandResponse> {
        owner_only(&p)?;
        let message = match req.settings.as_option() {
            Some(cmd) => self.apply_settings(cmd).await?,
            None => self.apply_admin_command(req.command.as_option()).await?,
        };
        Ok(mv1::ApplyAdminCommandResponse { message, ..Default::default() })
    }

    /// `ApplyAdminCommand`: verifies a root-signed command and executes it.
    pub(crate) async fn apply_admin_command(&self, signed: Option<&aide_identity::pb::Signed>) -> Result<String> {
        let trust = self.mu.lock().unwrap().trust.clone();
        let verified = match (trust, signed) {
            (Some(t), Some(s)) => {
                t.verify_admin_command(s, &self.machine_id, std::time::SystemTime::now()).map_err(|e| e.to_string())
            }
            (None, _) => Err("this machine has no owner yet".to_string()),
            (_, None) => Err("no command".to_string()),
        };
        let cmd = match verified {
            Ok(c) => c,
            Err(e) => {
                crate::pending_m17::audit_log(crate::pending_m17::AuditRecord {
                    kind: "admin".into(),
                    decision: "deny".into(),
                    reason: e.clone(),
                    ..Default::default()
                });
                return Err(cerr(ErrorCode::PermissionDenied, e));
            }
        };
        self.apply_admin(&cmd, "owner").await
    }

    /// `ApplySettings`: applies an unsigned command from one of the owner's
    /// trusted devices (the caller checked the principal): only the
    /// machine's settings, which grant nothing (projects, pausing, the name,
    /// agent defaults).
    pub(crate) async fn apply_settings(&self, cmd: &aide_identity::pb::AdminCommand) -> Result<String> {
        use aide_identity::pb::__buffa::oneof::admin_command::Command;
        match &cmd.command {
            Some(
                Command::AddProject(_)
                | Command::RemoveProject(_)
                | Command::SetPaused(_)
                | Command::SetName(_)
                | Command::SetAgentDefaults(_)
                | Command::SetAgentHidden(_)
                | Command::SetAgentPaused(_)
                | Command::SetProjectName(_)
                | Command::SetProjectPermission(_)
                | Command::SetAgentCategory(_)
                | Command::SetAgentClientName(_)
                | Command::SetAgentKickoffPack(_)
                | Command::SetProjectAutoAllow(_)
                | Command::SetAgentQuotaWarmup(_)
                | Command::MergeProjects(_),
            ) => {}
            _ => {
                crate::pending_m17::audit_log(crate::pending_m17::AuditRecord {
                    kind: "admin".into(),
                    decision: "deny".into(),
                    reason: "unsigned command that is not a setting".into(),
                    ..Default::default()
                });
                return Err(cerr(
                    ErrorCode::PermissionDenied,
                    "only settings (projects and their names, pausing, the name, agent defaults, hiding or pausing an agent) may be sent without a signature",
                ));
            }
        }
        if cmd.owner_id != self.owner_id() || cmd.target_machine_id != self.machine_id {
            return Err(cerr(ErrorCode::PermissionDenied, "settings for another owner or machine"));
        }
        let expired = match cmd.expires_at.as_option() {
            Some(t) => std::time::SystemTime::try_from(t.clone()).map_or(true, |t| std::time::SystemTime::now() > t),
            None => true,
        };
        if expired {
            return Err(cerr(ErrorCode::PermissionDenied, "expired command"));
        }
        self.apply_admin(cmd, "owner device").await
    }

    pub(crate) async fn rpc_push_revocations(
        self: &Arc<Self>,
        p: Principal,
        req: mv1::PushRevocationsRequest,
    ) -> Result<mv1::PushRevocationsResponse> {
        owner_only(&p)?;
        if let Some(rc) = req.root_chain.as_option() {
            self.accept_root_chain(rc);
        }
        self.apply_revocations(req.revocations.as_option().unwrap_or(&Default::default()));
        Ok(mv1::PushRevocationsResponse { applied: true, ..Default::default() })
    }

    pub(crate) async fn rpc_list_exec_log(
        self: &Arc<Self>,
        _p: Principal,
        _req: mv1::ListExecLogRequest,
    ) -> Result<mv1::ListExecLogResponse> {
        self.exec_log()
    }

    pub(crate) async fn rpc_update_machine(
        self: &Arc<Self>,
        p: Principal,
        req: mv1::UpdateMachineRequest,
    ) -> Result<mv1::UpdateMachineResponse> {
        owner_only(&p)?;
        self.update_machine(req.now).await
    }
}
