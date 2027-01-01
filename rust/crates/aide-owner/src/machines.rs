//! The owner's machines and their settings:
//! names chosen at approval and set once a machine is online
//! (`namePending`), the machines list (`ListMachines`, `machinesFrom`,
//! `keepListed`, `withLocal`, `findMachine`), admin commands and how a
//! machine that could not be reached is said (`admin`, `machineClient`,
//! `unreached`, `olderMachine`), renaming, pausing and the coding agents'
//! settings, removing a machine, and running a call on every machine that
//! answers (`onlineMachines`, `fanOut`).
//!
//! `machines` answers from the replica's last poll of the relay's list
//! (and a `held` screen from what it holds), and the machines' states
//! from what the replica follows end to end (`machineStatus`).

use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use aide_identity::pb::__buffa::oneof::admin_command::Command;
use aide_identity::pb::{
    AdminCommand, AgentDefaults, RevocationList, SetAgentCategory, SetAgentClientName, SetAgentHidden,
    SetAgentKickoffPack, SetAgentPaused, SetAgentQuotaWarmup, SetHer, SetKeepAwake, SetName, SetPaused,
};
use aide_proto::aide::local::v1::{ListMachinesResponse as KeptMachines, Machine as LocalMachineView, Unreachable};
use aide_proto::aide::machine::v1::{ApplyAdminCommandRequest, GetInfoRequest};
use aide_proto::aide::relay::v1::{ListClientsRequest, ListMachinesRequest, ListMachinesResponse, RevokeRequest};
use buffa::{Message as _, MessageField};
use buffa_types::google::protobuf::Timestamp;
use connectrpc::ErrorCode;
use tokio_util::sync::CancellationToken;

use crate::localmachine::LocalMachine;
use crate::login::{Unsigned, now_ts};
use crate::machinebits::clean_name;
use crate::owner::{K_LAST_MACHINES, K_PENDING_NAMES, K_SEEN_ONLINE, Owner};
use crate::{Error, Result, go_text, peer_err};

/// How long reaching a machine end to end may take (Go's callers give
/// their context's).
pub(crate) const MACHINE_WITHIN: Duration = Duration::from_secs(30);

/// `renameTo`: the name a rename gives: refused when nothing of s is left,
/// rather than turned into "machine" as a pairing's would be.
pub(crate) fn rename_to(s: &str) -> Result<String> {
    let name = clean_name(s);
    if name.is_empty() {
        return Err(Error::new(
            ErrorCode::InvalidArgument,
            format!(
                "{} has no letter or digit; a machine name uses lowercase letters, digits and -",
                aide_base::goquote::quote(s.trim())
            ),
        ));
    }
    Ok(name)
}

/// A Go `timestamppb.New(t)`.
pub(crate) fn ts(t: SystemTime) -> Timestamp {
    let d = t.duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default();
    Timestamp { seconds: d.as_secs() as i64, nanos: d.subsec_nanos() as i32, ..Default::default() }
}

/// `olderMachine` is a machine's answer to an admin command it doesn't
/// know. Those up to 0.1.5 said so with invalid_argument; that answer is
/// made unimplemented, as later ones give and the devices show as "update
/// Aide there" (docs/version-skew.md §6.3). Any other error is as it came.
pub(crate) fn older_machine(e: Error) -> Error {
    if e.code == ErrorCode::InvalidArgument && e.message.as_deref() == Some("unknown admin command") {
        return aide_peer::reason::new(
            ErrorCode::Unimplemented,
            "machine_older",
            "Aide on this machine is older and doesn't know this command: update it there, then try again",
            &[],
        );
    }
    e
}

/// `unreached` answers a call for a machine that could not be reached
/// (e): with the reason the relay gave, as it gave it (工单 #309), else
/// saying why (made of e's text), as unavailable.
pub(crate) fn unreached(e: aide_peer::Error, why: impl FnOnce(String) -> String) -> Error {
    match e {
        e @ aide_peer::Error::Refused { .. } => peer_err(e),
        e => Error::new(ErrorCode::Unavailable, why(e.to_string())),
    }
}

/// What a machine's error says, as Go's `err.Error()` of what `FanOut`
/// gave for it.
fn fan_text(e: &aide_peer::Error) -> String {
    go_text(&peer_err(e.clone()))
}

