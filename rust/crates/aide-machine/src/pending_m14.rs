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

/// `PrincipalKind` (sessions.go): who a call is of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PrincipalKind {
    Client,
    Owner,
}

/// `Principal` (sessions.go): the verified caller of an RPC, as a tunnel's
/// handshake found it (link.rs). M1.4 moves it to its sessions, with the
/// room's `literal`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Principal {
    pub(crate) kind: PrincipalKind,
    pub(crate) client_id: String,
    pub(crate) grant: Option<aide_identity::pb::Grant>,
    /// An owner device's device key id, over a tunnel (signing it out ends
    /// it), and the root key id that signed its device cert, or an agent's
    /// grant (removing the root key ends it).
    pub(crate) device_key: String,
    pub(crate) signer_key: String,
}

impl Principal {
    /// The owner, on this machine's own behalf (no device).
    pub(crate) fn owner() -> Principal {
        Principal {
            kind: PrincipalKind::Owner,
            client_id: String::new(),
            grant: None,
            device_key: String::new(),
            signer_key: String::new(),
        }
    }

    /// `ID`.
    pub(crate) fn id(&self) -> String {
        match self.kind {
            PrincipalKind::Owner => "owner".into(),
            PrincipalKind::Client => self.client_id.clone(),
        }
    }
}

/// What a revocation stops of the sessions of the clients it covers
/// (applyRevocations: `sessions.InterruptByClient`). Nothing runs before
/// M1.4.
pub(crate) fn interrupt_by_client(_client_ids: &[String]) {}

/// `Busy`'s count (control.go): the sessions a restart would stop. None
/// before M1.4.
pub(crate) fn busy() -> usize {
    0
}
