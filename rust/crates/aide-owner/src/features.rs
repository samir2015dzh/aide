//! `owner.go`'s features of a machine (1361–2484): its repositories and
//! folders, its coding agents (signing in, accounts, Test, custom and ACP
//! Registry agents, updates), updating Aide on it, its ops log, the
//! DeepSeek Harness, Claude desktop and Antigravity sessions it has, its
//! automations, and rooms.
//!
//! Each goes to this device's own machine in process when it is the one
//! named (the [`LocalMachine`] trait's call of the same name), else to the
//! machine end to end, through the relay (aide-peer's `Machine`), with the
//! same messages either way.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use aide_peer::Machine;
use aide_proto::aide::local::v1 as lv1;
use aide_proto::aide::machine::v1 as mv1;
use aide_proto::aide::relay::v1::RoomWaitingRequest;
use buffa::MessageField;
use buffa_types::google::protobuf::Timestamp;
use connectrpc::ErrorCode;

use crate::localmachine::LocalMachine;
use crate::machines::ts;
use crate::owner::{ClaudeSeen, DshSeen, Owner};
use crate::{Error, Result, go_text, peer_err};

/// Where a call for a machine goes: this device's own machine, in process,
/// or another over this device's connection to it.
pub(crate) enum Target {
    Local(Arc<dyn LocalMachine>),
    Remote(Machine),
}

/// Calls method on the machine t names: the trait's call in process, else
/// the client of service (`admin`, `session`, `info`) end to end.
macro_rules! call {
    ($t:expr, $svc:ident, $method:ident, $req:expr) => {
        match $t {
            $crate::features::Target::Local(l) => l.$method($req).await,
            $crate::features::Target::Remote(n) => n.$svc().$method($req).await.map(|r| r.into_owned()),
        }
    };
}
pub(crate) use call;

/// Runs method on each of the machines given (`fanOut`), in process on
/// this device's own: what each answered, and those that did not.
macro_rules! gather {
    ($o:expr, $on:expr, $method:ident, $req:expr) => {{
        let req = $req;
        let lr = req.clone();
        $o.gather(
            $on,
            move |l: std::sync::Arc<dyn $crate::localmachine::LocalMachine>| async move { l.$method(lr).await },
            move |n: aide_peer::Machine| {
                let r = req.clone();
                async move { n.admin().$method(r).await.map(|x| x.into_owned()) }
            },
        )
        .await
    }};
}

/// What [`Owner::gather`] got: each machine's answer, the machines that did
/// not answer, and why none of the others were asked (the relay could not
/// be reached).
pub(crate) struct Gathered<T> {
    pub got: Vec<(lv1::Machine, T)>,
    pub bad: Vec<lv1::Unreachable>,
    pub err: Option<Error>,
}

/// A time to order by, as Go's `AsTime` makes it (unset: 1970).
pub(crate) fn at(t: &Timestamp) -> (i64, i32) {
    (t.seconds, t.nanos)
}

/// An unreachable machine, saying why.
pub(crate) fn unreachable(m: &lv1::Machine, why: String) -> lv1::Unreachable {
    lv1::Unreachable {
        machine_id: m.machine_id.clone(),
        machine_name: m.machine_name.clone(),
        error: why,
        ..Default::default()
    }
}

/// Go's `err.Error()` of what reaching a machine failed with.
pub(crate) fn peer_text(e: aide_peer::Error) -> String {
    match e {
        e @ aide_peer::Error::Refused { .. } => go_text(&peer_err(e)),
        e => e.to_string(),
    }
}

/// `machine.IsShadowRoom`: the id is a shadow conversation's, which every
/// one of the owner's machines keeps a copy of (工单 #164).
pub(crate) fn is_shadow_room(id: &str) -> bool {
    id.starts_with("room_shadow_")
}

fn no_host_online() -> Error {
    aide_peer::reason::new(
        ErrorCode::Unavailable,
        "no_host_online",
        "no machine of yours is online to keep the conversation: start Aide on one",
        &[],
    )
}

fn no_room_host_online() -> Error {
    aide_peer::reason::new(
        ErrorCode::Unavailable,
        "no_room_host_online",
        "no machine of yours is online to keep the room: start Aide on one",
        &[],
    )
}

/// `roomCheckWait` is how long a machine has to say whether its members
/// can be reached: it checks its coding agents again, each CLI run.
const ROOM_CHECK_WAIT: Duration = Duration::from_secs(30);

impl Owner {
    /// The machine named by id, this device's own when it is that one
    /// (Go's `if l := o.local(); l != nil && l.MachineID() == machineID`),
    /// else end to end (`machineClient`).
    pub(crate) async fn direct(self: &Arc<Self>, machine_id: &str) -> Result<Target> {
        if let Some(l) = self.local().filter(|l| l.machine_id() == machine_id) {
            return Ok(Target::Local(l));
        }
        Ok(Target::Remote(self.machine_client(machine_id).await?))
    }

    /// `onMachine`, `onDSHMachine`: the machine named by id or name, this
    /// device's own in process, another end to end.
    pub(crate) async fn on_machine(self: &Arc<Self>, machine_id: &str) -> Result<Target> {
        let m = self.find_machine(machine_id).await?;
        if m.local
            && let Some(l) = self.local()
        {
            return Ok(Target::Local(l));
        }
        Ok(Target::Remote(self.machine_client(&m.machine_id).await?))
    }

    /// `fanOut`, answering what each machine said: remote on each machine
    /// over the relay, at most 8 at a time, each within 30 s, and local on
    /// this device's own in process.
    pub(crate) async fn gather<T, L, LF, R, RF>(
        self: &Arc<Self>,
        machines: &[lv1::Machine],
        local: L,
        remote: R,
    ) -> Gathered<T>
    where
        T: Send + 'static,
        L: FnOnce(Arc<dyn LocalMachine>) -> LF,
        LF: Future<Output = Result<T>>,
        R: Fn(Machine) -> RF + Clone + Send + Sync + 'static,
        RF: Future<Output = Result<T>> + Send + 'static,
    {
        let mut out = Gathered { got: Vec::new(), bad: Vec::new(), err: None };
        let mut by_id: HashMap<String, lv1::Machine> = HashMap::new();
        let mut ids = Vec::new();
        let mut local = Some(local);
        for n in machines {
            if !n.local {
                by_id.insert(n.machine_id.clone(), n.clone());
                ids.push(n.machine_id.clone());
                continue;
            }
            if let (Some(l), Some(f)) = (self.local(), local.take()) {
                match f(l).await {
                    Ok(v) => out.got.push((n.clone(), v)),
                    Err(e) => out.bad.push(unreachable(n, go_text(&e))),
                }
            }
        }
        if ids.is_empty() {
            return out;
        }
        let c = match self.relay().await {
            Ok(c) => c,
            Err(e) => {
                out.err = Some(e);
                return out;
            }
        };
        let got: Arc<Mutex<Vec<(String, T)>>> = Arc::default();
        let g = got.clone();
        let errs = c
            .fan_out(&ids, move |n: Machine| {
                let (remote, g) = (remote.clone(), g.clone());
                async move {
                    let id = n.machine_id.clone();
                    match remote(n).await {
                        Ok(v) => {
                            g.lock().unwrap().push((id, v));
                            Ok(())
                        }
                        Err(e) => Err(aide_peer::Error::other(go_text(&e))),
                    }
                }
            })
            .await;
        for (id, v) in std::mem::take(&mut *got.lock().unwrap()) {
            if let Some(m) = by_id.get(&id) {
                out.got.push((m.clone(), v));
            }
        }
        for (id, e) in errs {
            if let Some(m) = by_id.get(&id) {
                out.bad.push(unreachable(m, peer_text(e)));
            }
        }
        out
    }

