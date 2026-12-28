//! How aide-owner reaches this machine (aide-session's seam traits):
//! [`Local`] implements `LocalMachine`, and M1.3 implements `MachineHost`
//! and `MachineFiles` here for the machine it opens.
//!
//! `LocalMachine` is implemented one section at a time, as each batch
//! ports the Go method (local.go) behind it: a batch adds methods only
//! under its own marker below. A method not implemented yet answers as
//! the trait's default does (not on this machine).

use std::sync::Arc;

use aide_identity::pb::Grant;
use aide_session::LocalMachine;

use crate::machine::Machine;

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

    // ---- M1.5 / O1.3: machines, clients, grants, devices ----

    fn grants(&self) -> Vec<Grant> {
        self.n.grants()
    }

    // ---- M1.4–M1.6 / O1.4: replica, sessions, work ----

    // ---- M3.x / O1.5: machine features ----

    // ---- M3.7, M4.x / O1.6: bots, quota, erase ----
}

// ---- M1.3: MachineHost and MachineFiles ----