/// The admin commands that are settings: they grant nothing, and go
/// without a root signature over this trusted device's own connection.
fn is_setting(c: &Command) -> bool {
    matches!(
        c,
        Command::AddProject(_)
            | Command::RemoveProject(_)
            | Command::SetPaused(_)
            | Command::SetKeepAwake(_)
            | Command::SetName(_)
            | Command::SetAgentDefaults(_)
            | Command::SetAgentHidden(_)
            | Command::SetAgentPaused(_)
            | Command::SetProjectName(_)
            | Command::SetProjectPermission(_)
            | Command::SetAgentCategory(_)
            | Command::SetAgentClientName(_)
            | Command::SetAgentKickoffPack(_)
            | Command::SetProjectAutoAllow(_)
            | Command::SetAgentQuotaWarmup(_)
            | Command::MergeProjects(_)
    )
}

use crate::herlegacy::{HER_ERASED, HER_OFF};

/// `herErased` reads a machine's answer to being asked to erase Her's
/// data (O1.6 has the rest of it).
pub(crate) fn her_erased(msg: &str) -> Result<()> {
    match msg {
        HER_ERASED => Ok(()),
        HER_OFF => Err(Error::new(
            ErrorCode::FailedPrecondition,
            "Her is off, but her data stays: this machine's Aide is too old to erase it. Update it, then try again",
        )),
        m => Err(Error::new(ErrorCode::Internal, m)),
    }
}

/// The admin command that turns Her off on machine_id and erases her
/// data, for the root to sign.
pub(crate) fn erase_her_command(owner_id: &str, machine_id: &str) -> AdminCommand {
    AdminCommand {
        owner_id: owner_id.to_string(),
        command_id: aide_identity::random_code(16),
        target_machine_id: machine_id.to_string(),
        expires_at: MessageField::some(ts(SystemTime::now() + Duration::from_secs(300))),
        command: Some(SetHer { erase: true, ..Default::default() }.into()),
        ..Default::default()
    }
}

/// A machine's errors, by machine, from `fan_out`.
pub(crate) type Bad = Vec<Unreachable>;

impl Owner {
    /// `seenOnline` is the other machines the relay last listed online
    /// (kept from the last start too): a new relay connection begins the
    /// end-to-end handshakes with them at once, ahead of the list that
    /// names them.
    pub(crate) fn seen_online(&self) -> Vec<String> {
        let s = self.state.lock().unwrap();
        if s.seen.is_empty() {
            return Vec::new();
        }
        s.seen.split(',').map(str::to_string).collect()
    }

    // -----------------------------------------------------------------
    // Pending names.

    /// `pendingNames`: machine id → a name chosen at approval, to set on
    /// the machine once it connects (JSON).
    pub(crate) fn pending_names(&self) -> HashMap<String, String> {
        let b = self.st.get_or_empty(K_PENDING_NAMES);
        if b.is_empty() {
            return HashMap::new();
        }
        serde_json::from_slice(&b).unwrap_or_default()
    }

    /// `setPendingName`: name for machine_id, or none ("").
    pub(crate) async fn set_pending_name(&self, machine_id: &str, name: &str) {
        let _g = self.pending_mu.lock().await;
        let mut m = self.pending_names();
        if name.is_empty() {
            m.remove(machine_id);
        } else {
            m.insert(machine_id.to_string(), name.to_string());
        }
        // Go's json.Marshal of a map: its keys in order.
        let sorted: std::collections::BTreeMap<_, _> = m.into_iter().collect();
        let _ = self.st.set(K_PENDING_NAMES, &serde_json::to_vec(&sorted).unwrap_or_default());
    }

    /// `namePending` names the machines approved under another name than
    /// the one they asked with, once they are online (run in the
    /// background). Nothing asks for that since approvals went
    /// (docs/accounts.md): it names what an older version left pending,
    /// and stops once nothing is, instead of reading the store every 3 s
    /// for good (docs/resident.md §4).
    pub(crate) async fn name_pending(self: Arc<Self>, ctx: CancellationToken) {
        while !self.pending_names().is_empty() {
            tokio::select! {
                _ = ctx.cancelled() => return,
                _ = tokio::time::sleep(Duration::from_secs(3)) => {}
            }
            let pending = self.pending_names();
            if pending.is_empty() || !self.initialized() {
                continue;
            }
            let Ok(machines) = self.list_machines().await else {
                continue;
            };
            for m in machines {
                let Some(name) = pending.get(&m.machine_id) else { continue };
                if !m.online {
                    continue;
                }
                let cmd = SetName { name: name.clone(), ..Default::default() };
                if self.admin(&m.machine_id, cmd.into()).await.is_ok() {
                    self.set_pending_name(&m.machine_id, "").await;
                }
            }
        }
    }