    /// `MachineRepos` lists a machine's git repositories under its home
    /// folder, for Add a Project; this device's own machine is searched in
    /// process.
    pub async fn machine_repos(self: &Arc<Self>, machine_id: &str) -> Result<Vec<mv1::Repo>> {
        let t = self.direct(machine_id).await?;
        Ok(call!(t, admin, list_repos, mv1::ListReposRequest::default())?.repos)
    }

    /// `MachineFolders` lists the folders in one of a machine's folders, for
    /// Add a Project, each with what already uses it.
    pub async fn machine_folders(
        self: &Arc<Self>,
        machine_id: &str,
        path: &str,
        hidden: bool,
    ) -> Result<mv1::ListFoldersResponse> {
        let t = self.direct(machine_id).await?;
        let req = mv1::ListFoldersRequest { path: path.to_string(), hidden, ..Default::default() };
        let mut res = call!(t, admin, list_folders, req)?;
        self.enrich_folders_with_occupancy(machine_id, &mut res).await;
        Ok(res)
    }

    /// `StartMachineAgentLogin` signs a coding agent in on a machine (工单
    /// #51), or gives the sign-in under way there the code its address's
    /// page showed (工单 #118).
    pub async fn start_machine_agent_login(
        self: &Arc<Self>,
        machine_id: &str,
        req: mv1::StartAgentLoginRequest,
    ) -> Result<mv1::StartAgentLoginResponse> {
        let t = self.direct(machine_id).await?;
        call!(t, admin, start_agent_login, req)
    }

    /// `ChangeMachineAgentAccount` adds, renames, selects or removes an
    /// account of a coding agent on a machine (工单 #191).
    pub async fn change_machine_agent_account(
        self: &Arc<Self>,
        machine_id: &str,
        req: mv1::ChangeAgentAccountRequest,
    ) -> Result<mv1::ChangeAgentAccountResponse> {
        let t = self.direct(machine_id).await?;
        call!(t, admin, change_agent_account, req)
    }

    /// `TestMachineAgent` runs Test with a coding agent on a machine.
    pub async fn test_machine_agent(self: &Arc<Self>, machine_id: &str, agent: &str) -> Result<mv1::TestAgentResponse> {
        let t = self.direct(machine_id).await?;
        call!(t, admin, test_agent, mv1::TestAgentRequest { agent: agent.to_string(), ..Default::default() })
    }

    /// `MachineCustomAgents` lists a machine's custom agents.
    pub async fn machine_custom_agents(self: &Arc<Self>, machine_id: &str) -> Result<mv1::ListCustomAgentsResponse> {
        let t = self.direct(machine_id).await?;
        call!(t, admin, list_custom_agents, mv1::ListCustomAgentsRequest::default())
    }

    /// `SaveMachineCustomAgent` adds or changes a custom agent on a machine.
    pub async fn save_machine_custom_agent(self: &Arc<Self>, machine_id: &str, a: mv1::CustomAgent) -> Result<()> {
        let t = self.direct(machine_id).await?;
        call!(
            t,
            admin,
            save_custom_agent,
            mv1::SaveCustomAgentRequest { agent: MessageField::some(a), ..Default::default() }
        )?;
        Ok(())
    }

    /// `RemoveMachineCustomAgent` takes a custom agent off a machine.
    pub async fn remove_machine_custom_agent(self: &Arc<Self>, machine_id: &str, name: &str) -> Result<()> {
        let t = self.direct(machine_id).await?;
        call!(
            t,
            admin,
            remove_custom_agent,
            mv1::RemoveCustomAgentRequest { name: name.to_string(), ..Default::default() }
        )?;
        Ok(())
    }

    /// `TestMachineCustomAgent` starts an agent as given once on a machine
    /// and does the ACP handshake.
    pub async fn test_machine_custom_agent(
        self: &Arc<Self>,
        machine_id: &str,
        a: mv1::CustomAgent,
    ) -> Result<mv1::TestCustomAgentResponse> {
        let t = self.direct(machine_id).await?;
        call!(
            t,
            admin,
            test_custom_agent,
            mv1::TestCustomAgentRequest { agent: MessageField::some(a), ..Default::default() }
        )
    }

    /// `MachineACPRegistry` lists the official ACP Registry's agents for a
    /// machine (工单 #110).
    pub async fn machine_acp_registry(
        self: &Arc<Self>,
        machine_id: &str,
        refresh: bool,
    ) -> Result<mv1::ListACPRegistryResponse> {
        let t = self.direct(machine_id).await?;
        call!(t, admin, list_acp_registry, mv1::ListACPRegistryRequest { refresh, ..Default::default() })
    }

    /// `InstallMachineACPRegistryAgent` downloads, verifies and registers an
    /// official ACP Registry agent on a machine (工单 #110).
    pub async fn install_machine_acp_registry_agent(
        self: &Arc<Self>,
        machine_id: &str,
        registry_id: &str,
        name: &str,
    ) -> Result<mv1::InstallACPRegistryAgentResponse> {
        let req = mv1::InstallACPRegistryAgentRequest {
            registry_id: registry_id.to_string(),
            name: name.to_string(),
            ..Default::default()
        };
        let t = self.direct(machine_id).await?;
        call!(t, admin, install_acp_registry_agent, req)
    }

    /// `UpdateMachineAgent` runs a built-in agent's CLI updater on a
    /// machine (工单 #178).
    pub async fn update_machine_agent(
        self: &Arc<Self>,
        machine_id: &str,
        name: &str,
    ) -> Result<mv1::UpdateAgentResponse> {
        let t = self.direct(machine_id).await?;
        call!(t, admin, update_agent, mv1::UpdateAgentRequest { name: name.to_string(), ..Default::default() })
    }

