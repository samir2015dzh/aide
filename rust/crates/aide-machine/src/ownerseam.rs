//! How aide-owner reaches this machine (aide-session's seam traits):
//! [`Local`] implements `LocalMachine`, and M1.3 implements `MachineHost`
//! and `MachineFiles` here for the machine it opens.
//!
//! `LocalMachine` is implemented one section at a time, as each batch
//! ports the Go method (local.go) behind it: a batch adds methods only
//! under its own marker below. A method not implemented yet answers as
//! the trait's default does (not on this machine).

use std::sync::Arc;

use aide_identity::pb::{Grant, RootChain, Signed};
use aide_session::{BoxFuture, LocalMachine, MachineConfig, MachineEnd, MachineFiles, MachineHost};
use tokio_util::sync::CancellationToken;

use aide_proto::aide::{machine::v1 as mach, session::v1 as sess};

use crate::machine::Machine;
use crate::services_m15::Sender;
use crate::sessions::Principal;

/// The owner's calls of the machine's services, in process: each the
/// tunnel's handler of the same call, as the owner.
macro_rules! owner_calls {
    ($($name:ident => $rpc:ident: $req:ty => $res:ty;)*) => {
        $(
            fn $name(&self, req: $req) -> BoxFuture<'_, aide_session::Result<$res>> {
                Box::pin(self.n.$rpc(Principal::owner(), req))
            }
        )*
    };
}

/// A streaming call's handler run as the tunnel runs it, its messages
/// handed to send until send fails or the handler ends.
async fn forward<'a, T, F, Fut>(mut send: aide_session::Send<'a, T>, run: F) -> aide_session::Result<()>
where
    T: Send + 'static,
    F: FnOnce(Sender<T>) -> Fut,
    Fut: std::future::Future<Output = crate::Result<()>> + Send + 'static,
{
    let (tx, mut rx) = Sender::channel();
    let task = tokio::spawn(run(tx));
    let abort = task.abort_handle();
    let r = loop {
        match rx.recv().await {
            Some(Ok(m)) => {
                if let Err(e) = send(m) {
                    break Err(e);
                }
            }
            Some(Err(e)) => break Err(e),
            None => break Ok(()),
        }
    };
    abort.abort();
    match (r, task.await) {
        (Err(e), _) => Err(e),
        (Ok(()), Ok(Err(e))) => Err(e),
        _ => Ok(()),
    }
}

/// `Local`: how the app on a Mac that is only a machine of its owner (not
/// one of the owner's trusted devices) reaches this machine: in process,
/// as the owner reaches it end to end, for its own projects and sessions.
/// The app's local socket admits only this user, who can read the
/// machine's files anyway; nothing here adds trust. (M1.3 adds its
/// principal, the owner.)
#[derive(Clone)]
pub struct Local {
    pub(crate) n: Arc<Machine>,
}

impl Machine {
    /// `Local`.
    pub fn local(self: &Arc<Self>) -> Local {
        Local { n: self.clone() }
    }
}

impl Local {
    /// `Grants`: the grants that let a client start sessions here now: not
    /// revoked, superseded or expired; the newest version of each.
    pub fn grants(&self) -> Vec<Grant> {
        self.n.grants()
    }
}

impl LocalMachine for Local {
    fn machine_id(&self) -> String {
        self.n.machine_id().to_string()
    }

    fn name(&self) -> String {
        self.n.name()
    }

    fn owner_id(&self) -> String {
        self.n.owner_id()
    }

    // ---- M1.3 / O1.7: the local API's own (CheckAgents, GetDiagnostics) ----

    fn check_agents(&self, on_purpose: bool) {
        if on_purpose {
            drop(self.n.check_agents_on_purpose());
        } else {
            drop(self.n.check_agents(true, std::time::Duration::ZERO));
        }
    }

    // ---- M1.5 / O1.3: machines, clients, grants, devices ----

    fn grants(&self) -> Vec<Grant> {
        self.n.grants()
    }

    // ---- M1.7: what the owner's app asks of its own machine ----

    fn connected(&self) -> bool {
        self.n.connected()
    }

    fn busy(&self) -> usize {
        self.n.busy()
    }

    fn relay_url(&self) -> String {
        self.n.relay_url()
    }

    fn refused(&self) -> bool {
        self.n.refused()
    }

    fn public_key_spki(&self) -> Vec<u8> {
        self.n.public_key_spki()
    }