    // -----------------------------------------------------------------
    // The machines list.

    /// `ListMachines` lists the owner's machines as the relay knows them
    /// (see `machines` for the list with this device's own).
    pub async fn list_machines(self: &Arc<Self>) -> Result<Vec<LocalMachineView>> {
        let (ctl, _) = self.control().await?;
        let res = ctl.list_machines(ListMachinesRequest::default()).await?.into_owned();
        Ok(self.machines_from(&res))
    }

    /// `machinesFrom` is the machines the relay listed (ListMachines, or
    /// WatchOwner) that are trustworthy, as this device shows them.
    pub(crate) fn machines_from(&self, res: &ListMachinesResponse) -> Vec<LocalMachineView> {
        // None once it left, as a list under way comes (工单 #239 O-L05).
        let Some(trust) = self.state.lock().unwrap().trust.clone() else {
            return Vec::new();
        };
        self.adopt_chain(res.root_chain.as_option()); // another device may have joined or left
        let local = self.status().local_machine_id;
        // What the relay last gave: a relay just started knows a machine's
        // name and when it was last online only once it is back (reported,
        // lastSeen), and the id is no name to show. One it last listed
        // online was online until about now, when the relay went.
        let known: HashMap<String, LocalMachineView> = {
            let s = self.state.lock().unwrap();
            s.last_machines.iter().map(|m| (m.machine_id.clone(), m.clone())).collect()
        };
        let was_online = self.seen_online();
        let pending = self.pending_names();
        let mut out = Vec::new();
        for e in &res.machines {
            let Ok((nc, _)) = trust.verify_machine_cert(&e.machine_cert.as_option().cloned().unwrap_or_default())
            else {
                continue; // not trustworthy; never shown
            };
            let mut name = e.name.clone(); // as the machine reports it
            if let Some(p) = pending.get(&nc.machine_id) {
                name = p.clone(); // set on it shortly (namePending)
            }
            let k = known.get(&nc.machine_id);
            if name.is_empty()
                && let Some(k) = k
            {
                name = k.machine_name.clone();
            }
            if name.is_empty() {
                name = nc.machine_id.clone();
            }
            let mut seen = e.last_seen.clone();
            if !seen.is_set() && !e.online {
                if was_online.contains(&nc.machine_id) {
                    seen = MessageField::some(now_ts());
                } else if let Some(k) = k {
                    seen = k.last_seen.clone();
                }
            }
            out.push(LocalMachineView {
                local: nc.machine_id == local,
                machine_id: nc.machine_id,
                machine_name: name,
                online: e.online,
                last_seen: seen,
                version: e.version.clone(),
                device_key_id: nc.device_key_id,
                ..Default::default()
            });
        }
        out.sort_by(|a, b| a.machine_name.cmp(&b.machine_name));
        out
    }

    /// `machines` lists the owner's machines: this device's own from in
    /// process, with its state (online: whether the relay can reach it),
    /// and the others as the replica last polled them.
    pub(crate) async fn machines(self: &Arc<Self>) -> Result<Vec<LocalMachineView>> {
        let s = self.rep_use().await?;
        let (listed, mut err) = {
            let st = self.rep.mu.lock().unwrap();
            match st.data(&s) {
                Some(d) => crate::replica::listed(&d.machines),
                None => (Vec::new(), None),
            }
        };
        if crate::replica::held() {
            err = None; // a screen shows them as last listed, offline (keepListed), whether or not the relay answers now
        }
        match self.with_local(listed, err) {
            (_, Some(e)) => Err(e),
            (list, None) => Ok(list),
        }
    }

