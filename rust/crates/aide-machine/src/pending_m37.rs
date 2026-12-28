//! Stand-ins for what M3.7 (sessionlist.go, resources.go) ports, which
//! M1.4's sessions call: the change notices of the session list
//! (`changed`), a page of sessions (`listPage`), and a Saved Agent's recipe
//! checked as a session starts (`resolveSavedAgentRecipe`). M3.7 removes
//! this file.

use aide_proto::aide::session::v1::{ListSessionsRequest, Session, SessionCursor};

use crate::sessions::{Principal, Sessions};
use crate::{Result, cerr};

/// `changed`: session id's watchers are told it changed. Nothing listens
/// before M3.7.
pub(crate) fn changed(_s: &Sessions, _id: &str) {}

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
