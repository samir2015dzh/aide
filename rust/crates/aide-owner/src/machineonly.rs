//! A computer that is only a machine (no owner of its
//! own: an owner's machine, set up from another device). It sees only its
//! own projects and sessions, which it settles as the owner would. Here:
//! whether a profile is one, its status, making its machine the device's
//! own once it logs in as a device, leaving, and the local API's answers
//! on a machine only (this machine, in process), its session watch
//! (`onlyMachineWatch`) among them.

use std::sync::Arc;
use std::time::Duration;

use std::collections::HashMap;

use aide_identity::pb::{AdminCommand, RootChain, Signed};
use aide_proto::aide::local::v1::{
    Client as LocalClient, GetStatusResponse, ListProjectsResponse, Machine as LocalMachineView,
    WatchSessionsResponse as LocalWatch,
};
use aide_proto::aide::relay::v1::PublishMachineCertRequest;
use aide_proto::aide::session::v1::WatchSessionsResponse as SessionWatch;
use aide_session::Sender;
use aide_session::call::spawn_stream;
use buffa::MessageField;
use connectrpc::ErrorCode;
use futures_util::StreamExt as _;

use crate::clients::spec_from_grant;
use crate::localmachine::LocalMachine;
use crate::machines::ts;
use crate::owner::{K_MACHINE_ONLY, Owner};
use crate::projects::project_of;
use crate::{Error, Result, go_text};

pub use aide_session::KnownClient;

/// `onlyMachineProjects`: this machine's projects.
pub(crate) async fn only_machine_projects(l: &dyn LocalMachine) -> Result<ListProjectsResponse> {
    let res = l.list_projects().await?;
    let id = l.info().machine_id;
    Ok(ListProjectsResponse {
        projects: res.projects.iter().map(|p| project_of(&id, p)).collect(),
        ..Default::default()
    })
}

/// `onlyMachineClients` are the agents a machine only knows: those its
/// grants let start sessions here, scoped to this machine alone (it
/// doesn't see the others), with when each last came; then the ones that
/// came under a grant no longer valid, revoked, so their sessions keep
/// their names.
pub(crate) fn only_machine_clients(l: &dyn LocalMachine) -> Vec<LocalClient> {
    let id = l.info().machine_id;
    let mut known: HashMap<String, KnownClient> = l.clients().into_iter().map(|c| (c.id.clone(), c)).collect();
    let mut out = Vec::new();
    for g in l.grants() {
        let mut spec = spec_from_grant(&g);
        spec.machine_ids = vec![id.clone()];
        let mut c = LocalClient {
            client_id: g.client_id.clone(),
            grant_id: g.grant_id.clone(),
            label: g.client_label.clone(),
            fingerprint: aide_identity::short_fingerprint(&g.client_public_key),
            spec: MessageField::some(spec),
            grant_version: g.version,
            expires_at: g.expires_at.clone(),
            custodian: g.custodian.clone(),
            icon: g.client_icon.clone(),
            image: g.client_image.clone(),
            category: g.client_category.clone(),
            category_machine_id: g.client_category_machine_id.clone(),
            ..Default::default()
        };
        if let Some(seen) = known.remove(&g.client_id).and_then(|k| k.seen) {
            c.last_seen = MessageField::some(ts(seen));
        }
        out.push(c);
    }
    for k in known.into_values() {
        out.push(LocalClient {
            client_id: k.id,
            grant_id: k.grant_id,
            label: k.label,
            revoked: true,
            ..Default::default()
        });
    }
    out.sort_by(|a, b| a.label.cmp(&b.label));
    out
}

/// `onlyThisMachine` refuses a machine id other than this one.
pub(crate) fn only_this_machine(l: &dyn LocalMachine, machine_id: &str) -> Result<()> {
    let info = l.info();
    if !machine_id.is_empty() && machine_id != info.machine_id && machine_id != info.machine_name {
        return Err(Error::new(ErrorCode::NotFound, format!("no machine {}", aide_base::goquote::quote(machine_id))));
    }
    Ok(())
}

/// `onlyMachineSettings`: a setting, on this machine.
pub(crate) async fn only_machine_settings(l: &dyn LocalMachine, machine_id: &str, cmd: AdminCommand) -> Result<()> {
    only_this_machine(l, machine_id)?;
    l.apply_settings(cmd).await.map(|_| ())
}

