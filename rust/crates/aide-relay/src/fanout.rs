//! What goes out to an owner's peers when something changes:
//!
//! the machines' update queues, waking WatchOwner, revocations applied and
//! fanned out, and the lists the owner's devices are shown.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use aide_identity::pb::{Grant, RevocationList, Signed};
use aide_proto::aide::relay::v1::__buffa::oneof::machine_update::Update as Kind;
use aide_proto::aide::relay::v1::{ClientEntry, MachineEntry, MachineGrants, MachineUpdate, Presence, Role};
use buffa::MessageField;
use buffa_types::google::protobuf::Timestamp;
use tokio::sync::Notify;

use crate::log;
use crate::server::{Live, Server, Tenant, grant_revoked, is_revoked};

/// How long after its last call an agent whose key a server holds is still
/// online (`ActiveWindow`).
pub const ACTIVE_WINDOW: Duration = Duration::from_secs(10 * 60);

/// What a machine's WatchUpdates stream has yet to send (`updates`): only the
/// newest of each kind, so a machine that reads slowly misses none, it skips
/// those a newer one replaced.
pub(crate) struct Updates {
    pending: Mutex<BTreeMap<u32, MachineUpdate>>,
    pub wake: Notify,
}

fn kind_number(k: &Kind) -> u32 {
    match k {
        Kind::RootChain(_) => 1,
        Kind::Revocations(_) => 2,
        Kind::MachineCert(_) => 3,
        Kind::PushTargets(_) => 4,
        Kind::Grants(_) => 5,
    }
}

impl Updates {
    pub fn new() -> Arc<Updates> {
        Arc::new(Updates { pending: Mutex::new(BTreeMap::new()), wake: Notify::new() })
    }

    /// Leaves u for the stream, in place of a waiting one of its kind.
    pub fn put(&self, u: Kind) {
        self.pending.lock().unwrap().insert(kind_number(&u), MachineUpdate { update: Some(u), ..Default::default() });
        self.wake.notify_one();
    }

    /// What waits, the root chain first (what follows is checked against it).
    pub fn take(&self) -> Vec<MachineUpdate> {
        std::mem::take(&mut *self.pending.lock().unwrap()).into_values().collect()
    }
}

/// Wakes t's WatchOwner streams (`wakeOwnerLocked`; t's live held).
pub(crate) fn wake_owner_locked(live: &Live) {
    for n in live.owner_watchers.values() {
        n.notify_one();
    }
}

/// Wakes t's WatchOwner streams when dropped (`defer s.wakeOwner(t)`).
pub(crate) struct WakeOwner<'a>(pub &'a Tenant);

impl Drop for WakeOwner<'_> {
    fn drop(&mut self) {
        wake_owner(self.0);
    }
}

pub(crate) fn wake_owner(t: &Tenant) {
    wake_owner_locked(&t.live.lock().unwrap());
}

/// `setOf`.
fn set_of(ids: &[String]) -> HashSet<&str> {
    ids.iter().map(String::as_str).collect()
}

/// `liveMachines`: scope without removed machines ("*" stays).
pub(crate) fn live_machines(scope: &[String], removed: &HashSet<&str>) -> Vec<String> {
    scope.iter().filter(|id| !removed.contains(id.as_str())).cloned().collect()
}

