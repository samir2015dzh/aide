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

    // ---- M1.4–M1.6 / O1.4: replica, sessions, work ----

    // ---- M3.x / O1.5: machine features ----

    // ---- M3.7, M4.x / O1.6: bots, quota, erase ----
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
            n.close();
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
}
