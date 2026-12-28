//! Stand-ins for what M1.4 (sessions I) ports: the session's auxiliary
//! metadata kept in kv (`sessionMeta`, "session_meta/<id>"), and the notices
//! of a project's change the sessions send their watchers
//! (`Sessions.changes().project`). M1.4 ports the whole `sessionMeta`
//! (every field, as Go's JSON names them) and the change notices, and
//! removes this file.

/// `sessionMeta`, as far as M1.1's titles read it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionMeta {
    /// Who titled it (titles.go): "" Aide, by default, from its first
    /// prompt; `TITLE_SET` whoever started it, or the owner renaming it;
    /// `TITLE_AGENT` its agent.
    pub title_by: String,
}

/// `Sessions.changes().project(id)`: the watchers are told project id
/// changed. Nothing listens before M1.4.
pub(crate) fn project_changed(_id: &str) {}
