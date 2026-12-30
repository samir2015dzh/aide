//! The seam where this device's own execution machine plugs in (Go's
//! `machine.Local`, the in-process access to `internal/machine`).
//!
//! The owner reaches a machine one way everywhere: when it is this
//! device's own (`o.local()`, with its id), it asks it in process; else it
//! asks it end to end, through the relay. A phone never has one (its core
//! opens the owner with `no_local_machine`), and the Rust machine (工单
//! #320 M) is not there yet: until it is, `local()` is None and every
//! call takes the second way.
//!
//! The trait's methods take and answer the same messages as the machine's
//! services do end to end (aide-peer's `Machine`), so each call site has
//! one message type on both ways. A method a batch needs is added here
//! with a default that refuses, `Box::pin(async { Err(not_local("X")) })`
//! ([`not_local`]): the machine implements what it does.

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;

use aide_identity::pb::{RootChain, Signed};
use aide_proto::aide::machine::v1 as mach;
use aide_proto::aide::session::v1 as sess;
use aide_proto::aide::{machine::v1 as machine, session::v1 as session};
use tokio_util::sync::CancellationToken;

/// A boxed future, for the trait's async methods (`crate::Result` in it).
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// `machine.Local`: this device's execution machine, in process.
pub trait LocalMachine: Send + Sync {
    /// `MachineID`.
    fn machine_id(&self) -> String;

    /// `Name`: its name, as it reports it.
    fn name(&self) -> String;

    /// `Connected`: whether its relay connection is up.
    fn connected(&self) -> bool {
        false
    }

    /// `Busy`: the sessions a restart would stop.
    fn busy(&self) -> usize {
        0
    }

    /// `OwnerID`, `RelayURL`: the owner it belongs to and its relay, which
    /// a machine-only profile shows as its own (machineOnlyStatus).
    fn owner_id(&self) -> String {
        String::new()
    }

    fn relay_url(&self) -> String {
        String::new()
    }

    /// `Refused`: whether the relay refuses it (it was removed).
    fn refused(&self) -> bool {
        false
    }

    /// `PublicKeySPKI`: its key, which a login asks the server to certify
    /// (joiner).
    fn public_key_spki(&self) -> Vec<u8> {
        Vec::new()
    }

    /// `Adopt`: takes the cert that makes it this device's own, and the
    /// chain listing the device (rebindLocalMachine).
    fn adopt(&self, chain: &RootChain, cert: &Signed) -> crate::Result<()> {
        let _ = (chain, cert);
        Err(not_local("Adopt"))
    }

    /// `Local().InterruptActive`: stops the turns under way.
    fn interrupt_active(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }

