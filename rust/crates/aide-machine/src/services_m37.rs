//! M3.7's calls: the session list's watch (WatchSessions), agents' todos,
//! the setup calls (ListRepos, ListFolders, TestAgent), a project's
//! .antigravityignore, held messages, the coding agents' own sessions
//! (ListCLISessions, ImportCLISession), the machine's skills and MCP
//! servers and the mini assistant.

use std::sync::Arc;

use aide_proto::aide::{machine::v1 as mv1, session::v1 as sv1};
use connectrpc::ErrorCode;

use crate::services_m15::Sender;
use crate::sessions::{Principal, PrincipalKind};
use crate::{Machine, Result, cerr};

/// Go's `connect.NewError(CodePermissionDenied, "owner only")` (and
/// `ownerOnly`, which says the same).
fn owner_only(p: &Principal) -> Result<()> {
    if p.kind != PrincipalKind::Owner {
        return Err(cerr(ErrorCode::PermissionDenied, "owner only"));
    }
    Ok(())
}

impl Machine {
    pub(crate) async fn rpc_watch_sessions(
        self: Arc<Self>,
        p: Principal,
        req: sv1::WatchSessionsRequest,
        tx: Sender<sv1::WatchSessionsResponse>,
    ) -> Result<()> {
        let basic = req.view == sv1::SessionView::SESSION_VIEW_BASIC;
        self.sessions.watch(&p, basic, &tx).await
    }

    pub(crate) async fn rpc_list_agent_todos(
        self: &Arc<Self>,
        p: Principal,
        req: sv1::ListAgentTodosRequest,
    ) -> Result<sv1::ListAgentTodosResponse> {
        self.sessions.list_agent_todos(Some(&p), &req)
    }

    pub(crate) async fn rpc_upsert_agent_todo(
        self: &Arc<Self>,
        p: Principal,
        req: sv1::UpsertAgentTodoRequest,
    ) -> Result<sv1::UpsertAgentTodoResponse> {
        self.sessions.upsert_agent_todo(Some(&p), &req)
    }

    pub(crate) async fn rpc_delete_agent_todo(
        self: &Arc<Self>,
        _p: Principal,
        req: sv1::DeleteAgentTodoRequest,
    ) -> Result<sv1::DeleteAgentTodoResponse> {
        self.sessions.delete_agent_todo(&req.todo_id)?;
        Ok(Default::default())
    }

    pub(crate) async fn rpc_list_repos(
        self: &Arc<Self>,
        p: Principal,
        _req: mv1::ListReposRequest,
    ) -> Result<mv1::ListReposResponse> {
        owner_only(&p)?;
        let roots = self.workspace_roots();
        let repos =
            tokio::task::spawn_blocking(move || crate::setup::find_repos(&roots)).await.map_err(crate::plain)?;
        Ok(mv1::ListReposResponse { repos, ..Default::default() })
    }

    pub(crate) async fn rpc_list_folders(
        self: &Arc<Self>,
        p: Principal,
        req: mv1::ListFoldersRequest,
    ) -> Result<mv1::ListFoldersResponse> {
        owner_only(&p)?;
        let roots = self.workspace_roots();
        tokio::task::spawn_blocking(move || crate::setup::list_folders(&roots, &req.path, req.hidden))
            .await
            .unwrap_or_else(|e| Err(crate::plain(e)))
    }

    pub(crate) async fn rpc_test_agent(
        self: &Arc<Self>,
        p: Principal,
        req: mv1::TestAgentRequest,
    ) -> Result<mv1::TestAgentResponse> {
        owner_only(&p)?;
        self.test_agent(&req.agent).await
    }

    pub(crate) async fn rpc_get_project_ignore(
        self: &Arc<Self>,
        p: Principal,
        req: mv1::GetProjectIgnoreRequest,
    ) -> Result<mv1::GetProjectIgnoreResponse> {
        owner_only(&p)?;
        self.get_project_ignore(&req.project_id)
    }

    pub(crate) async fn rpc_set_project_ignore(
        self: &Arc<Self>,
        p: Principal,
        req: mv1::SetProjectIgnoreRequest,
    ) -> Result<mv1::SetProjectIgnoreResponse> {
        owner_only(&p)?;
        self.set_project_ignore(&req.project_id, &req.content)
    }

    pub(crate) async fn rpc_list_machine_resources(
        self: &Arc<Self>,
        p: Principal,
        _req: mv1::ListMachineResourcesRequest,
    ) -> Result<mv1::ListMachineResourcesResponse> {
        owner_only(&p)?;
        let n = self.clone();
        tokio::task::spawn_blocking(move || n.list_machine_resources()).await.map_err(crate::plain)
    }

    pub(crate) async fn rpc_list_held_messages(
        self: &Arc<Self>,
        p: Principal,
        _req: mv1::ListHeldMessagesRequest,
    ) -> Result<mv1::ListHeldMessagesResponse> {
        owner_only(&p)?;
        Ok(self.held_messages())
    }

    pub(crate) async fn rpc_release_held_message(
        self: &Arc<Self>,
        p: Principal,
        req: mv1::ReleaseHeldMessageRequest,
    ) -> Result<mv1::ReleaseHeldMessageResponse> {
        owner_only(&p)?;
        self.release_held_message(&req.message_id, req.release).await?;
        Ok(Default::default())
    }

    pub(crate) async fn rpc_list_cli_sessions(
        self: &Arc<Self>,
        p: Principal,
        req: mv1::ListCLISessionsRequest,
    ) -> Result<mv1::ListCLISessionsResponse> {
        owner_only(&p)?;
        let n = self.clone();
        tokio::task::spawn_blocking(move || n.list_cli_sessions(&req)).await.unwrap_or_else(|e| Err(crate::plain(e)))
    }

    pub(crate) async fn rpc_import_cli_session(
        self: &Arc<Self>,
        p: Principal,
        req: mv1::ImportCLISessionRequest,
    ) -> Result<mv1::ImportCLISessionResponse> {
        owner_only(&p)?;
        self.import_cli_session(&p, &req).await
    }

    pub(crate) async fn rpc_run_mini_assistant(
        self: &Arc<Self>,
        p: Principal,
        req: mv1::RunMiniAssistantRequest,
    ) -> Result<mv1::RunMiniAssistantResponse> {
        owner_only(&p)?;
        self.run_mini_assistant(&req).await
    }
}