    /// `keepListed` keeps what the relay listed, offline, for when it
    /// cannot be reached; then (an error) it is what it last listed.
    pub(crate) fn keep_listed(&self, listed: Result<Vec<LocalMachineView>>) -> (Vec<LocalMachineView>, Option<Error>) {
        let mut s = self.state.lock().unwrap();
        match listed {
            Ok(listed) => {
                let mut off = Vec::new();
                let mut online = Vec::new();
                for m in &listed {
                    let mut x = m.clone();
                    x.online = false;
                    off.push(x);
                    if m.online && !m.local {
                        online.push(m.machine_id.clone());
                    }
                }
                if off != s.last_machines {
                    let kept = KeptMachines { machines: off.clone(), ..Default::default() };
                    let _ = self.st.set(K_LAST_MACHINES, &kept.encode_to_vec());
                }
                s.last_machines = off;
                let v = online.join(",");
                if v != s.seen {
                    // for the next start's first connection (seenOnline)
                    let _ = self.st.set(K_SEEN_ONLINE, v.as_bytes());
                    s.seen = v;
                }
                (listed, None)
            }
            Err(e) => (s.last_machines.clone(), Some(e)),
        }
    }

    /// `withLocal` adds this device's own machine to the machines the
    /// relay listed; with it, the relay not answering is no error.
    pub(crate) fn with_local(
        &self,
        listed: Vec<LocalMachineView>,
        err: Option<Error>,
    ) -> (Vec<LocalMachineView>, Option<Error>) {
        let Some(l) = self.local() else {
            return (listed, err);
        };
        let info = l.info();
        let mut me = LocalMachineView {
            machine_id: info.machine_id,
            machine_name: info.machine_name,
            online: l.connected(),
            version: crate::machinebits::VERSION.to_string(),
            local: true,
            status: info.status,
            ..Default::default()
        };
        let mut out = Vec::new();
        for m in listed {
            if m.machine_id == me.machine_id {
                me.last_seen = m.last_seen;
                me.device_key_id = m.device_key_id;
            } else {
                out.push(m);
            }
        }
        out.insert(0, me);
        out.sort_by(|a, b| a.machine_name.cmp(&b.machine_name));
        (out, None)
    }

    /// `machineStatus` gives each other online machine its state (coding
    /// agents, sessions, pausing), which the relay does not know, as the
    /// replica follows it end to end. One not followed (yet) is left
    /// without one.
    pub(crate) fn machine_status(&self, machines: &mut [LocalMachineView]) {
        self.rep.with_feeds(|feeds| {
            for n in machines.iter_mut() {
                if let Some(f) = feeds.and_then(|f| f.get(&n.machine_id))
                    && n.online
                    && !n.local
                    && f.ready
                {
                    n.status = f.status.clone().map(MessageField::some).unwrap_or_default();
                }
            }
        });
    }

    /// `findMachine`: a machine by its id or its name.
    pub(crate) async fn find_machine(self: &Arc<Self>, id_or_name: &str) -> Result<LocalMachineView> {
        let machines = self.machines().await?;
        machines.into_iter().find(|n| n.machine_id == id_or_name || n.machine_name == id_or_name).ok_or_else(|| {
            Error::new(ErrorCode::NotFound, format!("no machine {}", aide_base::goquote::quote(id_or_name)))
        })
    }

    // -----------------------------------------------------------------
    // Admin commands.

    /// `admin` sends a machine an admin command. Settings (projects,
    /// pausing, name, agent defaults) grant nothing and go without a root
    /// signature, over this trusted device's own connection; anything else
    /// is signed (by the server, for this device).
    pub(crate) async fn admin(self: &Arc<Self>, machine_id: &str, command: Command) -> Result<String> {
        let owner_id = self.state.lock().unwrap().owner_id.clone();
        let setting = is_setting(&command);
        let cmd = AdminCommand {
            owner_id,
            command_id: aide_identity::random_code(16),
            target_machine_id: machine_id.to_string(),
            expires_at: MessageField::some(ts(SystemTime::now() + Duration::from_secs(300))),
            command: Some(command),
            ..Default::default()
        };
        let mut req = ApplyAdminCommandRequest::default();
        if setting {
            if let Some(l) = self.local()
                && l.machine_id() == machine_id
            {
                return l.apply_settings(cmd).await; // this device's own machine, in process
            }
            req.settings = MessageField::some(cmd);
        } else {
            let signed = self.sign_root(&[Unsigned::of(&cmd)]).await?;
            req.command = MessageField::some(signed[0].clone());
        }
        let c = self.relay().await?;
        let n = c.machine(machine_id, MACHINE_WITHIN).await.map_err(|e| unreached(e, |w| w))?;
        match n.admin().apply_admin_command(req).await {
            Ok(res) => Ok(res.into_owned().message),
            Err(e) => {
                c.forget_machine(&n);
                Err(older_machine(e))
            }
        }
    }