    /// `UpdateMachine` has a machine update Aide to the latest release (工单
    /// #250); its version is read back from its status once it is back.
    pub async fn update_machine(self: &Arc<Self>, machine_id: &str, now: bool) -> Result<mv1::UpdateMachineResponse> {
        let req = mv1::UpdateMachineRequest { now, ..Default::default() };
        match self.direct(machine_id).await? {
            Target::Local(l) => l.update_machine(req).await,
            Target::Remote(n) => match n.admin().update_machine(req).await {
                Ok(r) => Ok(r.into_owned()),
                Err(e) if e.code == ErrorCode::Unimplemented => Err(aide_peer::reason::new(
                    ErrorCode::Unimplemented,
                    "machine_older",
                    "Aide on this machine is older and can't be updated from a device: update it there once, then try again",
                    &[],
                )),
                Err(e) => Err(e),
            },
        }
    }

    /// `ListExecLog` gathers the machines' ops logs (docs/machine-ops.md):
    /// the commands agents ran, or were refused, on each, newest first.
    pub async fn list_exec_log(self: &Arc<Self>, machine_id: &str) -> Result<lv1::ListExecLogResponse> {
        let (on, off) = self.online_machines(machine_id).await?;
        let g = gather!(self, &on, list_exec_log, mv1::ListExecLogRequest::default());
        let mut out = lv1::ListExecLogResponse { unreachable: off, ..Default::default() };
        for (meta, res) in g.got {
            for r in res.records {
                out.entries.push(lv1::ExecLogEntry {
                    machine_id: meta.machine_id.clone(),
                    machine_name: meta.machine_name.clone(),
                    record: MessageField::some(r),
                    ..Default::default()
                });
            }
        }
        out.unreachable.extend(g.bad);
        out.entries.sort_by_key(|a| std::cmp::Reverse(at(&a.record.started_at)));
        match g.err {
            Some(e) => Err(e),
            None => Ok(out),
        }
    }

    /// `ListDSHSessions` gathers the DeepSeek Harness sessions Aide did not
    /// start on the machines, newest activity first. A machine that can't
    /// be reached has its sessions as last read here, marked lost: their
    /// state is last known, never taken for what they do now
    /// (docs/session-states.md).
    pub async fn list_dsh_sessions(self: &Arc<Self>, machine_id: &str) -> Result<lv1::ListDSHSessionsResponse> {
        let (on, off) = self.online_machines(machine_id).await?;
        let now = SystemTime::now();
        let g = gather!(self, &on, list_dsh_sessions, mv1::ListDSHSessionsRequest::default());
        let mut out = lv1::ListDSHSessionsResponse { unreachable: off, ..Default::default() };
        for (meta, res) in g.got {
            let entries = dsh_entries(&res, &meta.machine_id, &meta.machine_name, now);
            self.seen.lock().unwrap().dsh.insert(meta.machine_id.clone(), DshSeen { entries: entries.clone() });
            out.sessions.extend(entries);
            if res.bridge.is_set() || !res.dsh_home.is_empty() {
                out.bridges.push(lv1::DSHBridgeEntry {
                    machine_id: meta.machine_id.clone(),
                    bridge: res.bridge,
                    dsh_home: res.dsh_home,
                    ..Default::default()
                });
            }
        }
        let mut bad = g.bad;
        if let Some(e) = &g.err {
            // The relay can't be reached: neither can the other machines,
            // whose sessions are then lost, as Aide's own are; this one's
            // still read.
            bad.extend(on.iter().filter(|n| !n.local).map(|n| unreachable(n, go_text(e))));
        }
        out.unreachable.extend(bad);
        let lost = self.lost_dsh_entries(&out.unreachable);
        out.sessions.extend(lost);
        out.sessions.sort_by_key(|a| std::cmp::Reverse(at(&a.session.last_activity_at)));
        out.bridges.sort_by(|a, b| a.machine_id.cmp(&b.machine_id));
        Ok(out)
    }

    /// `lostDSHEntries` is the DSH sessions last read of the machines in
    /// off, marked lost.
    fn lost_dsh_entries(&self, off: &[lv1::Unreachable]) -> Vec<lv1::DSHSessionEntry> {
        let seen = self.seen.lock().unwrap();
        let mut out = Vec::new();
        for u in off {
            for e in seen.dsh.get(&u.machine_id).map(|s| s.entries.as_slice()).unwrap_or_default() {
                let mut l = e.clone();
                l.lost = true;
                out.push(l);
            }
        }
        out
    }

    /// `ListClaudeSessions` gathers the Claude Code sessions the Claude
    /// desktop app lists on the machines (but those Aide started), newest
    /// activity first; a machine that can't be reached has them as last
    /// read here, lost, as ListDSHSessions does.
    pub async fn list_claude_sessions(self: &Arc<Self>, machine_id: &str) -> Result<lv1::ListClaudeSessionsResponse> {
        let (on, off) = self.online_machines(machine_id).await?;
        let now = SystemTime::now();
        let g = gather!(self, &on, list_claude_sessions, mv1::ListClaudeSessionsRequest::default());
        let mut out = lv1::ListClaudeSessionsResponse { unreachable: off, ..Default::default() };
        for (meta, res) in g.got {
            let entries: Vec<lv1::ClaudeSessionEntry> = res
                .sessions
                .into_iter()
                .map(|s| lv1::ClaudeSessionEntry {
                    machine_id: meta.machine_id.clone(),
                    machine_name: meta.machine_name.clone(),
                    session: MessageField::some(s),
                    read_at: MessageField::some(ts(now)),
                    ..Default::default()
                })
                .collect();
            self.seen.lock().unwrap().claude.insert(meta.machine_id.clone(), ClaudeSeen { entries: entries.clone() });
            out.sessions.extend(entries);
            out.indexes.push(lv1::ClaudeIndexEntry {
                machine_id: meta.machine_id.clone(),
                indexes: res.indexes,
                ..Default::default()
            });
        }
        let mut bad = g.bad;
        if let Some(e) = &g.err {
            bad.extend(on.iter().filter(|n| !n.local).map(|n| unreachable(n, go_text(e))));
        }
        out.unreachable.extend(bad);
        {
            let seen = self.seen.lock().unwrap();
            for u in &out.unreachable {
                for e in seen.claude.get(&u.machine_id).map(|s| s.entries.as_slice()).unwrap_or_default() {
                    let mut l = e.clone();
                    l.lost = true;
                    out.sessions.push(l);
                }
            }
        }
        out.sessions.sort_by_key(|a| std::cmp::Reverse(at(&a.session.last_activity_at)));
        out.indexes.sort_by(|a, b| a.machine_id.cmp(&b.machine_id));
        Ok(out)
    }