/// `MergeRevocations`: folds in into cur (union of ids, max of versions).
pub fn merge_revocations(cur: &mut RevocationList, r#in: &RevocationList) {
    fn add(dst: &mut Vec<String>, ids: &[String]) {
        let mut seen: HashSet<String> = dst.iter().cloned().collect();
        for id in ids {
            if seen.insert(id.clone()) {
                dst.push(id.clone());
            }
        }
    }
    add(&mut cur.revoked_grant_ids, &r#in.revoked_grant_ids);
    add(&mut cur.revoked_machine_ids, &r#in.revoked_machine_ids);
    add(&mut cur.revoked_device_keys, &r#in.revoked_device_keys);
    for (k, v) in &r#in.min_grant_versions {
        let e = cur.min_grant_versions.entry(k.clone()).or_insert(0);
        if *v > *e {
            *e = *v;
        }
    }
    if cur.owner_id.is_empty() {
        cur.owner_id = r#in.owner_id.clone();
    }
}

/// A timestamp field (inline or boxed, as the message keeps it).
pub(crate) fn timestamp<B>(t: SystemTime) -> MessageField<Timestamp, B>
where
    MessageField<Timestamp, B>: From<Timestamp>,
{
    Timestamp::from(t).into()
}

/// `recentlyActive`: an agent with no connection now that is online by its
/// last call (its key held by a server, its call within ACTIVE_WINDOW).
pub(crate) fn recently_active(live: &Live, client_id: &str, custodied: bool, now: SystemTime) -> bool {
    custodied
        && live
            .last_seen
            .get(client_id)
            .is_some_and(|seen| now.duration_since(*seen).map(|d| d < ACTIVE_WINDOW).unwrap_or(true))
}

/// The unrevoked of grants that cover machine_id.
fn covering(grants: &[(Grant, Signed)], rev: &RevocationList, machine_id: &str) -> MachineGrants {
    let covers = |g: &Grant| aide_identity::allows(&g.machine_ids, machine_id) && grant_revoked(rev, g).is_ok();
    MachineGrants {
        grants: grants.iter().filter(|(g, _)| covers(g)).map(|(_, sg)| sg.clone()).collect(),
        ..Default::default()
    }
}

impl Server {
    /// The owner's grants, decoded; those that do not decode are left out.
    pub(crate) fn grants(&self) -> Result<Vec<(Grant, Signed)>, String> {
        let grants = self.store.grants().map_err(|e| e.to_string())?;
        Ok(grants.into_iter().filter_map(|sg| aide_identity::unverified::<Grant>(&sg).ok().map(|g| (g, sg))).collect())
    }

    pub(crate) fn broadcast_machine_update(&self, t: &Tenant, u: Kind) {
        let live = t.live.lock().unwrap();
        for set in live.watchers.values() {
            for q in set.values() {
                q.put(u.clone());
            }
        }
    }

    /// Sends the owner's machines its devices' push registrations.
    pub(crate) fn broadcast_push_targets(&self, t: &Tenant) {
        let _g = t.send_mu.lock().unwrap();
        let targets = crate::push::push_targets_message(self, t);
        self.broadcast_machine_update(t, Kind::PushTargets(Box::new(targets)));
    }

    /// `applyRevocations`.
    pub(crate) fn apply_revocations(&self, t: &Arc<Tenant>, r#in: &RevocationList) -> Result<(), String> {
        let _rev = t.rev_mu.lock().unwrap();
        let _wake = WakeOwner(t);
        let mut r#in = r#in.clone();
        r#in.owner_id = t.owner_id.clone();
        let grants = self.grants()?;
        let mut cur = t.live.lock().unwrap().revocations.clone();
        // With what another process wrote to the store meanwhile (aide-relay
        // password, on the same relay.db), not over it (工单 #239 L-03).
        let stored = self.store.revocations().map_err(|e| e.to_string())?;
        merge_revocations(&mut cur, &stored);
        merge_revocations(&mut cur, &r#in);
        // An agent whose machines are all removed can reach nothing: revoke it
        // too.
        let stranded: Vec<String> = {
            let removed = set_of(&cur.revoked_machine_ids);
            grants
                .iter()
                .filter(|(g, _)| !g.machine_ids.is_empty() && live_machines(&g.machine_ids, &removed).is_empty())
                .map(|(g, _)| g.grant_id.clone())
                .collect()
        };
        merge_revocations(&mut cur, &RevocationList { revoked_grant_ids: stranded, ..Default::default() });
        self.store.set_revocations(&cur).map_err(|e| e.to_string())?;
        for id in &r#in.revoked_machine_ids {
            let _ = self.store.delete_machine_cert(id);
        }
        // Revoked agents leave the list; the revocation list still refuses them.
        let revoked = set_of(&cur.revoked_grant_ids);
        let mut gone = Vec::new();
        for (g, _) in &grants {
            if revoked.contains(g.grant_id.as_str()) {
                if let Err(e) = self.store.delete_grant(&g.grant_id) {
                    log::warn(
                        "forgetting a revoked grant",
                        &[("owner", t.owner_id.clone()), ("grant", g.grant_id.clone()), ("err", e.to_string())],
                    );
                }
                let _ = self.store.delete_login(&g.grant_id); // the record of its login, too (工单 #82)
                gone.push(g.client_id.clone());
            }
        }
        crate::messages::drop_inboxes(self, t, &gone, &r#in.revoked_machine_ids);
        let kick: Vec<_> = {
            let mut live = t.live.lock().unwrap();
            live.revocations = cur.clone();
            // Their names go with their certs, free for others (工单 #239 L-05).
            for id in &r#in.revoked_machine_ids {
                live.reported.remove(id);
            }
            live.peers.values().filter(|p| is_revoked(&cur, &p.subject).is_err()).cloned().collect()
        };
        for p in kick {
            log::info(
                "disconnecting revoked peer",
                &[("owner", t.owner_id.clone()), ("subject", p.subject.id.clone())],
            );
            p.sess.close();
        }
        self.broadcast_machine_update(t, Kind::Revocations(Box::new(cur)));
        if !r#in.revoked_device_keys.is_empty() {
            self.broadcast_push_targets(t);
        }
        self.push_grants(t);
        Ok(())
    }

    /// `machineEntries`: the owner's machines with presence, name and version.
    pub(crate) fn machine_entries(
        &self,
        t: &Tenant,
        filter: Option<&dyn Fn(&str) -> bool>,
        online_only: bool,
    ) -> Result<Vec<MachineEntry>, String> {
        let certs = self.store.machine_certs().map_err(|e| e.to_string())?;
        let live = t.live.lock().unwrap();
        let mut out = Vec::new();
        for (id, c) in certs {
            if filter.is_some_and(|f| !f(&id)) {
                continue;
            }
            let online = live.machines.contains_key(&id);
            if online_only && !online {
                continue;
            }
            let r = live.reported.get(&id);
            let mut e = MachineEntry {
                machine_cert: MessageField::some(c),
                online,
                name: r.map(|r| r.name.clone()).unwrap_or_default(),
                version: r.map(|r| r.version.clone()).unwrap_or_default(),
                ..Default::default()
            };
            if let Some(ls) = live.last_seen.get(&id) {
                e.last_seen = timestamp(*ls);
            }
            out.push(e);
        }
        Ok(out)
    }

    /// `custodied`: the owner's agents whose key a server holds.
    pub(crate) fn custodied(&self) -> HashSet<String> {
        self.grants()
            .map(|gs| gs.into_iter().filter(|(g, _)| !g.custodian.is_empty()).map(|(g, _)| g.client_id).collect())
            .unwrap_or_default()
    }

    /// `clientEntries`: the owner's agents that are not revoked.
    pub(crate) fn client_entries(&self, t: &Tenant) -> Result<Vec<ClientEntry>, String> {
        let grants = self.grants()?;
        let now = SystemTime::now();
        let (online, last, rev) = {
            let live = t.live.lock().unwrap();
            let online: HashSet<String> =
                live.peers.values().filter(|p| p.role == Role::ROLE_CLIENT).map(|p| p.subject.id.clone()).collect();
            let mut last = HashMap::new();
            for (g, _) in &grants {
                if let Some(at) = live.last_seen.get(&g.client_id)
                    && !online.contains(&g.client_id)
                {
                    last.insert(
                        g.client_id.clone(),
                        (*at, recently_active(&live, &g.client_id, !g.custodian.is_empty(), now)),
                    );
                }
            }
            (online, last, live.revocations.clone())
        };
        let removed = set_of(&rev.revoked_machine_ids);
        let cards = self.store.cards().unwrap_or_default();
        let regs = self.store.registrations().map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for (g, sg) in grants {
            if grant_revoked(&rev, &g).is_err() {
                continue;
            }
            let card = cards.get(&g.client_id);
            let mut e = ClientEntry {
                grant: MessageField::some(sg),
                online: online.contains(&g.client_id),
                machine_ids: live_machines(&g.machine_ids, &removed),
                card: card.map(|c| MessageField::some(c.card.clone())).unwrap_or_default(),
                card_device_cert: card.and_then(|c| c.device_cert.clone()).map(MessageField::some).unwrap_or_default(),
                mailable: Some(regs.contains_key(&g.client_id)),
                ..Default::default()
            };
            // Away: when it was last connected, or last called (工单 #94).
            if let Some((at, recent)) = last.get(&g.client_id) {
                e.last_seen = timestamp(*at);
                e.online = *recent;
                e.recent = *recent;
            }
            out.push(e);
        }
        Ok(out)
    }

    /// `machineGrants`: the unrevoked grants that cover machine_id; None when
    /// they can't be read.
    pub(crate) fn machine_grants(&self, t: &Tenant, machine_id: &str) -> Option<MachineGrants> {
        let grants = match self.grants() {
            Ok(g) => g,
            Err(e) => {
                log::warn(
                    "listing grants for a machine",
                    &[("owner", t.owner_id.clone()), ("machine", machine_id.into()), ("err", e)],
                );
                return None;
            }
        };
        Some(covering(&grants, &t.live.lock().unwrap().revocations, machine_id))
    }

    /// `pushGrants`: each connected machine gets the grants that cover it.
    pub(crate) fn push_grants(&self, t: &Tenant) {
        let _g = t.send_mu.lock().unwrap();
        let ids: Vec<String> = {
            let live = t.live.lock().unwrap();
            live.watchers.iter().filter(|(_, set)| !set.is_empty()).map(|(id, _)| id.clone()).collect()
        };
        if ids.is_empty() {
            return;
        }
        let grants = match self.grants() {
            Ok(g) => g,
            Err(e) => {
                return log::warn("listing grants for the machines", &[("owner", t.owner_id.clone()), ("err", e)]);
            }
        };
        let live = t.live.lock().unwrap();
        for id in ids {
            let g = covering(&grants, &live.revocations, &id);
            for q in live.watchers.get(&id).into_iter().flat_map(|s| s.values()) {
                q.put(Kind::Grants(Box::new(g.clone())));
            }
        }
    }

    /// `presence`: which of the owner's inboxes are connected now, and when
    /// the others were last.
    pub(crate) fn presence(&self, t: &Tenant) -> Vec<Presence> {
        let custodied = self.custodied();
        let now = SystemTime::now();
        let live = t.live.lock().unwrap();
        let online: HashSet<&str> = live
            .peers
            .values()
            .filter(|p| p.role == Role::ROLE_CLIENT || p.role == Role::ROLE_MACHINE)
            .map(|p| p.subject.id.as_str())
            .collect();
        let mut out: Vec<Presence> =
            online.iter().map(|id| Presence { inbox: id.to_string(), online: true, ..Default::default() }).collect();
        for (id, seen) in &live.last_seen {
            if !online.contains(id.as_str()) {
                let recent = recently_active(&live, id, custodied.contains(id), now);
                out.push(Presence {
                    inbox: id.clone(),
                    online: recent,
                    recent,
                    last_seen: timestamp(*seen),
                    ..Default::default()
                });
            }
        }
        out
    }

    /// `erased`: forgets an owner that erased everything. Its agents are cut
    /// off now; its devices and machines a moment later, to hear the answer.
    pub(crate) fn erased(self: &Arc<Self>, owner_id: &str) {
        let agents: Vec<_> = {
            let mut st = self.mu.lock().unwrap();
            if st.single == owner_id {
                st.single.clear();
            }
            st.tenants
                .get(owner_id)
                .map(|t| {
                    t.live.lock().unwrap().peers.values().filter(|p| p.role == Role::ROLE_CLIENT).cloned().collect()
                })
                .unwrap_or_default()
        };
        for p in agents {
            p.sess.close();
        }
        log::info("owner erased everything", &[("owner", owner_id.into())]);
        let (s, owner) = (self.clone(), owner_id.to_string());
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(500)).await;
            s.forget(&owner);
            if let Some(g) = s.gateway() {
                g.owner_gone(&owner).await;
            }
            if let Ok(code) = crate::account::setup_code(&s)
                && !code.is_empty()
            {
                eprint!(
                    "\n  This server is not set up any more: its owner erased everything.\n  Setup code: {code}\n\n"
                );
            }
        });
        let s = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(crate::store::ERASE_RETENTION + Duration::from_secs(1)).await;
            if let Err(e) = s.store.purge_erases(SystemTime::now()) {
                log::warn("purging erase orders", &[("err", e.to_string())]);
            }
        });
    }

    /// `forget`: drops an owner; its devices are disconnected.
    pub(crate) fn forget(&self, owner_id: &str) {
        let t = self.mu.lock().unwrap().tenants.remove(owner_id);
        let Some(t) = t else { return };
        let peers: Vec<_> = t.live.lock().unwrap().peers.values().cloned().collect();
        for p in &peers {
            p.sess.close();
        }
        log::info("owner forgotten", &[("owner", owner_id.into()), ("disconnected", peers.len().to_string())]);
    }
}