    /// `machineClient` reaches a machine end to end over this device's
    /// connection.
    pub(crate) async fn machine_client(self: &Arc<Self>, machine_id: &str) -> Result<aide_peer::Machine> {
        let c = self.relay().await?;
        c.machine(machine_id, MACHINE_WITHIN).await.map_err(|e| unreached(e, |w| w))
    }

    /// `RecheckAgents` has a machine check its coding agents now (Check
    /// Again) and waits for it, handing the new state to the replica.
    pub async fn recheck_agents(self: &Arc<Self>, machine_id: &str, rescan_hidden: bool, agent: &str) -> Result<()> {
        let n = self.machine_client(machine_id).await?;
        let info = n
            .info()
            .get_info(GetInfoRequest {
                recheck: true,
                rescan_hidden,
                agent: agent.trim().to_string(),
                ..Default::default()
            })
            .await?
            .into_owned();
        self.rep.status_written(machine_id, info.status.as_option());
        Ok(())
    }

    // -----------------------------------------------------------------
    // Renaming, pausing, the coding agents' settings.

    /// `RenameMachine` gives a machine another name: a setting, sent over
    /// this device's own connection.
    pub async fn rename_machine(self: &Arc<Self>, machine_id: &str, name: &str) -> Result<()> {
        let name = rename_to(name)?;
        let n = self.find_machine(machine_id).await?;
        let machines = self.machines().await?;
        if machines.iter().any(|m| m.machine_name == name && m.machine_id != n.machine_id) {
            return Err(Error::new(
                ErrorCode::AlreadyExists,
                format!("a machine named {} already exists", aide_base::goquote::quote(&name)),
            ));
        }
        self.admin(&n.machine_id, SetName { name, ..Default::default() }.into()).await.map(|_| ())
    }

    /// `SetMachinePaused`.
    pub async fn set_machine_paused(self: &Arc<Self>, machine_id: &str, paused: bool) -> Result<()> {
        self.admin(machine_id, SetPaused { paused, ..Default::default() }.into()).await.map(|_| ())
    }

    /// Keeps a machine's computer awake while an agent works there, or not.
    pub async fn set_machine_keep_awake(self: &Arc<Self>, machine_id: &str, enabled: bool) -> Result<()> {
        self.admin(machine_id, SetKeepAwake { enabled, ..Default::default() }.into()).await.map(|_| ())
    }

    /// `SetAgentDefaults` sets what a coding agent's sessions on a machine
    /// run with when the client names no model: a setting.
    pub async fn set_agent_defaults(self: &Arc<Self>, machine_id: &str, d: AgentDefaults) -> Result<()> {
        self.admin(machine_id, d.into()).await.map(|_| ())
    }

    /// `SetAgentHidden` hides a coding agent a machine lists, or shows it
    /// again: a setting, as agent defaults are.
    pub async fn set_agent_hidden(self: &Arc<Self>, machine_id: &str, agent: &str, hidden: bool) -> Result<()> {
        let c = SetAgentHidden { agent: agent.to_string(), hidden, ..Default::default() };
        self.admin(machine_id, c.into()).await.map(|_| ())
    }

    /// `SetAgentPaused` pauses a coding agent on a machine, or resumes it:
    /// a setting, as hiding one is. resume_at, with paused: when it resumes
    /// by itself (none: when the owner resumes it).
    pub async fn set_agent_paused(
        self: &Arc<Self>,
        machine_id: &str,
        agent: &str,
        paused: bool,
        resume_at: Option<Timestamp>,
    ) -> Result<()> {
        let c = SetAgentPaused {
            agent: agent.to_string(),
            paused,
            resume_at: resume_at.map(MessageField::some).unwrap_or_default(),
            ..Default::default()
        };
        self.admin(machine_id, c.into()).await.map(|_| ())
    }

    /// `SetAgentCategory` files a coding agent a machine lists as a kind,
    /// or back to told from what it is (工单 #52, #93): a setting.
    pub async fn set_agent_category(self: &Arc<Self>, machine_id: &str, agent: &str, category: &str) -> Result<()> {
        let c = SetAgentCategory { agent: agent.to_string(), category: category.to_string(), ..Default::default() };
        self.admin(machine_id, c.into()).await.map(|_| ())
    }