/// `onlyMachineWatch` tells the watcher this machine is reachable, then
/// sends its session changes.
pub(crate) async fn only_machine_watch(l: Arc<dyn LocalMachine>, tx: Sender<LocalWatch>) -> Result<()> {
    tx.send(LocalWatch { machines_changed: true, ..Default::default() }).await?;
    let mut changes = spawn_stream(move |tx| async move { l.watch_sessions(tx).await });
    while let Some(m) = changes.next().await {
        let m = m?;
        if !m.sessions.is_empty() || !m.deleted_session_ids.is_empty() {
            tx.send(local_watch(m)).await?;
        }
    }
    Ok(())
}

/// The machine's session changes, as a watcher of the owner's is told.
pub(crate) fn local_watch(m: SessionWatch) -> LocalWatch {
    LocalWatch { sessions: m.sessions, deleted_session_ids: m.deleted_session_ids, ..Default::default() }
}

impl Owner {
    /// `machineOnly`.
    pub(crate) fn machine_only(&self) -> bool {
        self.st.get_or_empty(K_MACHINE_ONLY) == b"1"
    }

    /// `onlyMachine` is this machine's in-process access when this device
    /// is only a machine; None when it is not one.
    pub(crate) fn only_machine(&self) -> Option<Result<Arc<dyn LocalMachine>>> {
        if self.initialized() || !self.machine_only() {
            return None;
        }
        Some(self.local().ok_or_else(|| Error::new(ErrorCode::Unavailable, "this computer's machine is not running")))
    }

    /// `onlyMachineList`: this machine, as the machines list shows it.
    pub(crate) fn only_machine_list(&self, l: &dyn LocalMachine) -> Vec<LocalMachineView> {
        let info = l.info();
        let online = self.local().is_some_and(|n| n.connected());
        vec![LocalMachineView {
            machine_id: info.machine_id,
            machine_name: info.machine_name,
            online,
            version: crate::machinebits::VERSION.to_string(),
            local: true,
            status: info.status,
            ..Default::default()
        }]
    }

    /// `rebindLocalMachine` publishes the cert that makes this device's
    /// running machine its own, and hands it the cert and the chain listing
    /// the device.
    pub(crate) async fn rebind_local_machine(self: &Arc<Self>, chain: &RootChain, cert: &Signed) -> Result<()> {
        let (ctl, _) = self.control().await?;
        ctl.publish_machine_cert(PublishMachineCertRequest {
            machine_cert: MessageField::some(cert.clone()),
            ..Default::default()
        })
        .await?;
        if let Some(n) = self.local() {
            n.adopt(chain, cert)?;
        }
        Ok(())
    }

    /// `machineOnlyStatus` describes this device when it is only a
    /// machine.
    pub(crate) fn machine_only_status(&self, st: &mut GetStatusResponse) {
        st.machine_only = true;
        let n = {
            let s = self.state.lock().unwrap();
            st.account = s.account.clone();
            s.local_machine.clone()
        };
        let Some(n) = n else {
            return;
        };
        st.owner_id = n.owner_id();
        st.relay_url = n.relay_url();
        st.relay_connected = n.connected();
        st.removed = n.refused();
    }

    /// `leaveAsMachine` stops the turns under way, has the relay remove
    /// this machine from its owner (when it can be reached; otherwise the
    /// owner's devices list it offline until they remove it), and retires
    /// it: it keeps its projects and sessions, and joins again, to any
    /// owner, under a new id.
    pub(crate) async fn leave_as_machine(self: &Arc<Self>) -> Result<()> {
        if let Some(n) = self.local() {
            n.interrupt_active().await;
            match tokio::time::timeout(Duration::from_secs(15), n.leave_owner()).await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => self.warn(
                    "leaving: the relay did not remove this machine; the owner's devices list it until they do",
                    &[("err", go_text(&e))],
                ),
                Err(_) => self.warn(
                    "leaving: the relay did not remove this machine; the owner's devices list it until they do",
                    &[("err", "context deadline exceeded".into())],
                ),
            }
        }
        self.stop_local_machine().await;
        self.retire_local_machine()?;
        self.st.set(K_MACHINE_ONLY, b"")
    }
}