    /// `ListAntigravitySessions` gathers the conversations the Antigravity
    /// app keeps on the machines (工单 #184), newest activity first. A
    /// machine that can't be reached is listed so; unlike DSH's and
    /// Claude's, nothing of its conversations is kept here meanwhile.
    pub async fn list_antigravity_sessions(
        self: &Arc<Self>,
        machine_id: &str,
    ) -> Result<lv1::ListAntigravitySessionsResponse> {
        let (on, off) = self.online_machines(machine_id).await?;
        let g = gather!(self, &on, list_antigravity_sessions, mv1::ListAntigravitySessionsRequest::default());
        let mut out = lv1::ListAntigravitySessionsResponse { unreachable: off, ..Default::default() };
        for (meta, res) in g.got {
            for s in res.sessions {
                out.sessions.push(lv1::AntigravitySessionEntry {
                    machine_id: meta.machine_id.clone(),
                    machine_name: meta.machine_name.clone(),
                    session: MessageField::some(s),
                    ..Default::default()
                });
            }
            out.folders.push(lv1::AntigravityFolderEntry {
                machine_id: meta.machine_id.clone(),
                folder: res.folder,
                ..Default::default()
            });
        }
        let mut bad = g.bad;
        if let Some(e) = &g.err {
            bad.extend(on.iter().filter(|n| !n.local).map(|n| unreachable(n, go_text(e))));
        }
        out.unreachable.extend(bad);
        out.sessions.sort_by_key(|a| std::cmp::Reverse(at(&a.session.last_activity_at)));
        out.folders.sort_by(|a, b| a.machine_id.cmp(&b.machine_id));
        Ok(out)
    }

    /// `SearchAntigravitySessions` searches the Antigravity app's archives
    /// and the Antigravity sessions Aide runs, on the machines online (工单
    /// #208).
    pub async fn search_antigravity_sessions(
        self: &Arc<Self>,
        req: &lv1::SearchAntigravitySessionsRequest,
    ) -> Result<lv1::SearchAntigravitySessionsResponse> {
        let (on, off) = self.online_machines(&req.machine_id).await?;
        let limit = match req.limit {
            0 => 40,
            l if l > 200 => 200,
            l => l,
        };
        let ask = mv1::SearchAntigravitySessionsRequest {
            query: req.query.clone(),
            scope: req.scope.clone(),
            limit,
            ..Default::default()
        };
        let g = gather!(self, &on, search_antigravity_sessions, ask);
        let mut out = lv1::SearchAntigravitySessionsResponse { unreachable: off, ..Default::default() };
        for (meta, res) in g.got {
            for h in res.hits {
                out.hits.push(lv1::AntigravitySearchHitEntry {
                    machine_id: meta.machine_id.clone(),
                    machine_name: meta.machine_name.clone(),
                    hit: MessageField::some(h),
                    ..Default::default()
                });
            }
        }
        let mut bad = g.bad;
        if let Some(e) = &g.err {
            bad.extend(on.iter().filter(|n| !n.local).map(|n| unreachable(n, go_text(e))));
        }
        out.unreachable.extend(bad);
        out.hits.sort_by(|a, b| {
            at(&b.hit.timestamp)
                .cmp(&at(&a.hit.timestamp))
                .then_with(|| a.machine_id.cmp(&b.machine_id))
                .then_with(|| b.hit.event_seq.cmp(&a.hit.event_seq))
        });
        out.hits.truncate(limit as usize);
        Ok(out)
    }

    /// `ListAutomations` gathers the owner's automations on the machines
    /// (工单 #189), by machine, each machine's oldest first, with each
    /// machine's time zone, which its schedules are in.
    pub async fn list_automations(self: &Arc<Self>, machine_id: &str) -> Result<lv1::ListAutomationsResponse> {
        let (on, off) = self.online_machines(machine_id).await?;
        let g = gather!(self, &on, list_automations, mv1::ListAutomationsRequest::default());
        let mut out = lv1::ListAutomationsResponse { unreachable: off, ..Default::default() };
        for (meta, res) in g.got {
            for a in res.automations {
                out.automations.push(lv1::AutomationEntry {
                    machine_id: meta.machine_id.clone(),
                    machine_name: meta.machine_name.clone(),
                    automation: MessageField::some(a),
                    ..Default::default()
                });
            }
            out.zones.push(lv1::AutomationZone {
                machine_id: meta.machine_id.clone(),
                time_zone: res.time_zone,
                utc_offset_seconds: res.utc_offset_seconds,
                ..Default::default()
            });
        }
        let mut bad = g.bad;
        if let Some(e) = &g.err {
            bad.extend(on.iter().filter(|n| !n.local).map(|n| unreachable(n, go_text(e))));
        }
        out.unreachable.extend(bad);
        out.automations.sort_by(|a, b| {
            a.machine_name
                .cmp(&b.machine_name)
                .then_with(|| at(&a.automation.created_at).cmp(&at(&b.automation.created_at)))
        });
        out.zones.sort_by(|a, b| a.machine_id.cmp(&b.machine_id));
        Ok(out)
    }

    /// `SaveAutomation` goes to the machine named.
    pub async fn save_automation(
        self: &Arc<Self>,
        req: &lv1::SaveAutomationRequest,
    ) -> Result<mv1::SaveAutomationResponse> {
        let t = self.on_machine(&req.machine_id).await?;
        call!(
            t,
            admin,
            save_automation,
            mv1::SaveAutomationRequest { automation: req.automation.clone(), ..Default::default() }
        )
    }

    /// `DeleteAutomation` goes to the machine named.
    pub async fn delete_automation(
        self: &Arc<Self>,
        req: &lv1::DeleteAutomationRequest,
    ) -> Result<mv1::DeleteAutomationResponse> {
        let t = self.on_machine(&req.machine_id).await?;
        let r = mv1::DeleteAutomationRequest { automation_id: req.automation_id.clone(), ..Default::default() };
        call!(t, admin, delete_automation, r)
    }

    /// `RunAutomation` goes to the machine named.
    pub async fn run_automation(
        self: &Arc<Self>,
        req: &lv1::RunAutomationRequest,
    ) -> Result<mv1::RunAutomationResponse> {
        let t = self.on_machine(&req.machine_id).await?;
        call!(
            t,
            admin,
            run_automation,
            mv1::RunAutomationRequest { automation_id: req.automation_id.clone(), ..Default::default() }
        )
    }

    /// `ListAutomationRuns` is one automation's run history on a machine
    /// (工单 #275).
    pub async fn list_automation_runs(
        self: &Arc<Self>,
        req: &lv1::ListAutomationRunsRequest,
    ) -> Result<mv1::ListAutomationRunsResponse> {
        let t = self.on_machine(&req.machine_id).await?;
        let r = mv1::ListAutomationRunsRequest { automation_id: req.automation_id.clone(), ..Default::default() };
        call!(t, admin, list_automation_runs, r)
    }

    /// `ReadAntigravitySession` reads one of them on a machine.
    pub async fn read_antigravity_session(
        self: &Arc<Self>,
        req: &lv1::ReadAntigravitySessionRequest,
    ) -> Result<mv1::ReadAntigravitySessionResponse> {
        let r = mv1::ReadAntigravitySessionRequest {
            session_id: req.session_id.clone(),
            after_seq: req.after_seq,
            before_seq: req.before_seq,
            limit: req.limit,
            view: req.view,
            ..Default::default()
        };
        let t = self.on_machine(&req.machine_id).await?;
        call!(t, admin, read_antigravity_session, r)
    }