    /// `LeaveOwner`: has the relay remove this machine from its owner.
    fn leave_owner(&self) -> BoxFuture<'_, crate::Result<()>> {
        Box::pin(async { Err(not_local("LeaveOwner")) })
    }

    // ---- O1.7: the local API's own (CheckAgents, GetDiagnostics) ----

    /// `CheckAgents`: checks its coding agents again in the background
    /// (on_purpose: the owner asked).
    fn check_agents(&self, on_purpose: bool) {
        let _ = on_purpose;
    }

    /// `RescanAgents`: checks them again, the hidden ones too, in the
    /// background.
    fn rescan_agents(&self) {}

    /// `CheckAgentsSync`: checks one agent again and waits for it.
    fn check_agents_sync<'a>(&'a self, rescan_hidden: bool, agent: &'a str) -> BoxFuture<'a, crate::Result<()>> {
        let _ = (rescan_hidden, agent);
        Box::pin(async { Err(not_local("CheckAgentsSync")) })
    }

    /// `Diagnostics`: what GetDiagnostics says of it, lines ending in a
    /// newline.
    fn diagnostics(&self) -> String {
        String::new()
    }

    // ---- O1.3: machines, clients, grants, devices (methods go below this line) ----

    /// `Info`: its id, name and state, as GetInfo answers end to end.
    fn info(&self) -> aide_proto::aide::machine::v1::GetInfoResponse {
        aide_proto::aide::machine::v1::GetInfoResponse {
            machine_id: self.machine_id(),
            machine_name: self.name(),
            ..Default::default()
        }
    }

    /// `ApplySettings`: an admin command that is a setting (projects,
    /// pausing, its name, the coding agents' settings), unsigned: its
    /// answer, as ApplyAdminCommand's message.
    fn apply_settings(&self, cmd: aide_identity::pb::AdminCommand) -> BoxFuture<'_, crate::Result<String>> {
        let _ = cmd;
        Box::pin(async { Err(not_local("ApplySettings")) })
    }

    /// `ListProjects`.
    fn list_projects(&self) -> BoxFuture<'_, crate::Result<aide_proto::aide::machine::v1::ListProjectsResponse>> {
        Box::pin(async { Err(not_local("ListProjects")) })
    }

    /// `Grants`: the grants it holds that let agents in (a machine only
    /// lists them as its agents).
    fn grants(&self) -> Vec<aide_identity::pb::Grant> {
        Vec::new()
    }

    /// `Clients`: the agents that reached it.
    fn clients(&self) -> Vec<crate::KnownClient> {
        Vec::new()
    }

    /// `RevokedGrants`: the grants the owner's revocations it applied
    /// name.
    fn revoked_grants(&self) -> Vec<String> {
        Vec::new()
    }

    /// `PushRevocations`: the owner's revocations, with the chain that
    /// signs them.
    fn push_revocations(&self, r: &aide_identity::pb::RevocationList, chain: Option<&RootChain>) -> crate::Result<()> {
        let _ = (r, chain);
        Err(not_local("PushRevocations"))
    }

    /// `HeldMessages`: the messages it holds for the owner
    /// (docs/agent-messages.md §15.5).
    fn held_messages(&self) -> crate::Result<aide_proto::aide::machine::v1::ListHeldMessagesResponse> {
        Err(not_local("HeldMessages"))
    }

    /// `ReleaseHeldMessage`: releases one to its session, or discards it.
    fn release_held_message<'a>(&'a self, id: &'a str, release: bool) -> BoxFuture<'a, crate::Result<()>> {
        let _ = (id, release);
        Box::pin(async { Err(not_local("ReleaseHeldMessage")) })
    }

    /// `GetProjectIgnore` and `SetProjectIgnore`: a project's
    /// .antigravityignore (工单 #216).
    fn get_project_ignore(
        &self,
        project_id: &str,
    ) -> crate::Result<aide_proto::aide::machine::v1::GetProjectIgnoreResponse> {
        let _ = project_id;
        Err(not_local("GetProjectIgnore"))
    }

    fn set_project_ignore(
        &self,
        project_id: &str,
        content: &str,
    ) -> crate::Result<aide_proto::aide::machine::v1::SetProjectIgnoreResponse> {
        let _ = (project_id, content);
        Err(not_local("SetProjectIgnore"))
    }

    // ---- O1.4: replica, sessions, work (methods go below this line) ----

    /// `WatchSessions`: hands on its session changes, from a first message
    /// once the watch is in place, until send fails or the future goes.
    fn watch_sessions<'a>(
        &'a self,
        send: crate::Send<'a, aide_proto::aide::session::v1::WatchSessionsResponse>,
    ) -> BoxFuture<'a, crate::Result<()>> {
        let _ = send;
        Box::pin(async { Err(not_local("WatchSessions")) })
    }

    /// `StreamEvents`.
    fn stream_events<'a>(
        &'a self,
        req: aide_proto::aide::session::v1::StreamEventsRequest,
        send: crate::Send<'a, aide_proto::aide::session::v1::SessionEvent>,
    ) -> BoxFuture<'a, crate::Result<()>> {
        let _ = (req, send);
        Box::pin(async { Err(not_local("StreamEvents")) })
    }

    /// `ReadToolOutput`.
    fn read_tool_output<'a>(
        &'a self,
        req: aide_proto::aide::session::v1::ReadToolOutputRequest,
        send: crate::Send<'a, aide_proto::aide::session::v1::ToolOutputChunk>,
    ) -> BoxFuture<'a, crate::Result<()>> {
        let _ = (req, send);
        Box::pin(async { Err(not_local("ReadToolOutput")) })
    }

    /// `WorkSeq`: where its work counts are (work.go's screenWorkVersion).
    fn work_seq(&self) -> i64 {
        0
    }

    /// `CountWork`: its own work counts in the buckets (QueryWork): the
    /// sessions' rows, the turns' rows, and the keys they name.
    #[allow(clippy::type_complexity)]
    fn count_work<'a>(
        &'a self,
        buckets: &'a [crate::workstats::Bound],
        whole: crate::workstats::Bound,
    ) -> BoxFuture<
        'a,
        crate::Result<(
            Vec<crate::workstats::Row>,
            Vec<crate::workstats::Row>,
            std::collections::HashMap<i64, crate::workstats::WorkKey>,
        )>,
    > {
        let _ = (buckets, whole);
        Box::pin(async { Err(not_local("CountWork")) })
    }

    crate::local_calls! {
        list_sessions("ListSessions"): session::ListSessionsRequest => session::ListSessionsResponse;
        list_events("ListEvents"): session::ListEventsRequest => session::ListEventsResponse;
        start_session("Start"): session::StartSessionRequest => session::StartSessionResponse;
        send_message("SendWithRequest"): session::SendMessageRequest => session::SendMessageResponse;
        interrupt_session("Interrupt"): session::InterruptSessionRequest => session::Session;
        archive_session("Archive"): session::ArchiveSessionRequest => session::Session;
        unarchive_session("Unarchive"): session::UnarchiveSessionRequest => session::Session;
        delete_session("Delete"): session::DeleteSessionRequest => session::DeleteSessionResponse;
        rename_session("Rename"): session::RenameSessionRequest => session::Session;
        set_session_mode("SetSessionMode"): session::SetSessionModeRequest => session::Session;
        set_session_model("SetSessionModel"): session::SetSessionModelRequest => session::Session;
        read_attachment("ReadAttachment"): session::ReadAttachmentRequest => session::ReadAttachmentResponse;
        rollback_session("Rollback"): session::RollbackSessionRequest => session::Session;
        preview_rollback("PreviewRollback"): session::PreviewRollbackRequest => session::RollbackPreview;
        fork_session("Fork"): session::ForkSessionRequest => session::Session;
        list_checkpoints("ListCheckpoints"): session::ListCheckpointsRequest => session::ListCheckpointsResponse;
        clear_checkpoints("ClearCheckpoints"): session::ClearCheckpointsRequest => session::ClearCheckpointsResponse;
        mark_session_seen("MarkSeen"): session::MarkSessionSeenRequest => session::Session;
        set_session_pinned("SetPinned"): session::SetSessionPinnedRequest => session::Session;
        set_interruption_dismissed("SetInterruptionDismissed"): session::SetInterruptionDismissedRequest => session::Session;
        set_session_draft("SetDraft"): session::SetSessionDraftRequest => session::Session;
        answer_question("AnswerQuestion"): session::AnswerQuestionRequest => session::Session;
        get_diff("Diff"): session::GetDiffRequest => session::GetDiffResponse;
        get_session_insights("Insights"): session::GetSessionInsightsRequest => session::SessionInsights;
        get_session_pull_request("PullRequest"): session::GetSessionPullRequestRequest => session::SessionPullRequest;
        push_session("Push"): session::PushSessionRequest => session::PushSessionResponse;
        set_session_auto_allow("SetSessionAutoAllow"): session::SetSessionAutoAllowRequest => session::Session;
        rescue_session("Rescue"): session::RescueSessionRequest => session::Session;
        warm_session_cache("WarmSessionCache"): session::WarmSessionCacheRequest => session::Session;
        set_session_auto_warmup("SetSessionAutoWarmup"): session::SetSessionAutoWarmupRequest => session::Session;
        get_session_stats("SessionStats"): session::GetSessionStatsRequest => session::AntigravitySessionStats;
        list_hooks("ListHooks"): machine::ListHooksRequest => machine::ListHooksResponse;
        create_hook("CreateHook"): machine::CreateHookRequest => machine::HookSecret;
        renew_hook_secret("RenewHookSecret"): machine::HookRef => machine::HookSecret;
        delete_hook("DeleteHook"): machine::HookRef => machine::DeleteHookResponse;
        test_hook("TestHook"): machine::HookRef => machine::TestHookResult;
    }

    // ---- O1.5: machine features (methods go below this line) ----

    // What the owner asks of this device's own machine for a machine's
    // features (owner.go's features, restart_and_rooms.go, continue.go,
    // todos_and_commands.go): each is the machine service's call of the
    // same name, in process (Go's `machine.Local` method in brackets).

    /// `FindRepos`.
    fn list_repos(
        &self,
        req: aide_proto::aide::machine::v1::ListReposRequest,
    ) -> BoxFuture<'_, crate::Result<aide_proto::aide::machine::v1::ListReposResponse>> {
        let _ = req;
        Box::pin(async { Err(not_local("FindRepos")) })
    }

    /// `ListFolders`.
    fn list_folders(
        &self,
        req: aide_proto::aide::machine::v1::ListFoldersRequest,
    ) -> BoxFuture<'_, crate::Result<aide_proto::aide::machine::v1::ListFoldersResponse>> {
        let _ = req;
        Box::pin(async { Err(not_local("ListFolders")) })
    }

    /// `StartAgentLoginTo`.
    fn start_agent_login(
        &self,
        req: aide_proto::aide::machine::v1::StartAgentLoginRequest,
    ) -> BoxFuture<'_, crate::Result<aide_proto::aide::machine::v1::StartAgentLoginResponse>> {
        let _ = req;
        Box::pin(async { Err(not_local("StartAgentLoginTo")) })
    }

    /// `ChangeAgentAccount`.
    fn change_agent_account(
        &self,
        req: aide_proto::aide::machine::v1::ChangeAgentAccountRequest,
    ) -> BoxFuture<'_, crate::Result<aide_proto::aide::machine::v1::ChangeAgentAccountResponse>> {
        let _ = req;
        Box::pin(async { Err(not_local("ChangeAgentAccount")) })
    }

    /// `TestAgent`.
    fn test_agent(
        &self,
        req: aide_proto::aide::machine::v1::TestAgentRequest,
    ) -> BoxFuture<'_, crate::Result<aide_proto::aide::machine::v1::TestAgentResponse>> {
        let _ = req;
        Box::pin(async { Err(not_local("TestAgent")) })
    }

    /// `CustomAgents`.
    fn list_custom_agents(
        &self,
        req: aide_proto::aide::machine::v1::ListCustomAgentsRequest,
    ) -> BoxFuture<'_, crate::Result<aide_proto::aide::machine::v1::ListCustomAgentsResponse>> {
        let _ = req;
        Box::pin(async { Err(not_local("CustomAgents")) })
    }

    /// `SaveCustomAgent`.
    fn save_custom_agent(
        &self,
        req: aide_proto::aide::machine::v1::SaveCustomAgentRequest,
    ) -> BoxFuture<'_, crate::Result<aide_proto::aide::machine::v1::SaveCustomAgentResponse>> {
        let _ = req;
        Box::pin(async { Err(not_local("SaveCustomAgent")) })
    }

    /// `RemoveCustomAgent`.
    fn remove_custom_agent(
        &self,
        req: aide_proto::aide::machine::v1::RemoveCustomAgentRequest,
    ) -> BoxFuture<'_, crate::Result<aide_proto::aide::machine::v1::RemoveCustomAgentResponse>> {
        let _ = req;
        Box::pin(async { Err(not_local("RemoveCustomAgent")) })
    }

    /// `TestCustomAgent`.
    fn test_custom_agent(
        &self,
        req: aide_proto::aide::machine::v1::TestCustomAgentRequest,
    ) -> BoxFuture<'_, crate::Result<aide_proto::aide::machine::v1::TestCustomAgentResponse>> {
        let _ = req;
        Box::pin(async { Err(not_local("TestCustomAgent")) })
    }

    /// `ListACPRegistry`.
    fn list_acp_registry(
        &self,
        req: aide_proto::aide::machine::v1::ListACPRegistryRequest,
    ) -> BoxFuture<'_, crate::Result<aide_proto::aide::machine::v1::ListACPRegistryResponse>> {
        let _ = req;
        Box::pin(async { Err(not_local("ListACPRegistry")) })
    }

    /// `InstallACPRegistryAgent`.
    fn install_acp_registry_agent(
        &self,
        req: aide_proto::aide::machine::v1::InstallACPRegistryAgentRequest,
    ) -> BoxFuture<'_, crate::Result<aide_proto::aide::machine::v1::InstallACPRegistryAgentResponse>> {
        let _ = req;
        Box::pin(async { Err(not_local("InstallACPRegistryAgent")) })
    }

    /// `UpdateAgent`.
    fn update_agent(
        &self,
        req: aide_proto::aide::machine::v1::UpdateAgentRequest,
    ) -> BoxFuture<'_, crate::Result<aide_proto::aide::machine::v1::UpdateAgentResponse>> {
        let _ = req;
        Box::pin(async { Err(not_local("UpdateAgent")) })
    }

    /// `UpdateMachine`.
    fn update_machine(
        &self,
        req: aide_proto::aide::machine::v1::UpdateMachineRequest,
    ) -> BoxFuture<'_, crate::Result<aide_proto::aide::machine::v1::UpdateMachineResponse>> {
        let _ = req;
        Box::pin(async { Err(not_local("UpdateMachine")) })
    }

    /// `ExecLog`.
    fn list_exec_log(
        &self,
        req: aide_proto::aide::machine::v1::ListExecLogRequest,
    ) -> BoxFuture<'_, crate::Result<aide_proto::aide::machine::v1::ListExecLogResponse>> {
        let _ = req;
        Box::pin(async { Err(not_local("ExecLog")) })
    }

    /// `DSHSessions`.
    fn list_dsh_sessions(
        &self,
        req: aide_proto::aide::machine::v1::ListDSHSessionsRequest,
    ) -> BoxFuture<'_, crate::Result<aide_proto::aide::machine::v1::ListDSHSessionsResponse>> {
        let _ = req;
        Box::pin(async { Err(not_local("DSHSessions")) })
    }

    /// `ClaudeSessions`.
    fn list_claude_sessions(
        &self,
        req: aide_proto::aide::machine::v1::ListClaudeSessionsRequest,
    ) -> BoxFuture<'_, crate::Result<aide_proto::aide::machine::v1::ListClaudeSessionsResponse>> {
        let _ = req;
        Box::pin(async { Err(not_local("ClaudeSessions")) })
    }

    /// `AntigravitySessions`.
    fn list_antigravity_sessions(
        &self,
        req: aide_proto::aide::machine::v1::ListAntigravitySessionsRequest,
    ) -> BoxFuture<'_, crate::Result<aide_proto::aide::machine::v1::ListAntigravitySessionsResponse>> {
        let _ = req;
        Box::pin(async { Err(not_local("AntigravitySessions")) })
    }

    /// `SearchAntigravitySessions`.
    fn search_antigravity_sessions(
        &self,
        req: aide_proto::aide::machine::v1::SearchAntigravitySessionsRequest,
    ) -> BoxFuture<'_, crate::Result<aide_proto::aide::machine::v1::SearchAntigravitySessionsResponse>> {
        let _ = req;
        Box::pin(async { Err(not_local("SearchAntigravitySessions")) })
    }

    /// `ReadAntigravitySession`.
    fn read_antigravity_session(
        &self,
        req: aide_proto::aide::machine::v1::ReadAntigravitySessionRequest,
    ) -> BoxFuture<'_, crate::Result<aide_proto::aide::machine::v1::ReadAntigravitySessionResponse>> {
        let _ = req;
        Box::pin(async { Err(not_local("ReadAntigravitySession")) })
    }

    /// `Automations`.
    fn list_automations(
        &self,
        req: aide_proto::aide::machine::v1::ListAutomationsRequest,
    ) -> BoxFuture<'_, crate::Result<aide_proto::aide::machine::v1::ListAutomationsResponse>> {
        let _ = req;
        Box::pin(async { Err(not_local("Automations")) })
    }

    /// `SaveAutomation`.
    fn save_automation(
        &self,
        req: aide_proto::aide::machine::v1::SaveAutomationRequest,
    ) -> BoxFuture<'_, crate::Result<aide_proto::aide::machine::v1::SaveAutomationResponse>> {
        let _ = req;
        Box::pin(async { Err(not_local("SaveAutomation")) })
    }

    /// `DeleteAutomation`.
    fn delete_automation(
        &self,
        req: aide_proto::aide::machine::v1::DeleteAutomationRequest,
    ) -> BoxFuture<'_, crate::Result<aide_proto::aide::machine::v1::DeleteAutomationResponse>> {
        let _ = req;
        Box::pin(async { Err(not_local("DeleteAutomation")) })
    }

    /// `RunAutomation`.
    fn run_automation(
        &self,
        req: aide_proto::aide::machine::v1::RunAutomationRequest,
    ) -> BoxFuture<'_, crate::Result<aide_proto::aide::machine::v1::RunAutomationResponse>> {
        let _ = req;
        Box::pin(async { Err(not_local("RunAutomation")) })
    }

    /// `AutomationRuns`.
    fn list_automation_runs(
        &self,
        req: aide_proto::aide::machine::v1::ListAutomationRunsRequest,
    ) -> BoxFuture<'_, crate::Result<aide_proto::aide::machine::v1::ListAutomationRunsResponse>> {
        let _ = req;
        Box::pin(async { Err(not_local("AutomationRuns")) })
    }

    /// `ReadClaudeSession`.
    fn read_claude_session(
        &self,
        req: aide_proto::aide::machine::v1::ReadClaudeSessionRequest,
    ) -> BoxFuture<'_, crate::Result<aide_proto::aide::machine::v1::ReadClaudeSessionResponse>> {
        let _ = req;
        Box::pin(async { Err(not_local("ReadClaudeSession")) })
    }

    /// `ContinueClaudeSession`.
    fn continue_claude_session(
        &self,
        req: aide_proto::aide::machine::v1::ContinueClaudeSessionRequest,
    ) -> BoxFuture<'_, crate::Result<aide_proto::aide::machine::v1::ContinueClaudeSessionResponse>> {
        let _ = req;
        Box::pin(async { Err(not_local("ContinueClaudeSession")) })
    }

    /// `ReadDSHSession`.
    fn read_dsh_session(
        &self,
        req: aide_proto::aide::machine::v1::ReadDSHSessionRequest,
    ) -> BoxFuture<'_, crate::Result<aide_proto::aide::machine::v1::ReadDSHSessionResponse>> {
        let _ = req;
        Box::pin(async { Err(not_local("ReadDSHSession")) })
    }

    /// `SetDSHTakeover`.
    fn set_dsh_takeover(
        &self,
        req: aide_proto::aide::machine::v1::SetDSHTakeoverRequest,
    ) -> BoxFuture<'_, crate::Result<aide_proto::aide::machine::v1::SetDSHTakeoverResponse>> {
        let _ = req;
        Box::pin(async { Err(not_local("SetDSHTakeover")) })
    }

    /// `SendDSHMessage`.
    fn send_dsh_message(
        &self,
        req: aide_proto::aide::machine::v1::SendDSHMessageRequest,
    ) -> BoxFuture<'_, crate::Result<aide_proto::aide::machine::v1::SendDSHMessageResponse>> {
        let _ = req;
        Box::pin(async { Err(not_local("SendDSHMessage")) })
    }

    /// `InterruptDSHSession`.
    fn interrupt_dsh_session(
        &self,
        req: aide_proto::aide::machine::v1::InterruptDSHSessionRequest,
    ) -> BoxFuture<'_, crate::Result<aide_proto::aide::machine::v1::InterruptDSHSessionResponse>> {
        let _ = req;
        Box::pin(async { Err(not_local("InterruptDSHSession")) })
    }

    /// `DSHSessionQueue`.
    fn dsh_session_queue(
        &self,
        req: aide_proto::aide::machine::v1::DSHSessionQueueRequest,
    ) -> BoxFuture<'_, crate::Result<aide_proto::aide::machine::v1::DSHSessionQueueResponse>> {
        let _ = req;
        Box::pin(async { Err(not_local("DSHSessionQueue")) })
    }

    /// `UpdateDSHQueue`.
    fn update_dsh_queue(
        &self,
        req: aide_proto::aide::machine::v1::UpdateDSHQueueRequest,
    ) -> BoxFuture<'_, crate::Result<aide_proto::aide::machine::v1::DSHSessionQueueResponse>> {
        let _ = req;
        Box::pin(async { Err(not_local("UpdateDSHQueue")) })
    }

    /// `PrepareDSHBridge`.
    fn prepare_dsh_bridge(
        &self,
        req: aide_proto::aide::machine::v1::PrepareDSHBridgeRequest,
    ) -> BoxFuture<'_, crate::Result<aide_proto::aide::machine::v1::PrepareDSHBridgeResponse>> {
        let _ = req;
        Box::pin(async { Err(not_local("PrepareDSHBridge")) })
    }

    /// `InstallDSHBridge`.
    fn install_dsh_bridge(
        &self,
        req: aide_proto::aide::machine::v1::InstallDSHBridgeRequest,
    ) -> BoxFuture<'_, crate::Result<aide_proto::aide::machine::v1::InstallDSHBridgeResponse>> {
        let _ = req;
        Box::pin(async { Err(not_local("InstallDSHBridge")) })
    }

    /// `DSHSessionOptions`.
    fn dsh_session_options(
        &self,
        req: aide_proto::aide::machine::v1::DSHSessionOptionsRequest,
    ) -> BoxFuture<'_, crate::Result<aide_proto::aide::machine::v1::DSHSessionOptionsResponse>> {
        let _ = req;
        Box::pin(async { Err(not_local("DSHSessionOptions")) })
    }

    /// `ListRooms`.
    fn list_rooms(
        &self,
        req: aide_proto::aide::machine::v1::ListRoomsRequest,
    ) -> BoxFuture<'_, crate::Result<aide_proto::aide::machine::v1::ListRoomsResponse>> {
        let _ = req;
        Box::pin(async { Err(not_local("ListRooms")) })
    }

    /// `OpenDirectRoom`.
    fn open_direct_room(
        &self,
        req: aide_proto::aide::machine::v1::OpenDirectRoomRequest,
    ) -> BoxFuture<'_, crate::Result<aide_proto::aide::machine::v1::Room>> {
        let _ = req;
        Box::pin(async { Err(not_local("OpenDirectRoom")) })
    }

    /// `ListRoomMessages`.
    fn list_room_messages(
        &self,
        req: aide_proto::aide::machine::v1::ListRoomMessagesRequest,
    ) -> BoxFuture<'_, crate::Result<aide_proto::aide::machine::v1::ListRoomMessagesResponse>> {
        let _ = req;
        Box::pin(async { Err(not_local("ListRoomMessages")) })
    }

    /// `PostRoomMessage`.
    fn post_room_message(
        &self,
        req: aide_proto::aide::machine::v1::PostRoomMessageRequest,
    ) -> BoxFuture<'_, crate::Result<aide_proto::aide::machine::v1::RoomMessage>> {
        let _ = req;
        Box::pin(async { Err(not_local("PostRoomMessage")) })
    }

    /// `CreateRoom`.
    fn create_room(
        &self,
        req: aide_proto::aide::machine::v1::CreateRoomRequest,
    ) -> BoxFuture<'_, crate::Result<aide_proto::aide::machine::v1::Room>> {
        let _ = req;
        Box::pin(async { Err(not_local("CreateRoom")) })
    }

    /// `CheckRoomMembers`.
    fn check_room_members(
        &self,
        req: aide_proto::aide::machine::v1::CheckRoomMembersRequest,
    ) -> BoxFuture<'_, crate::Result<aide_proto::aide::machine::v1::CheckRoomMembersResponse>> {
        let _ = req;
        Box::pin(async { Err(not_local("CheckRoomMembers")) })
    }

    /// `UpdateRoom`.
    fn update_room(
        &self,
        req: aide_proto::aide::machine::v1::UpdateRoomRequest,
    ) -> BoxFuture<'_, crate::Result<aide_proto::aide::machine::v1::Room>> {
        let _ = req;
        Box::pin(async { Err(not_local("UpdateRoom")) })
    }

    /// `StopRoom`.
    fn stop_room(
        &self,
        req: aide_proto::aide::machine::v1::StopRoomRequest,
    ) -> BoxFuture<'_, crate::Result<aide_proto::aide::machine::v1::Room>> {
        let _ = req;
        Box::pin(async { Err(not_local("StopRoom")) })
    }

    /// `MarkRoomSeen`.
    fn mark_room_seen(
        &self,
        req: aide_proto::aide::machine::v1::MarkRoomSeenRequest,
    ) -> BoxFuture<'_, crate::Result<aide_proto::aide::machine::v1::Room>> {
        let _ = req;
        Box::pin(async { Err(not_local("MarkRoomSeen")) })
    }

    /// `DeleteRoom`.
    fn delete_room(
        &self,
        req: aide_proto::aide::machine::v1::DeleteRoomRequest,
    ) -> BoxFuture<'_, crate::Result<aide_proto::aide::machine::v1::DeleteRoomResponse>> {
        let _ = req;
        Box::pin(async { Err(not_local("DeleteRoom")) })
    }

    /// `DeleteRoomMessage`.
    fn delete_room_message(
        &self,
        req: aide_proto::aide::machine::v1::DeleteRoomMessageRequest,
    ) -> BoxFuture<'_, crate::Result<aide_proto::aide::machine::v1::DeleteRoomMessageResponse>> {
        let _ = req;
        Box::pin(async { Err(not_local("DeleteRoomMessage")) })
    }

    /// `PauseRoom`.
    fn pause_room(
        &self,
        req: aide_proto::aide::machine::v1::PauseRoomRequest,
    ) -> BoxFuture<'_, crate::Result<aide_proto::aide::machine::v1::Room>> {
        let _ = req;
        Box::pin(async { Err(not_local("PauseRoom")) })
    }

    /// `ResumeRoom`.
    fn resume_room(
        &self,
        req: aide_proto::aide::machine::v1::ResumeRoomRequest,
    ) -> BoxFuture<'_, crate::Result<aide_proto::aide::machine::v1::Room>> {
        let _ = req;
        Box::pin(async { Err(not_local("ResumeRoom")) })
    }

    /// `RevealIndependentRound`.
    fn reveal_independent_round(
        &self,
        req: aide_proto::aide::machine::v1::RevealIndependentRoundRequest,
    ) -> BoxFuture<'_, crate::Result<aide_proto::aide::machine::v1::Room>> {
        let _ = req;
        Box::pin(async { Err(not_local("RevealIndependentRound")) })
    }

    /// `RunMiniAssistant`.
    fn run_mini_assistant(
        &self,
        req: aide_proto::aide::machine::v1::RunMiniAssistantRequest,
    ) -> BoxFuture<'_, crate::Result<aide_proto::aide::machine::v1::RunMiniAssistantResponse>> {
        let _ = req;
        Box::pin(async { Err(not_local("RunMiniAssistant")) })
    }

    /// `PrepareContinue`.
    fn prepare_continue(
        &self,
        req: aide_proto::aide::machine::v1::PrepareContinueRequest,
    ) -> BoxFuture<'_, crate::Result<aide_proto::aide::machine::v1::PrepareContinueResponse>> {
        let _ = req;
        Box::pin(async { Err(not_local("PrepareContinue")) })
    }

    /// `CheckContinue`.
    fn check_continue(
        &self,
        req: aide_proto::aide::machine::v1::CheckContinueRequest,
    ) -> BoxFuture<'_, crate::Result<aide_proto::aide::machine::v1::CheckContinueResponse>> {
        let _ = req;
        Box::pin(async { Err(not_local("CheckContinue")) })
    }

    /// `FinishContinue`.
    fn finish_continue(
        &self,
        req: aide_proto::aide::machine::v1::FinishContinueRequest,
    ) -> BoxFuture<'_, crate::Result<aide_proto::aide::machine::v1::FinishContinueResponse>> {
        let _ = req;
        Box::pin(async { Err(not_local("FinishContinue")) })
    }

    /// `AbortContinue`.
    fn abort_continue(
        &self,
        req: aide_proto::aide::machine::v1::AbortContinueRequest,
    ) -> BoxFuture<'_, crate::Result<aide_proto::aide::machine::v1::AbortContinueResponse>> {
        let _ = req;
        Box::pin(async { Err(not_local("AbortContinue")) })
    }

    /// `RestartSession`.
    fn restart_session(
        &self,
        req: aide_proto::aide::session::v1::RestartSessionRequest,
    ) -> BoxFuture<'_, crate::Result<aide_proto::aide::session::v1::RestartSessionResponse>> {
        let _ = req;
        Box::pin(async { Err(not_local("RestartSession")) })
    }

    /// `ListAgentTodos`.
    fn list_agent_todos(
        &self,
        req: aide_proto::aide::session::v1::ListAgentTodosRequest,
    ) -> BoxFuture<'_, crate::Result<aide_proto::aide::session::v1::ListAgentTodosResponse>> {
        let _ = req;
        Box::pin(async { Err(not_local("ListAgentTodos")) })
    }

    /// `UpsertAgentTodo`.
    fn upsert_agent_todo(
        &self,
        req: aide_proto::aide::session::v1::UpsertAgentTodoRequest,
    ) -> BoxFuture<'_, crate::Result<aide_proto::aide::session::v1::UpsertAgentTodoResponse>> {
        let _ = req;
        Box::pin(async { Err(not_local("UpsertAgentTodo")) })
    }

    /// `DeleteAgentTodo`.
    fn delete_agent_todo(
        &self,
        req: aide_proto::aide::session::v1::DeleteAgentTodoRequest,
    ) -> BoxFuture<'_, crate::Result<aide_proto::aide::session::v1::DeleteAgentTodoResponse>> {
        let _ = req;
        Box::pin(async { Err(not_local("DeleteAgentTodo")) })
    }

    /// `ReadContinue`: the snapshot and events of a move, each piece sent
    /// on out as it is read (a closed out ends it).
    fn read_continue_bundle(
        &self,
        req: aide_proto::aide::machine::v1::ReadContinueBundleRequest,
        out: tokio::sync::mpsc::Sender<aide_proto::aide::machine::v1::ContinueChunk>,
    ) -> BoxFuture<'_, crate::Result<()>> {
        let _ = (req, out);
        Box::pin(async { Err(not_local("ReadContinue")) })
    }

    /// `ReceiveContinue`: makes a session of a move's pieces, as they come
    /// (an error: cut short, the machine undoes what it began; the end of
    /// the channel: all came).
    fn receive_continue(
        &self,
        pieces: tokio::sync::mpsc::Receiver<crate::Result<aide_proto::aide::machine::v1::ContinueChunk>>,
    ) -> BoxFuture<'_, crate::Result<aide_proto::aide::machine::v1::ReceiveContinueResponse>> {
        let _ = pieces;
        Box::pin(async { Err(not_local("ReceiveContinue")) })
    }

    // ---- O1.6: bots, quota, erase (methods go below this line) ----

    /// `Get`: one of its sessions (personas.go's getSession).
    fn get_session(&self, req: sess::GetSessionRequest) -> BoxFuture<'_, crate::Result<sess::Session>> {
        let _ = req;
        Box::pin(async { Err(not_local("GetSession")) })
    }

    /// `HandoffSession`: hands a session to another engine on it (工单 #266).
    fn handoff_session(
        &self,
        req: sess::HandoffSessionRequest,
    ) -> BoxFuture<'_, crate::Result<sess::HandoffSessionResponse>> {
        let _ = req;
        Box::pin(async { Err(not_local("HandoffSession")) })
    }

    /// `GetQuotaRecoveryPolicy` (工单 #265).
    fn get_quota_recovery_policy(
        &self,
        req: mach::GetQuotaRecoveryPolicyRequest,
    ) -> BoxFuture<'_, crate::Result<mach::GetQuotaRecoveryPolicyResponse>> {
        let _ = req;
        Box::pin(async { Err(not_local("GetQuotaRecoveryPolicy")) })
    }

    /// `SetQuotaRecoveryPolicy` (工单 #265).
    fn set_quota_recovery_policy(
        &self,
        req: mach::SetQuotaRecoveryPolicyRequest,
    ) -> BoxFuture<'_, crate::Result<mach::SetQuotaRecoveryPolicyResponse>> {
        let _ = req;
        Box::pin(async { Err(not_local("SetQuotaRecoveryPolicy")) })
    }

    /// `ListAccountSwitchLog` (工单 #265).
    fn list_account_switch_log(
        &self,
        req: mach::ListAccountSwitchLogRequest,
    ) -> BoxFuture<'_, crate::Result<mach::ListAccountSwitchLogResponse>> {
        let _ = req;
        Box::pin(async { Err(not_local("ListAccountSwitchLog")) })
    }

    /// `TriggerQuotaRecovery` (工单 #265).
    fn trigger_quota_recovery(
        &self,
        req: mach::TriggerQuotaRecoveryRequest,
    ) -> BoxFuture<'_, crate::Result<mach::TriggerQuotaRecoveryResponse>> {
        let _ = req;
        Box::pin(async { Err(not_local("TriggerQuotaRecovery")) })
    }

    /// `ListCLISessions`: the bare CLI sessions on it (工单 #266).
    fn list_cli_sessions(
        &self,
        req: mach::ListCLISessionsRequest,
    ) -> BoxFuture<'_, crate::Result<mach::ListCLISessionsResponse>> {
        let _ = req;
        Box::pin(async { Err(not_local("ListCLISessions")) })
    }

    /// `ImportCLISession` (工单 #266).
    fn import_cli_session(
        &self,
        req: mach::ImportCLISessionRequest,
    ) -> BoxFuture<'_, crate::Result<mach::ImportCLISessionResponse>> {
        let _ = req;
        Box::pin(async { Err(not_local("ImportCLISession")) })
    }

    /// `ListMachineResources`: its skills and MCP servers (工单 #267).
    fn list_machine_resources(
        &self,
        req: mach::ListMachineResourcesRequest,
    ) -> BoxFuture<'_, crate::Result<mach::ListMachineResourcesResponse>> {
        let _ = req;
        Box::pin(async { Err(not_local("ListMachineResources")) })
    }
}