    fn adopt(&self, chain: &RootChain, cert: &Signed) -> aide_session::Result<()> {
        self.n.adopt(chain, cert);
        Ok(())
    }

    fn interrupt_active(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            use aide_proto::aide::session::v1::{InterruptSessionRequest, ListSessionsRequest, SessionStatus};
            let Ok(list) = self.n.rpc_list_sessions(Principal::owner(), ListSessionsRequest::default()).await else {
                return;
            };
            for s in list.sessions {
                let st = s.status;
                if st == SessionStatus::SESSION_STATUS_QUEUED
                    || st == SessionStatus::SESSION_STATUS_PREPARING
                    || st == SessionStatus::SESSION_STATUS_RUNNING
                    || st == SessionStatus::SESSION_STATUS_WAITING_INPUT
                {
                    let req = InterruptSessionRequest { session_id: s.session_id.clone(), ..Default::default() };
                    if let Err(e) = self.n.rpc_interrupt_session(Principal::owner(), req).await {
                        self.n.warn(
                            "interrupting a session before leaving",
                            &[("session", s.session_id.clone()), ("err", crate::go_text(&e))],
                        );
                    }
                }
            }
        })
    }

    fn leave_owner(&self) -> BoxFuture<'_, aide_session::Result<()>> {
        Box::pin(self.n.leave_owner())
    }

    fn info(&self) -> aide_proto::aide::machine::v1::GetInfoResponse {
        // What is known now, as GetInfo answers the owner without a recheck.
        self.n.check_agents(false, crate::AGENTS_ONCE);
        aide_proto::aide::machine::v1::GetInfoResponse {
            machine_id: self.n.machine_id.clone(),
            machine_name: self.n.name(),
            status: buffa::MessageField::some(self.n.status_for(Some(&Principal::owner()))),
            ..Default::default()
        }
    }

    fn apply_settings(&self, mut cmd: aide_identity::pb::AdminCommand) -> BoxFuture<'_, aide_session::Result<String>> {
        // `Local.ApplySettings`: a setting as the owner's devices send it
        // (MergeProjects among them, M3.7), not the local user's commands.
        cmd.owner_id = self.n.owner_id();
        cmd.target_machine_id = self.n.machine_id.clone();
        cmd.command_id = aide_identity::random_code(16);
        let expires = std::time::SystemTime::now() + std::time::Duration::from_secs(300);
        cmd.expires_at = buffa::MessageField::some(buffa_types::google::protobuf::Timestamp::from(expires));
        Box::pin(async move { self.n.apply_settings(&cmd).await })
    }

    fn list_projects(
        &self,
    ) -> BoxFuture<'_, aide_session::Result<aide_proto::aide::machine::v1::ListProjectsResponse>> {
        Box::pin(self.n.rpc_list_projects(Principal::owner(), Default::default()))
    }

    // ---- M1.4–M1.6 / O1.4: replica, sessions, work ----

    fn watch_sessions<'a>(
        &'a self,
        send: aide_session::Send<'a, aide_proto::aide::session::v1::WatchSessionsResponse>,
    ) -> BoxFuture<'a, aide_session::Result<()>> {
        let n = self.n.clone();
        Box::pin(forward(send, move |tx| n.rpc_watch_sessions(Principal::owner(), Default::default(), tx)))
    }

    fn stream_events<'a>(
        &'a self,
        req: aide_proto::aide::session::v1::StreamEventsRequest,
        send: aide_session::Send<'a, aide_proto::aide::session::v1::SessionEvent>,
    ) -> BoxFuture<'a, aide_session::Result<()>> {
        let n = self.n.clone();
        Box::pin(forward(send, move |tx| n.rpc_stream_events(Principal::owner(), req, tx)))
    }

    fn read_tool_output<'a>(
        &'a self,
        req: aide_proto::aide::session::v1::ReadToolOutputRequest,
        send: aide_session::Send<'a, aide_proto::aide::session::v1::ToolOutputChunk>,
    ) -> BoxFuture<'a, aide_session::Result<()>> {
        let n = self.n.clone();
        Box::pin(forward(send, move |tx| n.rpc_read_tool_output(Principal::owner(), req, tx)))
    }

    owner_calls! {
        list_sessions => rpc_list_sessions: sess::ListSessionsRequest => sess::ListSessionsResponse;
        list_events => rpc_list_events: sess::ListEventsRequest => sess::ListEventsResponse;
        start_session => rpc_start_session: sess::StartSessionRequest => sess::StartSessionResponse;
        send_message => rpc_send_message: sess::SendMessageRequest => sess::SendMessageResponse;
        interrupt_session => rpc_interrupt_session: sess::InterruptSessionRequest => sess::Session;
        archive_session => rpc_archive_session: sess::ArchiveSessionRequest => sess::Session;
        unarchive_session => rpc_unarchive_session: sess::UnarchiveSessionRequest => sess::Session;
        delete_session => rpc_delete_session: sess::DeleteSessionRequest => sess::DeleteSessionResponse;
        rename_session => rpc_rename_session: sess::RenameSessionRequest => sess::Session;
        set_session_mode => rpc_set_session_mode: sess::SetSessionModeRequest => sess::Session;
        set_session_model => rpc_set_session_model: sess::SetSessionModelRequest => sess::Session;
        read_attachment => rpc_read_attachment: sess::ReadAttachmentRequest => sess::ReadAttachmentResponse;
        rollback_session => rpc_rollback_session: sess::RollbackSessionRequest => sess::Session;
        preview_rollback => rpc_preview_rollback: sess::PreviewRollbackRequest => sess::RollbackPreview;
        fork_session => rpc_fork_session: sess::ForkSessionRequest => sess::Session;
        list_checkpoints => rpc_list_checkpoints: sess::ListCheckpointsRequest => sess::ListCheckpointsResponse;
        clear_checkpoints => rpc_clear_checkpoints: sess::ClearCheckpointsRequest => sess::ClearCheckpointsResponse;
        mark_session_seen => rpc_mark_session_seen: sess::MarkSessionSeenRequest => sess::Session;
        set_session_pinned => rpc_set_session_pinned: sess::SetSessionPinnedRequest => sess::Session;
        set_interruption_dismissed => rpc_set_interruption_dismissed: sess::SetInterruptionDismissedRequest => sess::Session;
        set_session_draft => rpc_set_session_draft: sess::SetSessionDraftRequest => sess::Session;
        answer_question => rpc_answer_question: sess::AnswerQuestionRequest => sess::Session;
        get_diff => rpc_get_diff: sess::GetDiffRequest => sess::GetDiffResponse;
        get_session_insights => rpc_get_session_insights: sess::GetSessionInsightsRequest => sess::SessionInsights;
        get_session_pull_request => rpc_get_session_pull_request: sess::GetSessionPullRequestRequest => sess::SessionPullRequest;
        push_session => rpc_push_session: sess::PushSessionRequest => sess::PushSessionResponse;
        set_session_auto_allow => rpc_set_session_auto_allow: sess::SetSessionAutoAllowRequest => sess::Session;
        rescue_session => rpc_rescue_session: sess::RescueSessionRequest => sess::Session;
        warm_session_cache => rpc_warm_session_cache: sess::WarmSessionCacheRequest => sess::Session;
        set_session_auto_warmup => rpc_set_session_auto_warmup: sess::SetSessionAutoWarmupRequest => sess::Session;
        get_session_stats => rpc_get_session_stats: sess::GetSessionStatsRequest => sess::AntigravitySessionStats;
        list_hooks => rpc_list_hooks: mach::ListHooksRequest => mach::ListHooksResponse;
        create_hook => rpc_create_hook: mach::CreateHookRequest => mach::HookSecret;
        renew_hook_secret => rpc_renew_hook_secret: mach::HookRef => mach::HookSecret;
        delete_hook => rpc_delete_hook: mach::HookRef => mach::DeleteHookResponse;
        test_hook => rpc_test_hook: mach::HookRef => mach::TestHookResult;
    }

    // M3.5: automations (automations.go, automationruns.go).
    owner_calls! {
        list_automations => rpc_list_automations: mach::ListAutomationsRequest => mach::ListAutomationsResponse;
        save_automation => rpc_save_automation: mach::SaveAutomationRequest => mach::SaveAutomationResponse;
        delete_automation => rpc_delete_automation: mach::DeleteAutomationRequest => mach::DeleteAutomationResponse;
        run_automation => rpc_run_automation: mach::RunAutomationRequest => mach::RunAutomationResponse;
        list_automation_runs => rpc_list_automation_runs: mach::ListAutomationRunsRequest => mach::ListAutomationRunsResponse;
    }

    // M3.1: rooms (rooms.go, rooms_modes.go, roomresend.go).
    owner_calls! {
        list_rooms => rpc_list_rooms: mach::ListRoomsRequest => mach::ListRoomsResponse;
        open_direct_room => rpc_open_direct_room: mach::OpenDirectRoomRequest => mach::Room;
        list_room_messages => rpc_list_room_messages: mach::ListRoomMessagesRequest => mach::ListRoomMessagesResponse;
        post_room_message => rpc_post_room_message: mach::PostRoomMessageRequest => mach::RoomMessage;
        create_room => rpc_create_room: mach::CreateRoomRequest => mach::Room;
        update_room => rpc_update_room: mach::UpdateRoomRequest => mach::Room;
        stop_room => rpc_stop_room: mach::StopRoomRequest => mach::Room;
        mark_room_seen => rpc_mark_room_seen: mach::MarkRoomSeenRequest => mach::Room;
        delete_room => rpc_delete_room: mach::DeleteRoomRequest => mach::DeleteRoomResponse;
        delete_room_message => rpc_delete_room_message: mach::DeleteRoomMessageRequest => mach::DeleteRoomMessageResponse;
        pause_room => rpc_pause_room: mach::PauseRoomRequest => mach::Room;
        resume_room => rpc_resume_room: mach::ResumeRoomRequest => mach::Room;
        reveal_independent_round => rpc_reveal_independent_round: mach::RevealIndependentRoundRequest => mach::Room;
    }

    // M3.2: rooms II (roomcheck.go).
    owner_calls! {
        check_room_members => rpc_check_room_members: mach::CheckRoomMembersRequest => mach::CheckRoomMembersResponse;
    }

    // M5.3: DSH's own sessions, taking one over, the Aide plugin.
    owner_calls! {
        list_dsh_sessions => rpc_list_dsh_sessions: mach::ListDSHSessionsRequest => mach::ListDSHSessionsResponse;
        read_dsh_session => rpc_read_dsh_session: mach::ReadDSHSessionRequest => mach::ReadDSHSessionResponse;
        set_dsh_takeover => rpc_set_dsh_takeover: mach::SetDSHTakeoverRequest => mach::SetDSHTakeoverResponse;
        send_dsh_message => rpc_send_dsh_message: mach::SendDSHMessageRequest => mach::SendDSHMessageResponse;
        interrupt_dsh_session => rpc_interrupt_dsh_session: mach::InterruptDSHSessionRequest => mach::InterruptDSHSessionResponse;
        dsh_session_queue => rpc_dsh_session_queue: mach::DSHSessionQueueRequest => mach::DSHSessionQueueResponse;
        update_dsh_queue => rpc_update_dsh_queue: mach::UpdateDSHQueueRequest => mach::DSHSessionQueueResponse;
        prepare_dsh_bridge => rpc_prepare_dsh_bridge: mach::PrepareDSHBridgeRequest => mach::PrepareDSHBridgeResponse;
        install_dsh_bridge => rpc_install_dsh_bridge: mach::InstallDSHBridgeRequest => mach::InstallDSHBridgeResponse;
        dsh_session_options => rpc_dsh_session_options: mach::DSHSessionOptionsRequest => mach::DSHSessionOptionsResponse;
    }

    // ---- M3.x / O1.5: machine features ----

    // M3.6: the owner's own machine's work counts, added up in process
    // (work.go).
    fn work_seq(&self) -> i64 {
        self.n.st.work_seq()
    }

    #[allow(clippy::type_complexity)]
    fn count_work<'a>(
        &'a self,
        buckets: &'a [aide_session::workstats::Bound],
        whole: aide_session::workstats::Bound,
    ) -> BoxFuture<
        'a,
        aide_session::Result<(
            Vec<aide_session::workstats::Row>,
            Vec<aide_session::workstats::Row>,
            std::collections::HashMap<i64, aide_session::workstats::WorkKey>,
        )>,
    > {
        Box::pin(self.n.count_work_local(buckets, whole))
    }

    // ---- M3.7, M4.x / O1.6: bots, quota, erase ----

    // M4.2: an agent's sign-in from Aide, its accounts, its CLI's update.
    owner_calls! {
        start_agent_login => rpc_start_agent_login: mach::StartAgentLoginRequest => mach::StartAgentLoginResponse;
        change_agent_account => rpc_change_agent_account: mach::ChangeAgentAccountRequest => mach::ChangeAgentAccountResponse;
        update_agent => rpc_update_agent: mach::UpdateAgentRequest => mach::UpdateAgentResponse;
    }

    // M4.1: the quota recovery's policy, its log, a recovery by hand.
    owner_calls! {
        get_quota_recovery_policy => rpc_get_quota_recovery_policy: mach::GetQuotaRecoveryPolicyRequest => mach::GetQuotaRecoveryPolicyResponse;
        set_quota_recovery_policy => rpc_set_quota_recovery_policy: mach::SetQuotaRecoveryPolicyRequest => mach::SetQuotaRecoveryPolicyResponse;
        list_account_switch_log => rpc_list_account_switch_log: mach::ListAccountSwitchLogRequest => mach::ListAccountSwitchLogResponse;
        trigger_quota_recovery => rpc_trigger_quota_recovery: mach::TriggerQuotaRecoveryRequest => mach::TriggerQuotaRecoveryResponse;
    }

    // ---- The owner seam: the rest of local.go that the owner's own
    // device asks of its machine (each the machine service's call of the
    // same name, as the owner; Go's `Local` method in brackets) ----

    // `CheckAgentsSync`: one agent checked again (or all, on purpose),
    // waited for.
    fn check_agents_sync<'a>(&'a self, rescan_hidden: bool, agent: &'a str) -> BoxFuture<'a, aide_session::Result<()>> {
        Box::pin(async move {
            if !agent.trim().is_empty() {
                self.n.check_single_agent_on_purpose(agent).await?;
            } else {
                crate::wait_checked(self.n.check_agents_on_purpose()).await;
            }
            if rescan_hidden {
                self.n.rescan_hidden();
            }
            Ok(())
        })
    }

    // `RescanAgents`: the coding agents checked again, then the hidden
    // ones that show again listed once more; in the background.
    fn rescan_agents(&self) {
        let n = self.n.clone();
        tokio::spawn(async move {
            crate::wait_checked(n.check_agents_on_purpose()).await;
            n.rescan_hidden();
        });
    }

    // `Diagnostics` (diagnostics.go).
    fn diagnostics(&self) -> String {
        self.n.diagnostics()
    }

    // The custom agents and the official ACP Registry's (customagents.go,
    // acpregistry.go), and Claude Code's own sessions (claudesessions.go).
    owner_calls! {
        list_custom_agents => rpc_list_custom_agents: mach::ListCustomAgentsRequest => mach::ListCustomAgentsResponse;
        save_custom_agent => rpc_save_custom_agent: mach::SaveCustomAgentRequest => mach::SaveCustomAgentResponse;
        remove_custom_agent => rpc_remove_custom_agent: mach::RemoveCustomAgentRequest => mach::RemoveCustomAgentResponse;
        test_custom_agent => rpc_test_custom_agent: mach::TestCustomAgentRequest => mach::TestCustomAgentResponse;
        list_acp_registry => rpc_list_acp_registry: mach::ListACPRegistryRequest => mach::ListACPRegistryResponse;
        install_acp_registry_agent => rpc_install_acp_registry_agent: mach::InstallACPRegistryAgentRequest => mach::InstallACPRegistryAgentResponse;
        list_claude_sessions => rpc_list_claude_sessions: mach::ListClaudeSessionsRequest => mach::ListClaudeSessionsResponse;
        read_claude_session => rpc_read_claude_session: mach::ReadClaudeSessionRequest => mach::ReadClaudeSessionResponse;
        continue_claude_session => rpc_continue_claude_session: mach::ContinueClaudeSessionRequest => mach::ContinueClaudeSessionResponse;
    }

    // `Clients`: the agents that reached this machine.
    fn clients(&self) -> Vec<aide_session::KnownClient> {
        self.n
            .known_clients()
            .into_iter()
            .map(|(id, c)| aide_session::KnownClient {
                id,
                grant_id: c.grant_id,
                label: c.label,
                seen: (c.seen > 0).then(|| aide_base::unixtime::from_unix(c.seen, 0)),
            })
            .collect()
    }

    // `RevokedGrants`.
    fn revoked_grants(&self) -> Vec<String> {
        self.n.mu.lock().unwrap().revocations.revoked_grant_ids.clone()
    }

    // `PushRevocations`.
    fn push_revocations(
        &self,
        r: &aide_identity::pb::RevocationList,
        chain: Option<&RootChain>,
    ) -> aide_session::Result<()> {
        if let Some(rc) = chain {
            self.n.accept_root_chain(rc);
        }
        self.n.apply_revocations(r);
        Ok(())
    }

    // `HeldMessages` and `ReleaseHeldMessage` (held.go).
    fn held_messages(&self) -> aide_session::Result<mach::ListHeldMessagesResponse> {
        Ok(self.n.held_messages())
    }

    fn release_held_message<'a>(&'a self, id: &'a str, release: bool) -> BoxFuture<'a, aide_session::Result<()>> {
        Box::pin(self.n.release_held_message(id, release))
    }

    // `GetProjectIgnore` and `SetProjectIgnore`.
    fn get_project_ignore(&self, project_id: &str) -> aide_session::Result<mach::GetProjectIgnoreResponse> {
        self.n.get_project_ignore(project_id)
    }

    fn set_project_ignore(
        &self,
        project_id: &str,
        content: &str,
    ) -> aide_session::Result<mach::SetProjectIgnoreResponse> {
        self.n.set_project_ignore(project_id, content)
    }

    owner_calls! {
        list_repos => rpc_list_repos: mach::ListReposRequest => mach::ListReposResponse;
        list_folders => rpc_list_folders: mach::ListFoldersRequest => mach::ListFoldersResponse;
        test_agent => rpc_test_agent: mach::TestAgentRequest => mach::TestAgentResponse;
        update_machine => rpc_update_machine: mach::UpdateMachineRequest => mach::UpdateMachineResponse;
        list_exec_log => rpc_list_exec_log: mach::ListExecLogRequest => mach::ListExecLogResponse;
        list_antigravity_sessions => rpc_list_antigravity_sessions: mach::ListAntigravitySessionsRequest => mach::ListAntigravitySessionsResponse;
        search_antigravity_sessions => rpc_search_antigravity_sessions: mach::SearchAntigravitySessionsRequest => mach::SearchAntigravitySessionsResponse;
        read_antigravity_session => rpc_read_antigravity_session: mach::ReadAntigravitySessionRequest => mach::ReadAntigravitySessionResponse;
        run_mini_assistant => rpc_run_mini_assistant: mach::RunMiniAssistantRequest => mach::RunMiniAssistantResponse;
        prepare_continue => rpc_prepare_continue: mach::PrepareContinueRequest => mach::PrepareContinueResponse;
        check_continue => rpc_check_continue: mach::CheckContinueRequest => mach::CheckContinueResponse;
        finish_continue => rpc_finish_continue: mach::FinishContinueRequest => mach::FinishContinueResponse;
        abort_continue => rpc_abort_continue: mach::AbortContinueRequest => mach::AbortContinueResponse;
        restart_session => rpc_restart_session: sess::RestartSessionRequest => sess::RestartSessionResponse;
        list_agent_todos => rpc_list_agent_todos: sess::ListAgentTodosRequest => sess::ListAgentTodosResponse;
        upsert_agent_todo => rpc_upsert_agent_todo: sess::UpsertAgentTodoRequest => sess::UpsertAgentTodoResponse;
        delete_agent_todo => rpc_delete_agent_todo: sess::DeleteAgentTodoRequest => sess::DeleteAgentTodoResponse;
        get_session => rpc_get_session: sess::GetSessionRequest => sess::Session;
        handoff_session => rpc_handoff_session: sess::HandoffSessionRequest => sess::HandoffSessionResponse;
        list_cli_sessions => rpc_list_cli_sessions: mach::ListCLISessionsRequest => mach::ListCLISessionsResponse;
        import_cli_session => rpc_import_cli_session: mach::ImportCLISessionRequest => mach::ImportCLISessionResponse;
        list_machine_resources => rpc_list_machine_resources: mach::ListMachineResourcesRequest => mach::ListMachineResourcesResponse;
    }

    // `ReadContinue`: each piece handed on as it is read.
    fn read_continue_bundle(
        &self,
        req: mach::ReadContinueBundleRequest,
        out: tokio::sync::mpsc::Sender<mach::ContinueChunk>,
    ) -> BoxFuture<'_, aide_session::Result<()>> {
        let n = self.n.clone();
        Box::pin(async move {
            let (tx, mut rx) = Sender::channel();
            let task = tokio::spawn(async move { n.rpc_read_continue_bundle(Principal::owner(), req, tx).await });
            let abort = task.abort_handle();
            let r = loop {
                match rx.recv().await {
                    Some(Ok(m)) => {
                        if out.send(m).await.is_err() {
                            break Ok(());
                        }
                    }
                    Some(Err(e)) => break Err(e),
                    None => break Ok(()),
                }
            };
            abort.abort();
            match (r, task.await) {
                (Err(e), _) => Err(e),
                (Ok(()), Ok(Err(e))) => Err(e),
                _ => Ok(()),
            }
        })
    }

    // `ReceiveContinue`: a session made of the pieces as they come.
    fn receive_continue(
        &self,
        pieces: tokio::sync::mpsc::Receiver<aide_session::Result<mach::ContinueChunk>>,
    ) -> BoxFuture<'_, aide_session::Result<mach::ReceiveContinueResponse>> {
        use futures_util::StreamExt as _;
        let p = Principal::owner();
        Box::pin(async move {
            let pieces = futures_util::stream::unfold(pieces, |mut rx| async move { rx.recv().await.map(|m| (m, rx)) });
            let s = self.n.sessions.receive_continue(&p, pieces.boxed()).await?;
            Ok(mach::ReceiveContinueResponse { session: buffa::MessageField::some(s), ..Default::default() })
        })
    }
}