    /// `SetAgentClientName` sets the name Aide gives a coding agent on a
    /// machine for itself (工单 #187): a setting.
    pub async fn set_agent_client_name(self: &Arc<Self>, machine_id: &str, agent: &str, name: &str) -> Result<()> {
        let c = SetAgentClientName { agent: agent.to_string(), client_name: name.to_string(), ..Default::default() };
        self.admin(machine_id, c.into()).await.map(|_| ())
    }

    /// `SetAgentKickoffPack` enables or disables the startup workspace
    /// snapshot and behavior guidance pack for an agent on a machine
    /// (工单 #209).
    pub async fn set_agent_kickoff_pack(self: &Arc<Self>, machine_id: &str, agent: &str, enabled: bool) -> Result<()> {
        let c = SetAgentKickoffPack { agent: agent.to_string(), enabled, ..Default::default() };
        self.admin(machine_id, c.into()).await.map(|_| ())
    }

    /// `SetAgentQuotaWarmup` sets a coding agent's automatic quota warm-up
    /// on a machine (工单 #222): a setting, as its defaults are.
    pub async fn set_agent_quota_warmup(self: &Arc<Self>, machine_id: &str, w: SetAgentQuotaWarmup) -> Result<()> {
        self.admin(machine_id, w.into()).await.map(|_| ())
    }

    // -----------------------------------------------------------------
    // Removing a machine.

    /// `RemoveMachine` removes a machine; with erase_her, the data Her left
    /// there (from before Aide dropped her) is erased first, which needs
    /// the machine to answer: otherwise nothing is removed.
    pub async fn remove_machine(self: &Arc<Self>, machine_id: &str, erase_her: bool) -> Result<()> {
        let (ctl, _) = self.control().await?;
        if erase_her {
            erase_her_data(self, machine_id).await?;
        }
        // A grant Her held on that machine, from before Aide dropped her,
        // goes with it.
        let her = her_grants(self, machine_id).await;
        let owner_id = self.state.lock().unwrap().owner_id.clone();
        ctl.revoke(RevokeRequest {
            revocations: MessageField::some(RevocationList {
                owner_id,
                revoked_machine_ids: vec![machine_id.to_string()],
                revoked_grant_ids: her.clone(),
                ..Default::default()
            }),
            ..Default::default()
        })
        .await?;
        for id in &her {
            let _ = self.st.set_revoked(id);
        }
        forget_her(self, machine_id);
        if self.status().local_machine_id == machine_id {
            let _ = self.set_local_machine(false, "").await;
        }
        Ok(())
    }

    // -----------------------------------------------------------------
    // Every machine that answers.

    /// `onlineMachines` returns the machines that can be reached
    /// (optionally just one, by id or name): this device's own always, the
    /// others when online.
    pub(crate) async fn online_machines(
        self: &Arc<Self>,
        only: &str,
    ) -> Result<(Vec<LocalMachineView>, Vec<Unreachable>)> {
        let machines = self.machines().await?;
        let mut on = Vec::new();
        let mut off = Vec::new();
        for n in machines {
            if !only.is_empty() && n.machine_id != only && n.machine_name != only {
                continue;
            }
            if n.online || n.local {
                on.push(n);
            } else {
                off.push(Unreachable {
                    machine_id: n.machine_id,
                    machine_name: n.machine_name,
                    error: "offline".into(),
                    ..Default::default()
                });
            }
        }
        Ok((on, off))
    }