/// `machine.Config`, as far as the owner sets it (localMachineConfig): the
/// rest is the host's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MachineConfig {
    /// Where the machine keeps its things.
    pub data_dir: PathBuf,
    /// `SelfErase`: a device that is only a machine has no owner of its
    /// own to hear an erase on: its machine does.
    pub self_erase: bool,
}

/// How a machine's run ended (`Run`'s error).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MachineEnd {
    /// It was stopped.
    Stopped,
    /// `ErrErased`: the owner erased everything; it erased itself.
    Erased,
    /// It stopped by itself, saying why.
    Failed(String),
}

/// `*machine.Machine` opened without running: what logging in and
/// installing ask of it. Dropping it closes it.
pub trait MachineFiles: Send + Sync {
    fn machine_id(&self) -> String;
    fn public_key_spki(&self) -> Vec<u8>;
    /// `Paired`: whether it belongs to an owner.
    fn paired(&self) -> bool;
    fn owner_id(&self) -> String;
    /// `Install`: makes it the owner's machine, with its cert.
    fn install(&self, owner_id: &str, relay_url: &str, chain: &RootChain, cert: &Signed) -> crate::Result<()>;
    /// `SetName`.
    fn set_name(&self, name: &str) -> crate::Result<()>;
    /// `LogIn`: logs it in to the owner's server, as a machine only.
    fn log_in<'a>(
        &'a self,
        relay_url: &'a str,
        account: &'a str,
        password: &'a str,
        label: &'a str,
    ) -> BoxFuture<'a, crate::Result<()>>;
}