    /// `ReadClaudeSession` reads one of them on a machine.
    pub async fn read_claude_session(
        self: &Arc<Self>,
        req: &lv1::ReadClaudeSessionRequest,
    ) -> Result<mv1::ReadClaudeSessionResponse> {
        let r = mv1::ReadClaudeSessionRequest {
            session_id: req.session_id.clone(),
            after_seq: req.after_seq,
            before_seq: req.before_seq,
            limit: req.limit,
            view: req.view,
            ..Default::default()
        };
        let t = self.on_machine(&req.machine_id).await?;
        call!(t, admin, read_claude_session, r)
    }

    /// `ContinueClaudeSession` goes on with one of them in Aide, on its
    /// machine (工单 #181).
    pub async fn continue_claude_session(
        self: &Arc<Self>,
        req: &lv1::ContinueClaudeSessionRequest,
    ) -> Result<mv1::ContinueClaudeSessionResponse> {
        let r = mv1::ContinueClaudeSessionRequest {
            session_id: req.session_id.clone(),
            prompt: req.prompt.clone(),
            project_id: req.project_id.clone(),
            idempotency_key: req.idempotency_key.clone(),
            ..Default::default()
        };
        let t = self.on_machine(&req.machine_id).await?;
        call!(t, admin, continue_claude_session, r)
    }

    /// `ReadDSHSession` reads a DeepSeek Harness session on a machine.
    pub async fn read_dsh_session(
        self: &Arc<Self>,
        req: &lv1::ReadDSHSessionRequest,
    ) -> Result<mv1::ReadDSHSessionResponse> {
        let t = self.on_machine(&req.machine_id).await?;
        call!(t, admin, read_dsh_session, dsh_read(req))
    }

    /// `SetDSHTakeover`, `SendDSHMessage` and `InterruptDSHSession` take
    /// over a DSH session on a machine (docs/dsh-takeover.md): this
    /// device's own in process, another's over the owner's connection to it.
    pub async fn set_dsh_takeover(
        self: &Arc<Self>,
        req: &lv1::SetDSHTakeoverRequest,
    ) -> Result<mv1::SetDSHTakeoverResponse> {
        let r = mv1::SetDSHTakeoverRequest { session_id: req.session_id.clone(), on: req.on, ..Default::default() };
        let t = self.on_machine(&req.machine_id).await?;
        call!(t, admin, set_dsh_takeover, r)
    }

    pub async fn send_dsh_message(
        self: &Arc<Self>,
        req: &lv1::SendDSHMessageRequest,
    ) -> Result<mv1::SendDSHMessageResponse> {
        let t = self.on_machine(&req.machine_id).await?;
        call!(t, admin, send_dsh_message, dsh_send(req))
    }

    pub async fn interrupt_dsh_session(
        self: &Arc<Self>,
        req: &lv1::InterruptDSHSessionRequest,
    ) -> Result<mv1::InterruptDSHSessionResponse> {
        let r = mv1::InterruptDSHSessionRequest { session_id: req.session_id.clone(), ..Default::default() };
        let t = self.on_machine(&req.machine_id).await?;
        call!(t, admin, interrupt_dsh_session, r)
    }

    /// `DSHSessionQueue` and `UpdateDSHQueue`: what waits in it.
    pub async fn dsh_session_queue(
        self: &Arc<Self>,
        req: &lv1::DSHSessionQueueRequest,
    ) -> Result<mv1::DSHSessionQueueResponse> {
        let r = mv1::DSHSessionQueueRequest { session_id: req.session_id.clone(), ..Default::default() };
        let t = self.on_machine(&req.machine_id).await?;
        call!(t, admin, dsh_session_queue, r)
    }

    pub async fn update_dsh_queue(
        self: &Arc<Self>,
        req: &lv1::UpdateDSHQueueRequest,
    ) -> Result<mv1::DSHSessionQueueResponse> {
        let t = self.on_machine(&req.machine_id).await?;
        call!(t, admin, update_dsh_queue, dsh_queue_update(req))
    }

    pub async fn prepare_dsh_bridge(
        self: &Arc<Self>,
        req: &lv1::PrepareDSHBridgeRequest,
    ) -> Result<mv1::PrepareDSHBridgeResponse> {
        let t = self.on_machine(&req.machine_id).await?;
        call!(t, admin, prepare_dsh_bridge, mv1::PrepareDSHBridgeRequest::default())
    }

    /// `InstallDSHBridge` hands installing the bridge plugin to DSH on the
    /// machine (工单 #59).
    pub async fn install_dsh_bridge(
        self: &Arc<Self>,
        req: &lv1::InstallDSHBridgeRequest,
    ) -> Result<mv1::InstallDSHBridgeResponse> {
        let t = self.on_machine(&req.machine_id).await?;
        call!(t, admin, install_dsh_bridge, mv1::InstallDSHBridgeRequest::default())
    }

    /// `DSHSessionOptions` are the models and permission presets DSH offers
    /// a taken-over session on a machine.
    pub async fn dsh_session_options(
        self: &Arc<Self>,
        req: &lv1::DSHSessionOptionsRequest,
    ) -> Result<mv1::DSHSessionOptionsResponse> {
        let r = mv1::DSHSessionOptionsRequest { session_id: req.session_id.clone(), ..Default::default() };
        let t = self.on_machine(&req.machine_id).await?;
        call!(t, admin, dsh_session_options, r)
    }

    /// The rooms of the machine m, if it can be asked.
    async fn rooms_on(self: &Arc<Self>, machine_id: &str) -> Result<mv1::ListRoomsResponse> {
        let t = self.on_machine(machine_id).await?;
        call!(t, admin, list_rooms, mv1::ListRoomsRequest::default())
    }

    /// `OpenDirectRoom` is the direct room with a personal agent
    /// (ROOMS-DESIGN, G2-a): of those the owner's machines host, the one
    /// with news last, not archived (工单 #202); else one made on this
    /// device's own machine, else on the first machine online (by name), so
    /// the desktop and the phone find the same conversation.
    pub async fn open_direct_room(
        self: &Arc<Self>,
        req: &lv1::OpenDirectRoomRequest,
    ) -> Result<lv1::OpenDirectRoomResponse> {
        let mut machines = self.machines().await?;
        machines.sort_by(|a, b| b.local.cmp(&a.local).then_with(|| a.machine_name.cmp(&b.machine_name)));
        let mut host: Option<lv1::Machine> = None;
        let mut all = Vec::new();
        for m in &machines {
            if !m.online && !m.local {
                continue;
            }
            let Ok(rooms) = self.rooms_on(&m.machine_id).await else {
                continue; // an older machine, or out of reach now
            };
            all.extend(rooms.rooms);
            if host.is_none() {
                host = Some(m.clone());
            }
        }
        if let Some(r) = newest_direct_room(&all, &req.client_id) {
            return Ok(lv1::OpenDirectRoomResponse { room: MessageField::some(r.clone()), ..Default::default() });
        }
        let Some(host) = host else {
            return Err(no_host_online());
        };
        let t = self.on_machine(&host.machine_id).await?;
        let r = call!(
            t,
            admin,
            open_direct_room,
            mv1::OpenDirectRoomRequest { client_id: req.client_id.clone(), ..Default::default() }
        )?;
        Ok(lv1::OpenDirectRoomResponse { room: MessageField::some(r), ..Default::default() })
    }