// ---- M1.3: MachineHost and MachineFiles ----

/// `MachineHost`: the machines this device opens, with what a host of
/// them gives each (its log, coding agents, how it reaches the relay); the
/// owner's Config sets the rest (MachineConfig).
#[derive(Clone, Default)]
pub struct Host {
    pub base: crate::Config,
}

impl Host {
    fn config(&self, cfg: &MachineConfig) -> crate::Config {
        crate::Config { data_dir: cfg.data_dir.clone(), self_erase: cfg.self_erase, ..self.base.clone() }
    }
}

/// `*machine.Machine` opened without running (`MachineFiles`): closed when
/// dropped.
struct Files(Arc<Machine>);

impl Drop for Files {
    fn drop(&mut self) {
        self.0.close();
    }
}

impl MachineFiles for Files {
    fn machine_id(&self) -> String {
        self.0.machine_id().to_string()
    }

    fn public_key_spki(&self) -> Vec<u8> {
        self.0.public_key_spki()
    }

    fn paired(&self) -> bool {
        self.0.paired()
    }

    fn owner_id(&self) -> String {
        self.0.owner_id()
    }

    fn install(&self, owner_id: &str, relay_url: &str, chain: &RootChain, cert: &Signed) -> aide_session::Result<()> {
        self.0.install(owner_id, relay_url, chain, cert)
    }