/// Where this device's machines come from (`internal/machine`'s `Open`,
/// `Run` and `Retire`): set by the program that has a machine (Config's
/// `machine`); none on a phone, and until the Rust machine (工单 #320 M).
pub trait MachineHost: Send + Sync {
    /// `machine.Open`.
    fn open(&self, cfg: &MachineConfig) -> crate::Result<Box<dyn MachineFiles>>;

    /// `machine.Open` and `Run`: the machine, running until stop is
    /// cancelled, and its end, once it closed.
    #[allow(clippy::type_complexity)]
    fn start(
        &self,
        cfg: &MachineConfig,
        stop: CancellationToken,
    ) -> crate::Result<(Arc<dyn LocalMachine>, BoxFuture<'static, MachineEnd>)>;

    /// `machine.Retire`: replaces its key; it keeps its projects and comes
    /// back under a new id.
    fn retire(&self, cfg: &MachineConfig) -> crate::Result<()>;

    /// `machine.EraseHer`: erases what Her left on the machine, if she was
    /// ever on there (erase.go, O1.6).
    fn erase_her(&self, cfg: &MachineConfig) -> crate::Result<()> {
        let _ = cfg;
        Ok(())
    }

    /// `machine.Erase`: erases what Aide keeps for the machine (which must
    /// not be running), keeping a worktree with uncommitted changes, moved
    /// into keep_dir when it can be; it answers where each is (erase.go,
    /// O1.6).
    fn erase(&self, cfg: &MachineConfig, keep_dir: &std::path::Path) -> crate::Result<Vec<String>> {
        let _ = (cfg, keep_dir);
        Err(not_local("Erase"))
    }
}

/// What a local machine answers for a call it does not do: `unimplemented`,
/// naming it.
pub fn not_local(what: &str) -> crate::Error {
    crate::Error::new(connectrpc::ErrorCode::Unimplemented, format!("this device's machine does not do {what} yet"))
}