    /// `ListRoomMessages`: a room's messages; a shadow conversation's put
    /// together from every machine's copy.
    pub async fn list_room_messages(
        self: &Arc<Self>,
        req: &lv1::ListRoomMessagesRequest,
    ) -> Result<mv1::ListRoomMessagesResponse> {
        let r = mv1::ListRoomMessagesRequest { room_id: req.room_id.clone(), limit: req.limit, ..Default::default() };
        if is_shadow_room(&req.room_id) {
            return self.shadow_messages(r).await;
        }
        let t = self.on_machine(&req.machine_id).await?;
        call!(t, admin, list_room_messages, r)
    }

    /// `shadowMessages` is a shadow conversation as one (工单 #164): each of
    /// the owner's machines keeps its own copy, as the post office brought
    /// it each one's sealed copy; here they are put together by message id,
    /// in the post office's order, with the machines that keep one and did
    /// not answer now named, as what only they took may be missing.
    async fn shadow_messages(
        self: &Arc<Self>,
        r: mv1::ListRoomMessagesRequest,
    ) -> Result<mv1::ListRoomMessagesResponse> {
        let machines = self.machines().await?;
        let all = mv1::ListRoomMessagesRequest { room_id: r.room_id.clone(), ..Default::default() };
        let mut parts = Vec::new();
        let mut unreached = Vec::new();
        let mut first: Option<Error> = None;
        for m in &machines {
            if !m.online && !m.local {
                unreached.push(m.machine_id.clone());
                continue;
            }
            let res = match self.on_machine(&m.machine_id).await {
                Ok(t) => call!(t, admin, list_room_messages, all.clone()),
                Err(e) => Err(e),
            };
            match res {
                Err(e) if e.code == ErrorCode::NotFound => continue, // it has taken none of it
                Err(e) => {
                    unreached.push(m.machine_id.clone());
                    first.get_or_insert(e);
                }
                Ok(res) => parts.push(res),
            }
        }
        if parts.is_empty() {
            return Err(
                first.unwrap_or_else(|| Error::new(ErrorCode::NotFound, format!("no conversation {}", r.room_id)))
            );
        }
        let mut merged = merge_shadow(parts, r.limit);
        merged.unreached_machine_ids = unreached;
        Ok(merged)
    }

    /// `PostRoomMessage`.
    pub async fn post_room_message(self: &Arc<Self>, req: &lv1::PostRoomMessageRequest) -> Result<mv1::RoomMessage> {
        let r = mv1::PostRoomMessageRequest {
            room_id: req.room_id.clone(),
            text: req.text.clone(),
            idempotency_key: req.idempotency_key.clone(),
            mentions: req.mentions.clone(),
            light_chat: req.light_chat,
            resend_of: req.resend_of.clone(),
            ..Default::default()
        };
        let t = self.on_machine(&req.machine_id).await?;
        call!(t, admin, post_room_message, r)
    }