    /// `fanOut` runs remote on each machine over the relay, and local on
    /// this device's own in process; the machines it fails on come back
    /// unreachable, and the relay not answering as the error.
    pub(crate) async fn fan_out<L, LF, R, RF>(
        self: &Arc<Self>,
        machines: &[LocalMachineView],
        local: L,
        remote: R,
    ) -> (Bad, Option<Error>)
    where
        L: Fn(Arc<dyn LocalMachine>, LocalMachineView) -> LF,
        LF: Future<Output = Result<()>>,
        R: Fn(aide_peer::Machine, LocalMachineView) -> RF + Clone + Send + Sync + 'static,
        RF: Future<Output = Result<()>> + Send + 'static,
    {
        let mut by_id = HashMap::new();
        let mut ids = Vec::new();
        let mut bad = Vec::new();
        for n in machines {
            if !n.local {
                by_id.insert(n.machine_id.clone(), n.clone());
                ids.push(n.machine_id.clone());
                continue;
            }
            if let Some(l) = self.local()
                && let Err(e) = local(l, n.clone()).await
            {
                bad.push(Unreachable {
                    machine_id: n.machine_id.clone(),
                    machine_name: n.machine_name.clone(),
                    error: go_text(&e),
                    ..Default::default()
                });
            }
        }
        if ids.is_empty() {
            return (bad, None);
        }
        let c = match self.relay().await {
            Ok(c) => c,
            Err(e) => return (bad, Some(e)),
        };
        let metas = Arc::new(by_id);
        let m2 = metas.clone();
        let errs = c
            .fan_out(&ids, move |pn: aide_peer::Machine| {
                let (remote, meta) = (remote.clone(), m2.get(&pn.machine_id).cloned().unwrap_or_default());
                async move { remote(pn, meta).await.map_err(|e| aide_peer::Error::Other(go_text(&e))) }
            })
            .await;
        for (id, e) in errs {
            let name = metas.get(&id).map(|m| m.machine_name.clone()).unwrap_or_default();
            bad.push(Unreachable { machine_id: id, machine_name: name, error: fan_text(&e), ..Default::default() });
        }
        (bad, None)
    }
}

// ---------------------------------------------------------------------
// Her's leftovers on a machine removed (whose rest is
// O1.6's).

/// `eraseHerData` has a machine erase the data Her left there, signed by
/// the root key as turning her off was: the machine answers how it went.
pub(crate) async fn erase_her_data(o: &Arc<Owner>, machine_id: &str) -> Result<()> {
    if o.only_machine().is_some() {
        return Err(Error::new(
            ErrorCode::FailedPrecondition,
            "one of your devices has to erase Her's data: this computer is only a machine",
        ));
    }
    let owner_id = o.state.lock().unwrap().owner_id.clone();
    let signed = o.sign_root(&[Unsigned::of(&erase_her_command(&owner_id, machine_id))]).await?;
    let c = o.relay().await?;
    let n =
        c.machine(machine_id, MACHINE_WITHIN).await.map_err(|e| Error::new(ErrorCode::Unavailable, e.to_string()))?;
    let req = ApplyAdminCommandRequest { command: MessageField::some(signed[0].clone()), ..Default::default() };
    match n.admin().apply_admin_command(req).await {
        Ok(res) => her_erased(&res.into_owned().message),
        Err(e) => {
            c.forget_machine(&n);
            Err(older_machine(e))
        }
    }
}

/// `herGrants` are the ids of the grants Her held on a machine and that
/// still stand: revoked with the machine. One that stands on a machine the
/// owner keeps is theirs to revoke, as any agent's (RevokeClient).
pub(crate) async fn her_grants(o: &Arc<Owner>, machine_id: &str) -> Vec<String> {
    let Ok((ctl, _)) = o.control().await else {
        return Vec::new();
    };
    let Ok(res) = ctl.list_clients(ListClientsRequest::default()).await else {
        return Vec::new();
    };
    let res = res.into_owned();
    let (trust, owner_id) = {
        let s = o.state.lock().unwrap();
        (s.trust.clone(), s.owner_id.clone())
    };
    let Some(trust) = trust else {
        return Vec::new();
    };
    let mut ids: Vec<String> = Vec::new();
    for c in &res.clients {
        let Ok((g, _)) = trust.verify_grant_crypto(&c.grant.as_option().cloned().unwrap_or_default()) else {
            continue;
        };
        if g.owner_id != owner_id || g.her_machine_id != machine_id || c.revoked || ids.contains(&g.grant_id) {
            continue;
        }
        ids.push(g.grant_id);
    }
    ids
}

