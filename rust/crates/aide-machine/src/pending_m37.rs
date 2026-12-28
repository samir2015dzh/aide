//! Stand-ins for what M3.7 (sessionlist.go, resources.go) ports, which
//! M1.4's sessions call: the change notices of the session list
//! (`changed`), a page of sessions (`listPage`), and a Saved Agent's recipe
//! checked as a session starts (`resolveSavedAgentRecipe`). M3.7 removes
//! this file.

use aide_proto::aide::session::v1::{ListSessionsRequest, Session, SessionCursor};

use crate::sessions::{Principal, Sessions};
use crate::{Result, cerr};

/// `changed`: session id's watchers are told it changed: M3.6's change
/// log (feed.rs), which M3.7's changed tells too.
pub(crate) fn changed(s: &Sessions, id: &str) {
    crate::feed::session_changed(s, id);
}

/// `listPage`: one page of the sessions p can read (M3.7).
pub(crate) fn list_page(
    _s: &Sessions,
    _p: &Principal,
    _req: &ListSessionsRequest,
) -> Result<(Vec<Session>, Option<SessionCursor>)> {
    Err(cerr(connectrpc::ErrorCode::Unimplemented, "sessions by page come with M3.7"))
}

/// `resolveSavedAgentRecipe` (#267): the system prompt and the MCP servers a
/// start's recipe names, failing when a skill or MCP server it names is
/// missing. Before M3.7 a recipe that names skills or MCP servers is
/// refused, never started without them.
pub(crate) fn resolve_saved_agent_recipe(
    _project_path: &str,
    system_prompt: &str,
    skills: &[String],
    mcp_servers: &[String],
) -> Result<(String, Vec<aide_provider::McpServer>)> {
    if !skills.is_empty() || !mcp_servers.is_empty() {
        return Err(cerr(
            connectrpc::ErrorCode::FailedPrecondition,
            "this machine can't start a Saved Agent's skills or MCP servers yet",
        ));
    }
    Ok((system_prompt.to_string(), Vec::new()))
}

/// `forgetSession` (sessiontools.go): what the machine keeps of a session
/// gone (archived or deleted) is let go (M3.7).
pub(crate) fn forget_session(_n: &crate::Machine, _id: &str) {}

/// `mcpServers` (sessiontools.go): the MCP servers the machine gives a
/// session's agent (its own tools); none before M3.7.
pub(crate) fn mcp_servers(_n: &crate::Machine, _id: &str) -> Vec<aide_provider::McpServer> {
    Vec::new()
}

#[allow(unused_imports)]
use aide_proto::aide::{machine::v1 as mv1, session::v1 as sv1};

// The calls of M3.7's, until it ports them (M1.5's dispatch calls them).
crate::services_m15::unported_rpcs! { "M3.7";
    stream rpc_watch_sessions(sv1::WatchSessionsRequest) -> sv1::WatchSessionsResponse;
    unary rpc_list_agent_todos(sv1::ListAgentTodosRequest) -> sv1::ListAgentTodosResponse;
    unary rpc_upsert_agent_todo(sv1::UpsertAgentTodoRequest) -> sv1::UpsertAgentTodoResponse;
    unary rpc_delete_agent_todo(sv1::DeleteAgentTodoRequest) -> sv1::DeleteAgentTodoResponse;
    unary rpc_list_repos(mv1::ListReposRequest) -> mv1::ListReposResponse;
    unary rpc_list_folders(mv1::ListFoldersRequest) -> mv1::ListFoldersResponse;
    unary rpc_test_agent(mv1::TestAgentRequest) -> mv1::TestAgentResponse;
    unary rpc_get_project_ignore(mv1::GetProjectIgnoreRequest) -> mv1::GetProjectIgnoreResponse;
    unary rpc_set_project_ignore(mv1::SetProjectIgnoreRequest) -> mv1::SetProjectIgnoreResponse;
    unary rpc_list_held_messages(mv1::ListHeldMessagesRequest) -> mv1::ListHeldMessagesResponse;
    unary rpc_release_held_message(mv1::ReleaseHeldMessageRequest) -> mv1::ReleaseHeldMessageResponse;
    unary rpc_list_cli_sessions(mv1::ListCLISessionsRequest) -> mv1::ListCLISessionsResponse;
    unary rpc_import_cli_session(mv1::ImportCLISessionRequest) -> mv1::ImportCLISessionResponse;
    unary rpc_list_machine_resources(mv1::ListMachineResourcesRequest) -> mv1::ListMachineResourcesResponse;
    unary rpc_run_mini_assistant(mv1::RunMiniAssistantRequest) -> mv1::RunMiniAssistantResponse;
}