    /// `ListRoomWaiting` is what waits at the post office for a machine
    /// hosting rooms, by room (工单 #74): every reply sent into its rooms
    /// while it is away, a personal agent's too, as their envelopes name
    /// the room.
    pub async fn list_room_waiting(self: &Arc<Self>, machine_id: &str) -> Result<lv1::ListRoomWaitingResponse> {
        let (c, _) = self.control().await?;
        let res = c
            .room_waiting(RoomWaitingRequest { inbox: machine_id.to_string(), ..Default::default() })
            .await?
            .into_owned();
        Ok(lv1::ListRoomWaitingResponse {
            rooms: res
                .rooms
                .into_iter()
                .map(|r| lv1::RoomWaiting {
                    room_id: r.room_id,
                    messages: r.messages,
                    since: r.since,
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        })
    }

    /// `roomMachines` are the owner's machines that answer now, this
    /// device's own first, then by name: where rooms are.
    pub(crate) async fn room_machines(self: &Arc<Self>) -> Result<Vec<lv1::Machine>> {
        let mut out: Vec<lv1::Machine> = self.machines().await?.into_iter().filter(|m| m.online || m.local).collect();
        out.sort_by(|a, b| b.local.cmp(&a.local).then_with(|| a.machine_name.cmp(&b.machine_name)));
        Ok(out)
    }

    /// `ListRooms` is every room on the machines that answer now (G2-b),
    /// each with its host; a machine that can't be asked leaves its rooms
    /// out.
    pub async fn list_rooms(self: &Arc<Self>) -> Result<lv1::ListRoomsResponse> {
        let machines = self.room_machines().await?;
        let mut res = lv1::ListRoomsResponse::default();
        for m in &machines {
            if let Ok(rooms) = self.rooms_on(&m.machine_id).await {
                res.rooms.extend(rooms.rooms);
            }
        }
        res.rooms = one_shadow_each(std::mem::take(&mut res.rooms));
        Ok(res)
    }

    /// `CreateRoom` makes a room of several bots on this device's own
    /// machine, else the first one online. Its coding agents, on whatever
    /// machines, it may wake with the charter this device signs for it
    /// (identity.v1 RoomCharter): each member machine takes the room's wake
    /// only with it.
    pub async fn create_room(self: &Arc<Self>, req: &lv1::CreateRoomRequest) -> Result<mv1::Room> {
        let machines = self.room_machines().await?;
        if machines.is_empty() {
            return Err(no_room_host_online());
        }
        let (host, r) = self.prepare_create_room(req, &machines).await?;
        let t = self.on_machine(&host.machine_id).await?;
        call!(t, admin, create_room, r)
    }

    /// `CheckRoomMembers` asks, for real, whether each member picked for a
    /// room can be reached now (工单 #159): each coding agent of its own
    /// machine, the personal agents of the machine CreateRoom would make the
    /// room on. A machine not online, or not answering in time, has its
    /// members marked so: the roster's word is not taken for it.
    pub async fn check_room_members(
        self: &Arc<Self>,
        req: &mv1::CheckRoomMembersRequest,
    ) -> Result<mv1::CheckRoomMembersResponse> {
        let machines = self.room_machines().await?;
        if machines.is_empty() {
            return Err(no_room_host_online());
        }
        let online: HashSet<&str> = machines.iter().map(|m| m.machine_id.as_str()).collect();
        // The machine to ask → its members.
        let mut by: HashMap<String, Vec<mv1::CreateRoomMember>> = HashMap::new();
        for m in &req.members {
            let mut place = machines[0].machine_id.clone(); // the room's host
            if let Some(rest) = m.bot_key.strip_prefix("m:")
                && let Some((mid, _)) = rest.split_once('/')
            {
                place = mid.to_string();
            }
            by.entry(place).or_default().push(m.clone());
        }
        let mut tasks = tokio::task::JoinSet::new();
        for (mid, members) in by {
            let is_online = online.contains(mid.as_str());
            let o = self.clone();
            tasks.spawn(async move {
                let r = mv1::CheckRoomMembersRequest { members: members.clone(), ..Default::default() };
                let res = if is_online {
                    match tokio::time::timeout(ROOM_CHECK_WAIT, async {
                        let t = o.on_machine(&mid).await?;
                        call!(t, admin, check_room_members, r)
                    })
                    .await
                    {
                        Ok(r) => r,
                        Err(_) => Err(Error::new(ErrorCode::DeadlineExceeded, "context deadline exceeded")),
                    }
                } else {
                    Err(crate::plain("not online"))
                };
                (members, res)
            });
        }
        let mut got: HashMap<String, mv1::RoomMemberCheck> = HashMap::new();
        while let Some(r) = tasks.join_next().await {
            let Ok((members, res)) = r else { continue };
            match res {
                Err(e) => {
                    let problem = if e.code == ErrorCode::Unimplemented {
                        mv1::RoomMemberProblem::ROOM_MEMBER_PROBLEM_MACHINE_OUTDATED
                    } else {
                        mv1::RoomMemberProblem::ROOM_MEMBER_PROBLEM_MACHINE_OFFLINE
                    };
                    for m in members {
                        let c = mv1::RoomMemberCheck {
                            bot_key: m.bot_key.clone(),
                            problem: problem.into(),
                            ..Default::default()
                        };
                        got.insert(m.bot_key, c);
                    }
                }
                Ok(res) => {
                    for c in res.members {
                        got.insert(c.bot_key.clone(), c);
                    }
                }
            }
        }
        let mut out = mv1::CheckRoomMembersResponse::default();
        for m in &req.members {
            // Go appends a nil for a member no answer named: proto has no
            // nil in a list, so it goes as an empty check.
            out.members.push(got.get(&m.bot_key).cloned().unwrap_or_default());
        }
        Ok(out)
    }

    /// `UpdateRoom`.
    pub async fn update_room(self: &Arc<Self>, req: &lv1::UpdateRoomRequest) -> Result<mv1::Room> {
        let t = self.on_machine(&req.machine_id).await?;
        call!(t, admin, update_room, req.room.as_option().cloned().unwrap_or_default())
    }

    /// `StopRoom`.
    pub async fn stop_room(self: &Arc<Self>, req: &lv1::RoomRef) -> Result<mv1::Room> {
        let t = self.on_machine(&req.machine_id).await?;
        call!(t, admin, stop_room, mv1::StopRoomRequest { room_id: req.room_id.clone(), ..Default::default() })
    }

    /// `MarkRoomSeen`: a shadow conversation is seen on every machine that
    /// keeps a copy of it.
    pub async fn mark_room_seen(self: &Arc<Self>, req: &lv1::RoomRef) -> Result<mv1::Room> {
        let mark = |mid: String| {
            let o = self.clone();
            let r = mv1::MarkRoomSeenRequest { room_id: req.room_id.clone(), ..Default::default() };
            async move {
                let t = o.on_machine(&mid).await?;
                call!(t, admin, mark_room_seen, r)
            }
        };
        let mut res = mark(req.machine_id.clone()).await;
        if req.room_id.starts_with("room_shadow_")
            && let Ok(machines) = self.room_machines().await
        {
            for m in machines {
                if m.machine_id == req.machine_id {
                    continue;
                }
                if let Ok(r) = mark(m.machine_id.clone()).await
                    && res.is_err()
                {
                    res = Ok(r);
                }
            }
        }
        res
    }

    /// `DeleteRoom`.
    pub async fn delete_room(self: &Arc<Self>, req: &lv1::RoomRef) -> Result<mv1::DeleteRoomResponse> {
        let t = self.on_machine(&req.machine_id).await?;
        call!(t, admin, delete_room, mv1::DeleteRoomRequest { room_id: req.room_id.clone(), ..Default::default() })
    }

    /// `DeleteRoomMessage` takes back the owner's message that reached
    /// nobody (工单 #233).
    pub async fn delete_room_message(
        self: &Arc<Self>,
        req: &lv1::RoomMessageRef,
    ) -> Result<mv1::DeleteRoomMessageResponse> {
        let r = mv1::DeleteRoomMessageRequest {
            room_id: req.room_id.clone(),
            message_id: req.message_id.clone(),
            ..Default::default()
        };
        let t = self.on_machine(&req.machine_id).await?;
        call!(t, admin, delete_room_message, r)
    }
}

/// `dshEntries`: a machine's DSH sessions as this device lists them.
pub(crate) fn dsh_entries(
    res: &mv1::ListDSHSessionsResponse,
    machine_id: &str,
    machine_name: &str,
    read_at: SystemTime,
) -> Vec<lv1::DSHSessionEntry> {
    res.sessions
        .iter()
        .map(|s| lv1::DSHSessionEntry {
            machine_id: machine_id.to_string(),
            machine_name: machine_name.to_string(),
            session: MessageField::some(s.clone()),
            read_at: MessageField::some(ts(read_at)),
            ..Default::default()
        })
        .collect()
}

pub(crate) fn dsh_send(req: &lv1::SendDSHMessageRequest) -> mv1::SendDSHMessageRequest {
    mv1::SendDSHMessageRequest {
        session_id: req.session_id.clone(),
        text: req.text.clone(),
        request_id: req.request_id.clone(),
        model: req.model.clone(),
        permission: req.permission.clone(),
        attachments: req.attachments.clone(),
        steer: req.steer,
        ..Default::default()
    }
}

pub(crate) fn dsh_queue_update(req: &lv1::UpdateDSHQueueRequest) -> mv1::UpdateDSHQueueRequest {
    mv1::UpdateDSHQueueRequest {
        session_id: req.session_id.clone(),
        item_id: req.item_id.clone(),
        action: req.action,
        text: req.text.clone(),
        ..Default::default()
    }
}

pub(crate) fn dsh_read(req: &lv1::ReadDSHSessionRequest) -> mv1::ReadDSHSessionRequest {
    mv1::ReadDSHSessionRequest {
        session_id: req.session_id.clone(),
        after_seq: req.after_seq,
        before_seq: req.before_seq,
        limit: req.limit,
        view: req.view,
        ..Default::default()
    }
}

/// `newestDirectRoom` is the direct room with a personal agent its host has
/// had news in last, as the machine's own OpenDirectRoom picks it (工单
/// #123: a bot has several conversations; the newest is the one it opens
/// on), archived ones left out (工单 #202), none when there is none. Rooms
/// come in no order.
pub(crate) fn newest_direct_room<'a>(rooms: &'a [mv1::Room], client_id: &str) -> Option<&'a mv1::Room> {
    let mut best: Option<&mv1::Room> = None;
    for r in rooms {
        if !r.direct || r.shadow || r.archived || r.members.len() != 1 || r.members[0].address != client_id {
            continue;
        }
        if best.is_none_or(|b| at(&r.updated_at) > at(&b.updated_at)) {
            best = Some(r);
        }
    }
    best
}