/// `forgetHer` drops what this device kept of a removed machine's Her.
pub(crate) fn forget_her(o: &Owner, machine_id: &str) {
    for table in ["her_waiting", "her_status", "her_bots", "her_conversations", "her_deliveries"] {
        let r = o.st.with(|db| {
            db.execute(&format!("DELETE FROM {table} WHERE machine_id=?"), [machine_id])
                .map(|_| ())
                .map_err(crate::plain)
        });
        if let Err(e) = r {
            o.warn(
                "forgetting a removed machine's Her",
                &[("machine", machine_id.to_string()), ("table", table.to_string()), ("err", go_text(&e))],
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// TestRenameTo: a rename keeps what a machine name can be of the
    /// name, and refuses a name of which nothing is left, rather than call
    /// it "machine" (a pairing's fallback).
    #[test]
    fn rename_to_keeps_or_refuses() {
        for (input, want) in [
            ("My PC", "my-pc"),
            ("办公室Win", "win"),
            ("工作站 2", "2"),
            ("studio-mac", "studio-mac"),
            ("machine", "machine"),
        ] {
            assert_eq!(rename_to(input).unwrap(), want, "{input:?}");
        }
        for input in ["我的电脑", "ｗｏｒｋ", " - ", ""] {
            let e = rename_to(input).expect_err(input);
            assert_eq!(e.code, ErrorCode::InvalidArgument, "{input:?}");
            let m = crate::text(&e);
            assert!(m.contains("has no letter or digit"), "{m}");
        }
        assert_eq!(
            crate::text(&rename_to(" 我的电脑 ").unwrap_err()),
            "\"我的电脑\" has no letter or digit; a machine name uses lowercase letters, digits and -"
        );
    }

    /// An old machine's "unknown admin command" says to update it there;
    /// any other answer passes as it came.
    #[test]
    fn older_machine_says_update() {
        let e = older_machine(Error::new(ErrorCode::InvalidArgument, "unknown admin command"));
        assert_eq!(e.code, ErrorCode::Unimplemented);
        assert_eq!(aide_peer::reason::of(&e), "machine_older");
        assert_eq!(
            go_text(&e),
            "unimplemented: Aide on this machine is older and doesn't know this command: update it there, then try again"
        );
        let e = older_machine(Error::new(ErrorCode::InvalidArgument, "bad name"));
        assert_eq!((e.code, go_text(&e)), (ErrorCode::InvalidArgument, "invalid_argument: bad name".into()));
    }

    /// A machine that could not be reached: the relay's reason as it gave
    /// it, else unavailable saying why.
    #[test]
    fn unreached_keeps_the_reason() {
        let e = unreached(
            aide_peer::Error::Refused { reason: "machine_offline".into(), message: "it is off".into() },
            |w| w,
        );
        assert_eq!((e.code, aide_peer::reason::of(&e)), (ErrorCode::Unavailable, "machine_offline".into()));
        let e = unreached(aide_peer::Error::Timeout, |w| w);
        assert_eq!(go_text(&e), "unavailable: context deadline exceeded");
    }

    /// What a machine says about erasing Her's data.
    #[test]
    fn her_erased_reads_the_answer() {
        assert!(her_erased(HER_ERASED).is_ok());
        let e = her_erased(HER_OFF).unwrap_err();
        assert_eq!(e.code, ErrorCode::FailedPrecondition);
        let e = her_erased("no such thing").unwrap_err();
        assert_eq!((e.code, go_text(&e)), (ErrorCode::Internal, "internal: no such thing".into()));
    }

    /// The settings go unsigned; anything else is signed.
    #[test]
    fn settings_go_unsigned() {
        assert!(is_setting(&SetName::default().into()));
        assert!(is_setting(&SetPaused::default().into()));
        assert!(is_setting(&SetKeepAwake::default().into()));
        assert!(!is_setting(&SetHer::default().into()));
    }

    /// Forgetting a removed machine's Her empties its rows in every table
    /// Her kept, and only its.
    #[test]
    fn forget_her_drops_only_that_machine() {
        let dir = tempfile::tempdir().unwrap();
        let o = Owner::open_profile(crate::Config::new(dir.path())).unwrap();
        o.st.with(|db| {
            for m in ["m_a", "m_b"] {
                db.execute("INSERT INTO her_status(machine_id,status) VALUES(?,x'00')", [m]).unwrap();
                db.execute("INSERT INTO her_bots(machine_id,bot) VALUES(?,x'00')", [m]).unwrap();
            }
            Ok(())
        })
        .unwrap();
        forget_her(&o, "m_a");
        let left: Vec<String> =
            o.st.with(|db| {
                let mut st =
                    db.prepare("SELECT machine_id FROM her_status UNION ALL SELECT machine_id FROM her_bots").unwrap();
                let rows = st.query_map([], |r| r.get::<_, String>(0)).unwrap();
                Ok(rows.map(|r| r.unwrap()).collect())
            })
            .unwrap();
        assert_eq!(left, ["m_b", "m_b"]);
        o.close();
    }
}