    fn set_name(&self, name: &str) -> aide_session::Result<()> {
        self.0.set_name(name)
    }

    fn log_in<'a>(
        &'a self,
        relay_url: &'a str,
        account: &'a str,
        password: &'a str,
        label: &'a str,
    ) -> BoxFuture<'a, aide_session::Result<()>> {
        Box::pin(async move { self.0.log_in(relay_url, account, password, label, &mut std::io::sink()).await })
    }
}

impl MachineHost for Host {
    fn open(&self, cfg: &MachineConfig) -> aide_session::Result<Box<dyn MachineFiles>> {
        Ok(Box::new(Files(Machine::open(self.config(cfg))?)))
    }

    fn start(
        &self,
        cfg: &MachineConfig,
        stop: CancellationToken,
    ) -> aide_session::Result<(Arc<dyn LocalMachine>, BoxFuture<'static, MachineEnd>)> {
        let n = Machine::open(self.config(cfg))?;
        let local: Arc<dyn LocalMachine> = Arc::new(n.local());
        let end = Box::pin(async move {
            let r = n.run(stop.clone()).await;
            n.shutdown().await;
            match r {
                Ok(()) => MachineEnd::Stopped,
                Err(e) if crate::text(&e) == crate::link::ERR_ERASED => MachineEnd::Erased,
                Err(e) => MachineEnd::Failed(crate::go_text(&e)),
            }
        });
        Ok((local, end))
    }

    fn retire(&self, cfg: &MachineConfig) -> aide_session::Result<()> {
        crate::open::retire(self.config(cfg))
    }

    fn erase_her(&self, cfg: &MachineConfig) -> aide_session::Result<()> {
        crate::erase::erase_her(self.config(cfg))
    }

    fn erase(&self, cfg: &MachineConfig, keep_dir: &std::path::Path) -> aide_session::Result<Vec<String>> {
        crate::erase::erase(self.config(cfg), keep_dir)
    }
}