/// `mergeShadow` puts the copies of one shadow conversation together: each
/// message once, in the post office's order (ties by id), the newest limit
/// (0: all), with the latest copy's room.
pub(crate) fn merge_shadow(parts: Vec<mv1::ListRoomMessagesResponse>, limit: u32) -> mv1::ListRoomMessagesResponse {
    let mut out = mv1::ListRoomMessagesResponse::default();
    let mut seen = HashSet::new();
    for p in parts {
        if !out.room.is_set() || at(&p.room.updated_at) > at(&out.room.updated_at) {
            out.room = p.room;
        }
        for x in p.messages {
            if seen.insert(x.message_id.clone()) {
                out.messages.push(x);
            }
        }
    }
    out.messages.sort_by(|x, y| at(&x.at).cmp(&at(&y.at)).then_with(|| x.message_id.cmp(&y.message_id)));
    if limit > 0 && out.messages.len() > limit as usize {
        out.messages.drain(..out.messages.len() - limit as usize);
    }
    out
}

/// `oneShadowEach` keeps one entry of each shadow conversation, the latest:
/// it is on each machine that took its copies (工单 #164).
pub(crate) fn one_shadow_each(rooms: Vec<mv1::Room>) -> Vec<mv1::Room> {
    let mut kept: Vec<mv1::Room> = Vec::with_capacity(rooms.len());
    let mut place: HashMap<String, usize> = HashMap::new();
    for r in rooms {
        if r.shadow
            && let Some(&i) = place.get(&r.room_id)
        {
            if at(&r.updated_at) > at(&kept[i].updated_at) {
                kept[i] = r;
            }
            continue;
        }
        if r.shadow {
            place.insert(r.room_id.clone(), kept.len());
        }
        kept.push(r);
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at_min(m: i64) -> Timestamp {
        Timestamp { seconds: 1_800_000_000 + m * 60, ..Default::default() }
    }

    fn msg(id: &str, m: i64) -> mv1::RoomMessage {
        mv1::RoomMessage { message_id: id.into(), at: MessageField::some(at_min(m)), ..Default::default() }
    }

    fn shadow(id: &str, m: i64, last_line: &str) -> mv1::Room {
        mv1::Room {
            room_id: id.into(),
            shadow: true,
            updated_at: MessageField::some(at_min(m)),
            last_line: last_line.into(),
            ..Default::default()
        }
    }

    /// TestShadowCopiesAreOne (工单 #164): each of the owner's machines keeps
    /// its own copy of a shadow conversation; the owner's devices see one,
    /// put together by message id in the post office's order, so a machine
    /// that missed some shows nothing missing while another has it.
    #[test]
    fn shadow_copies_are_one() {
        let work = mv1::ListRoomMessagesResponse {
            room: MessageField::some(shadow("room_shadow_1", 3, "")),
            messages: vec![msg("a", 1), msg("c", 3)],
            ..Default::default()
        };
        let home = mv1::ListRoomMessagesResponse {
            room: MessageField::some(shadow("room_shadow_1", 4, "latest")),
            messages: vec![msg("a", 1), msg("b", 2), msg("d", 4)],
            ..Default::default()
        };
        let got = merge_shadow(vec![work.clone(), home.clone()], 0);
        let ids: Vec<&str> = got.messages.iter().map(|m| m.message_id.as_str()).collect();
        assert_eq!((ids.join(" ").as_str(), got.room.last_line.as_str()), ("a b c d", "latest"));
        let last = merge_shadow(vec![work, home], 2).messages;
        assert!(last.len() == 2 && last[0].message_id == "c", "limit: {last:?}");

        let rooms = one_shadow_each(vec![
            shadow("room_shadow_1", 3, ""),
            mv1::Room { room_id: "room_x".into(), updated_at: MessageField::some(at_min(1)), ..Default::default() },
            shadow("room_shadow_1", 4, "latest"),
        ]);
        assert!(rooms.len() == 2 && rooms[0].last_line == "latest" && rooms[1].room_id == "room_x", "rooms: {rooms:?}");
        assert!(is_shadow_room("room_shadow_1") && !is_shadow_room("room_x"));
    }

    fn direct(id: &str, host: &str, client: &str, ago_secs: i64, direct: bool, archived: bool) -> mv1::Room {
        mv1::Room {
            room_id: id.into(),
            host_machine_id: host.into(),
            direct,
            archived,
            updated_at: MessageField::some(Timestamp { seconds: 1_800_000_000 - ago_secs, ..Default::default() }),
            members: vec![mv1::RoomMember {
                bot_key: format!("c:{client}"),
                address: client.into(),
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    /// TestNewestDirectRoom (工单 #123): a bot has several direct
    /// conversations on its host, which lists them in no order; the one a
    /// bot's page opens on is the newest, every time.
    #[test]
    fn newest_direct_room() {
        let rooms = vec![
            direct("room_old", "", "c_muse", 3 * 3600, true, false),
            direct("room_new", "", "c_muse", 60, true, false),
            direct("room_mid", "", "c_muse", 3600, true, false),
            direct("room_group", "", "c_muse", 0, false, false),
            direct("room_other", "", "c_hermes", 0, true, false),
        ];
        // Whichever order the host gives them in.
        for i in 0..rooms.len() {
            let order: Vec<mv1::Room> = rooms[i..].iter().chain(&rooms[..i]).cloned().collect();
            let got = super::newest_direct_room(&order, "c_muse").map(|r| r.room_id.as_str());
            assert_eq!(got, Some("room_new"), "order {i}");
        }
        assert!(super::newest_direct_room(&rooms, "c_nobody").is_none());
    }

    /// TestNewestDirectRoomLeavesArchivedOut (工单 #202): an archived
    /// conversation is not the one a bot's page opens on, even with news
    /// last; the newest of the rest is, whichever machine hosts it.
    #[test]
    fn newest_direct_room_leaves_archived_out() {
        let rooms = vec![
            direct("room_here", "m_desk", "c_hermes", 3600, true, false),
            direct("room_put_away", "m_desk", "c_hermes", 0, true, true),
            direct("room_there", "m_home", "c_hermes", 60, true, false),
        ];
        assert_eq!(super::newest_direct_room(&rooms, "c_hermes").map(|r| r.room_id.as_str()), Some("room_there"));
        assert!(super::newest_direct_room(&rooms[1..2], "c_hermes").is_none());
    }
}
