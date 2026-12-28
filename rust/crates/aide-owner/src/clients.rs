//! `owner.go`'s agents (clients, 2817–3142, with `grantFromSpec` of
//! 1034–1068): what a grant spec makes of a grant and back, the agents
//! the relay lists whose grants this owner signed, and changing a grant
//! (its spec, its name and icon, its kind) or revoking it, which every
//! machine that answers is told at once, end to end.
//!
//! `ListClients` answers from the replica's last poll of the relay's list.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use aide_identity::Trust;
use aide_identity::pb::{Grant, RevocationList, TaskVisibility};
use aide_proto::aide::local::v1::{Client as LocalClient, GrantSpec, ListClientsResponse as KeptClients, MachineAck};
use aide_proto::aide::machine::v1::PushRevocationsRequest;
use aide_proto::aide::relay::v1::{ListClientsRequest, ListClientsResponse, PublishGrantRequest, RevokeRequest};
use buffa::{Message as _, MessageField};
use buffa_types::google::protobuf::Timestamp;
use connectrpc::ErrorCode;

use crate::login::Unsigned;
use crate::machines::ts;
use crate::owner::{K_LAST_CLIENTS, Owner};
use crate::relay::err_left;
use crate::replica::time_of;
use crate::{Error, Result};

/// `identity.NoExpiry`, as a timestamp.
fn no_expiry() -> Timestamp {
    Timestamp { seconds: aide_identity::NO_EXPIRY_UNIX, ..Default::default() }
}

/// `defaultSpec`: a spec's defaults: every machine, project and coding
/// agent, its own tasks, at most 90 days.
pub(crate) fn default_spec(spec: &GrantSpec) -> GrantSpec {
    let mut s = spec.clone();
    if s.machine_ids.is_empty() {
        s.machine_ids = vec!["*".into()];
    }
    if s.project_ids.is_empty() {
        s.project_ids = vec!["*".into()];
    }
    if s.agents.is_empty() {
        s.agents = vec!["*".into()];
    }
    if s.task_visibility.to_i32() == TaskVisibility::TASK_VISIBILITY_UNSPECIFIED as i32 {
        s.task_visibility = TaskVisibility::TASK_VISIBILITY_OWN.into();
    }
    if s.ttl_days > 90 {
        s.ttl_days = 90;
    }
    s
}

/// `grantFromSpec`: base with what spec says it may use, from a minute ago
/// for the spec's days; with none, until revoked (the owner's own agents).
pub(crate) fn grant_from_spec(base: &Grant, spec: &GrantSpec) -> Grant {
    let s = default_spec(spec);
    let mut g = base.clone();
    g.client_label = s.label;
    g.machine_ids = s.machine_ids;
    g.project_ids = s.project_ids;
    g.agents = s.agents;
    g.task_visibility = s.task_visibility;
    g.max_concurrent_sessions = s.max_concurrent_sessions;
    g.machine_exec = s.machine_exec;
    let now = SystemTime::now();
    g.not_before = MessageField::some(ts(now - Duration::from_secs(60)));
    g.expires_at = MessageField::some(ts(now + Duration::from_secs(u64::from(s.ttl_days) * 24 * 3600)));
    if s.ttl_days == 0 {
        // the owner's own agents keep working until revoked
        g.expires_at = MessageField::some(no_expiry());
    }
    g
}

/// `specFromGrant`: the spec a grant was made from (its days rounded).
pub(crate) fn spec_from_grant(g: &Grant) -> GrantSpec {
    let mut ttl = 0u32;
    if let (Some(exp), Some(nb)) = (g.expires_at.as_option(), g.not_before.as_option())
        && *exp != no_expiry()
    {
        let secs = |t: &Timestamp| t.seconds as f64 + f64::from(t.nanos) / 1e9;
        ttl = ((secs(exp) - secs(nb)) / 3600.0 / 24.0 + 0.5) as u32;
    }
    GrantSpec {
        label: g.client_label.clone(),
        machine_ids: g.machine_ids.clone(),
        project_ids: g.project_ids.clone(),
        agents: g.agents.clone(),
        task_visibility: g.task_visibility,
        ttl_days: ttl,
        max_concurrent_sessions: g.max_concurrent_sessions,
        machine_exec: g.machine_exec,
        ..Default::default()
    }
}

/// `clientsFrom`: the agents the relay listed whose grants owner_id
/// signed; those revoked here are marked revoked, as the relay's own: it
/// can keep listing a grant it was never told of the end of (a revocation
/// that reached the machines but not it), and such a one showed beside
/// the grant that replaced it, "Her on <machine>" twice.
pub(crate) fn clients_from(
    res: &ListClientsResponse,
    owner_id: &str,
    trust: Option<&Trust>,
    revoked: &HashSet<String>,
) -> Vec<LocalClient> {
    let Some(trust) = trust else {
        return Vec::new();
    };
    let now = SystemTime::now();
    let mut by_grant: HashMap<String, LocalClient> = HashMap::new();
    for c in &res.clients {
        let Ok((g, _)) = trust.verify_grant_crypto(&c.grant.as_option().cloned().unwrap_or_default()) else {
            continue;
        };
        if g.owner_id != owner_id {
            continue;
        }
        // Expired grants still show up so they can be renewed, provided
        // their cryptographic signature and client binding verified.
        let expired = g.expires_at.as_option().is_some_and(|t| now > time_of(t))
            || g.not_before.as_option().is_some_and(|t| now < time_of(t));
        let mut a = LocalClient {
            client_id: g.client_id.clone(),
            grant_id: g.grant_id.clone(),
            label: g.client_label.clone(),
            fingerprint: aide_identity::short_fingerprint(&g.client_public_key),
            spec: MessageField::some(spec_from_grant(&g)),
            grant_version: g.version,
            expires_at: g.expires_at.clone(),
            online: c.online && !expired,
            recent: c.recent && !expired,
            last_seen: c.last_seen.clone(),
            revoked: c.revoked || revoked.contains(&g.grant_id),
            custodian: g.custodian.clone(),
            icon: g.client_icon.clone(),
            image: g.client_image.clone(),
            her_machine_id: g.her_machine_id.clone(),
            category: g.client_category.clone(),
            category_machine_id: g.client_category_machine_id.clone(),
            mailable: c.mailable,
            ..Default::default()
        };
        if !c.machine_ids.is_empty()
            && let Some(spec) = a.spec.as_option_mut()
        {
            // without removed machines; an update signs them away
            spec.machine_ids = c.machine_ids.clone();
        }
        let newer = by_grant.get(&g.grant_id).is_none_or(|prev| prev.grant_version < a.grant_version);
        if newer {
            by_grant.insert(g.grant_id.clone(), a);
        }
    }
    let mut out: Vec<LocalClient> = by_grant.into_values().collect();
    out.sort_by(|a, b| a.label.cmp(&b.label));
    out
}

impl Owner {
    /// `ListClients` lists the owner's agents, as the replica last polled
    /// them. A screen shows them as last listed while the relay is away
    /// (工单 #239 O-04).
    pub async fn list_clients(self: &Arc<Self>) -> Result<Vec<LocalClient>> {
        let s = self.rep_use().await?;
        let (mut list, err) = {
            let st = self.rep.mu.lock().unwrap();
            match st.data(&s) {
                Some(d) => crate::replica::listed(&d.clients),
                None => (Vec::new(), None),
            }
        };
        if let Some(e) = err {
            if !crate::replica::held() {
                return Err(e);
            }
            if list.is_empty() {
                list = self.kept_clients();
            }
        }
        Ok(list)
    }

    /// `listClients` asks the relay for the owner's agents.
    pub(crate) async fn relay_clients(self: &Arc<Self>) -> Result<Vec<LocalClient>> {
        let (ctl, _) = self.control().await?;
        let res = ctl.list_clients(ListClientsRequest::default()).await?.into_owned();
        Ok(self.keep_clients(self.clients_from(&res)))
    }

    /// `keepClients` keeps the agents the relay listed, for when it cannot
    /// be reached (last_clients).
    pub(crate) fn keep_clients(&self, list: Vec<LocalClient>) -> Vec<LocalClient> {
        let mut s = self.state.lock().unwrap();
        if list != s.last_clients {
            let kept = KeptClients { clients: list.clone(), ..Default::default() };
            let _ = self.st.set(K_LAST_CLIENTS, &kept.encode_to_vec());
            s.last_clients = list.clone();
        }
        list
    }

    /// `keptClients` is the agents as the relay last listed them.
    pub(crate) fn kept_clients(&self) -> Vec<LocalClient> {
        self.state.lock().unwrap().last_clients.clone()
    }

    /// `clientsFrom`, with this device's owner and trust (as one, as Leave
    /// changes them, 工单 #239).
    pub(crate) fn clients_from(&self, res: &ListClientsResponse) -> Vec<LocalClient> {
        let (owner_id, trust) = {
            let s = self.state.lock().unwrap();
            (s.owner_id.clone(), s.trust.clone())
        };
        clients_from(res, &owner_id, trust.as_deref(), &self.revoked_here())
    }

    /// `revokedHere` are the grants this device knows are revoked: those it
    /// revoked, and those the owner's revocations its own machine applied
    /// name.
    pub(crate) fn revoked_here(&self) -> HashSet<String> {
        let mut out = HashSet::new();
        if let Ok(rows) = self.st.grants() {
            for r in rows {
                if r.revoked {
                    out.insert(r.grant.grant_id);
                }
            }
        }
        if let Some(l) = self.local() {
            out.extend(l.revoked_grants());
        }
        out
    }

    /// `latestGrant`: the newest version of a grant the relay lists.
    pub(crate) async fn latest_grant(self: &Arc<Self>, grant_id: &str) -> Result<Grant> {
        let (ctl, _) = self.control().await?;
        let res = ctl.list_clients(ListClientsRequest::default()).await?.into_owned();
        let (trust, owner_id) = {
            let s = self.state.lock().unwrap();
            (s.trust.clone(), s.owner_id.clone())
        };
        let Some(trust) = trust else {
            return Err(Error::new(ErrorCode::FailedPrecondition, "owner trust is not initialized"));
        };
        let mut best: Option<Grant> = None;
        for c in &res.clients {
            let Ok((g, _)) = trust.verify_grant_crypto(&c.grant.as_option().cloned().unwrap_or_default()) else {
                continue;
            };
            if g.owner_id != owner_id || g.grant_id != grant_id {
                continue;
            }
            if best.as_ref().is_none_or(|b| g.version > b.version) {
                best = Some(g);
            }
        }
        best.ok_or_else(|| Error::new(ErrorCode::NotFound, format!("no agent with grant {grant_id}")))
    }

    /// `UpdateClient` re-issues the grant with a new spec. Older versions
    /// are invalidated immediately (they may have been more permissive).
    pub async fn update_client(self: &Arc<Self>, grant_id: &str, spec: &GrantSpec) -> Result<(u64, Vec<MachineAck>)> {
        let cur = self.latest_grant(grant_id).await?;
        if !cur.her_machine_id.is_empty() {
            // docs/her-mesh.md §3.2: it has no scope and no expiry to change.
            return Err(aide_peer::reason::new(
                ErrorCode::FailedPrecondition,
                "her_access_whole",
                "Her's access is whole and doesn't expire: turn Her off to end it",
                &[],
            ));
        }
        self.publish_grant(grant_from_spec(&cur, spec), cur.version).await
    }

    /// `RenameClient` gives an agent another name: its grant, signed again
    /// with the label alone changed (what it may use, and until when,
    /// stay); and, when icon is given, another icon (a picture with
    /// "image").
    pub async fn rename_client(
        self: &Arc<Self>,
        grant_id: &str,
        label: &str,
        icon: Option<&str>,
        img: &[u8],
    ) -> Result<u64> {
        let label = crate::localcli::clean_label(label);
        if label.is_empty() || label.len() > 64 {
            return Err(aide_peer::reason::new(
                ErrorCode::InvalidArgument,
                "name_length",
                "a name is 1 to 64 bytes",
                &[],
            ));
        }
        let mut picture = Vec::new();
        if let Some(icon) = icon {
            if !crate::is_grant_icon(icon) {
                return Err(Error::new(
                    ErrorCode::InvalidArgument,
                    format!("unknown icon {}", aide_base::goquote::quote(icon)),
                ));
            }
            if icon == "image" {
                if img.is_empty() {
                    return Err(aide_peer::reason::new(
                        ErrorCode::InvalidArgument,
                        "icon_needs_picture",
                        "the icon \"image\" needs a picture",
                        &[],
                    ));
                }
                picture = crate::grant_image(img)?;
            }
        }
        let cur = self.latest_grant(grant_id).await?;
        let mut g = cur.clone();
        g.client_label = label;
        if let Some(icon) = icon {
            g.client_icon = icon.to_string();
            g.client_image = picture;
        }
        Ok(self.publish_grant(g, cur.version).await?.0)
    }

    /// `SetClientCategory` sets the kind of agent a grant's client is
    /// (工单 #52): "personal", "local" (on machine_id, or none said), or ""
    /// for its name to tell. A label, as the icon: a new version of the
    /// grant, granting nothing new, kept with the grant so every device and
    /// the roster read the same.
    pub async fn set_client_category(
        self: &Arc<Self>,
        grant_id: &str,
        category: &str,
        machine_id: &str,
    ) -> Result<u64> {
        let machine_id = match category {
            "" | "personal" => "",
            "local" => machine_id,
            _ => {
                return Err(Error::new(
                    ErrorCode::InvalidArgument,
                    format!("unknown kind {}: personal, local or none", aide_base::goquote::quote(category)),
                ));
            }
        };
        let cur = self.latest_grant(grant_id).await?;
        if cur.client_category == category && cur.client_category_machine_id == machine_id {
            return Ok(cur.version);
        }
        let mut g = cur.clone();
        g.client_category = category.to_string();
        g.client_category_machine_id = machine_id.to_string();
        Ok(self.publish_grant(g, cur.version).await?.0)
    }

    /// `publishGrant` signs g as the version after cur and publishes it;
    /// machines then take no older one.
    pub(crate) async fn publish_grant(self: &Arc<Self>, mut g: Grant, cur: u64) -> Result<(u64, Vec<MachineAck>)> {
        let grant_id = g.grant_id.clone();
        g.version = cur + 1;
        let signed = self.sign_root(&[Unsigned::of(&g)]).await?;
        let (ctl, _) = self.control().await?;
        ctl.publish_grant(PublishGrantRequest { grant: MessageField::some(signed[0].clone()), ..Default::default() })
            .await?;
        let _ = self.st.put_grant(&signed[0], false);
        let o = self.clone();
        tokio::spawn(async move { o.refresh_cards().await });
        let owner_id = self.state.lock().unwrap().owner_id.clone();
        let r = RevocationList {
            owner_id,
            min_grant_versions: [(grant_id, g.version)].into_iter().collect(),
            ..Default::default()
        };
        let acks = self.revoke(&r).await?;
        Ok((g.version, acks))
    }

    /// `RevokeClient`: the grant revoked, every machine that answers told.
    pub async fn revoke_client(self: &Arc<Self>, grant_id: &str) -> Result<Vec<MachineAck>> {
        // under the lock, as Leave changes it (工单 #239)
        let owner_id = self.state.lock().unwrap().owner_id.clone();
        let r = RevocationList { owner_id, revoked_grant_ids: vec![grant_id.to_string()], ..Default::default() };
        let acks = self.revoke(&r).await?;
        let _ = self.st.set_revoked(grant_id);
        Ok(acks)
    }

    /// `revoke` tells the relay (which disconnects affected peers at once)
    /// and then pushes the list to every online machine end to end, so a
    /// relay that swallows revocations is noticed.
    pub(crate) async fn revoke(self: &Arc<Self>, r: &RevocationList) -> Result<Vec<MachineAck>> {
        let (ctl, _) = self.control().await?;
        // None once it left meanwhile (工单 #239 O-L05).
        let Some(trust) = self.state.lock().unwrap().trust.clone() else {
            return Err(err_left());
        };
        ctl.revoke(RevokeRequest { revocations: MessageField::some(r.clone()), ..Default::default() }).await?;
        let machines = self.machines().await?;
        let mut on = Vec::new();
        let mut acks = Vec::new();
        for n in machines {
            if n.online || n.local {
                on.push(n);
            } else {
                acks.push(MachineAck {
                    machine_id: n.machine_id,
                    machine_name: n.machine_name,
                    error: "offline; it will apply the change when it reconnects".into(),
                    ..Default::default()
                });
            }
        }
        let applied = Arc::new(Mutex::new(Vec::new()));
        let chain = trust.root_chain();
        let (a1, a2) = (applied.clone(), applied.clone());
        let (r1, r2, c1, c2) = (r.clone(), r.clone(), chain.clone(), chain);
        let (bad, err) = self
            .fan_out(
                &on,
                move |l, meta| {
                    let res = l.push_revocations(&r1, c1.as_ref());
                    if res.is_ok() {
                        a1.lock().unwrap().push(ok_ack(&meta));
                    }
                    std::future::ready(res)
                },
                move |n, meta| {
                    let req = PushRevocationsRequest {
                        revocations: MessageField::some(r2.clone()),
                        root_chain: c2.clone().map(MessageField::some).unwrap_or_default(),
                        ..Default::default()
                    };
                    let a = a2.clone();
                    async move {
                        n.admin().push_revocations(req).await?;
                        a.lock().unwrap().push(ok_ack(&meta));
                        Ok(())
                    }
                },
            )
            .await;
        acks.append(&mut applied.lock().unwrap());
        for b in bad {
            acks.push(MachineAck {
                machine_id: b.machine_id,
                machine_name: b.machine_name,
                error: b.error,
                ..Default::default()
            });
        }
        match err {
            Some(e) => Err(e),
            None => Ok(acks),
        }
    }
}

/// A machine that applied a change.
fn ok_ack(meta: &aide_proto::aide::local::v1::Machine) -> MachineAck {
    MachineAck {
        machine_id: meta.machine_id.clone(),
        machine_name: meta.machine_name.clone(),
        ok: true,
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aide_identity::pb::{RootCert, RootChain, RootKey};
    use aide_identity::{Signer, SoftwareKey};

    fn left(t: &Timestamp) -> Duration {
        time_of(t).duration_since(SystemTime::now()).unwrap_or_default()
    }

    /// TestGrantLifetime: a grant issued without a lifetime doesn't
    /// expire; one with a lifetime still does, at most 90 days on; and an
    /// existing grant is made long-lived by updating it with no lifetime,
    /// keeping what it may use.
    #[test]
    fn grant_lifetime() {
        let base = Grant {
            owner_id: "o_x".into(),
            grant_id: "g_1".into(),
            version: 1,
            client_id: "c_1".into(),
            ..Default::default()
        };
        let g = grant_from_spec(&base, &GrantSpec { label: "bot".into(), ..Default::default() });
        assert_eq!(*g.expires_at, no_expiry(), "issued without a lifetime: expires, want never");
        assert_eq!(spec_from_grant(&g).ttl_days, 0, "a long-lived grant's spec");
        assert_eq!(
            (g.machine_ids.clone(), g.project_ids.clone(), g.agents.clone()),
            (vec!["*".to_string()], vec!["*".to_string()], vec!["*".to_string()])
        );
        assert_eq!(g.task_visibility.to_i32(), TaskVisibility::TASK_VISIBILITY_OWN as i32);

        let dated = grant_from_spec(
            &base,
            &GrantSpec { label: "bot".into(), project_ids: vec!["app".into()], ttl_days: 120, ..Default::default() },
        );
        let l = left(&dated.expires_at);
        assert!(l >= Duration::from_secs(89 * 86400) && l <= Duration::from_secs(90 * 86400), "120 days asked: {l:?}");
        assert_eq!(spec_from_grant(&dated).ttl_days, 90, "a dated grant's spec");

        let mut spec = spec_from_grant(&dated);
        spec.ttl_days = 0;
        let long = grant_from_spec(&dated, &spec);
        assert_eq!(*long.expires_at, no_expiry());
        assert_eq!((long.project_ids[0].as_str(), long.client_label.as_str()), ("app", "bot"));
    }

    /// TestLongLivedGrantVerifies: a long-lived grant is never refused for
    /// its age; one that ran out is.
    #[test]
    fn long_lived_grant_verifies() {
        let root = SoftwareKey::generate();
        let root_spki = aide_identity::marshal_public_key(&root.public());
        let owner_id = aide_identity::owner_id(&root_spki);
        let rc = aide_identity::sign(
            &RootCert {
                owner_id: owner_id.clone(),
                version: 1,
                issued_at: MessageField::some(crate::login::now_ts()),
                root_keys: vec![RootKey { public_key: root_spki, ..Default::default() }],
                ..Default::default()
            },
            &root,
        )
        .unwrap();
        let tr = Trust::new(owner_id.clone());
        tr.accept_root_chain(&RootChain { certs: vec![rc], ..Default::default() }).unwrap();
        let client = SoftwareKey::generate();
        let spki = aide_identity::marshal_public_key(&client.public());
        let base = Grant {
            owner_id: owner_id.clone(),
            grant_id: "g_1".into(),
            version: 1,
            client_id: aide_identity::client_id(&spki),
            client_public_key: spki,
            ..Default::default()
        };
        let long = aide_identity::sign(
            &grant_from_spec(&base, &GrantSpec { label: "bot".into(), ..Default::default() }),
            &root,
        )
        .unwrap();
        let year = Duration::from_secs(365 * 86400);
        for at in [SystemTime::now(), SystemTime::now() + year, SystemTime::now() + 50 * year] {
            tr.verify_grant(&long, at).unwrap_or_else(|e| panic!("long-lived grant at {at:?}: {e}"));
        }
        let dated = aide_identity::sign(
            &grant_from_spec(&base, &GrantSpec { label: "bot".into(), ttl_days: 7, ..Default::default() }),
            &root,
        )
        .unwrap();
        assert!(
            tr.verify_grant(&dated, SystemTime::now() + Duration::from_secs(8 * 86400)).is_err(),
            "a 7-day grant verified 8 days on"
        );

        // Listed: the owner's, newest version kept, revoked here marked so;
        // another owner's left out.
        use aide_proto::aide::relay::v1::ClientEntry;
        let mut v2 = grant_from_spec(&base, &GrantSpec { label: "bot v2".into(), ..Default::default() });
        v2.version = 2;
        let other = Grant { owner_id: "o_other".into(), grant_id: "g_2".into(), ..base.clone() };
        let entry = |g: &Grant| ClientEntry {
            grant: MessageField::some(aide_identity::sign(g, &root).unwrap()),
            online: true,
            ..Default::default()
        };
        let res = ListClientsResponse {
            clients: vec![entry(&base), entry(&v2), entry(&other), ClientEntry::default()],
            ..Default::default()
        };
        let got = clients_from(&res, &owner_id, Some(&tr), &HashSet::new());
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(
            (got[0].label.as_str(), got[0].grant_version, got[0].online, got[0].revoked),
            ("bot v2", 2, true, false)
        );
        let got = clients_from(&res, &owner_id, Some(&tr), &["g_1".to_string()].into_iter().collect());
        assert!(got[0].revoked);
        assert!(clients_from(&res, &owner_id, None, &HashSet::new()).is_empty());
    }

    fn signed_grant(g: &Grant, key: &SoftwareKey) -> aide_identity::pb::Signed {
        aide_identity::sign(g, key).unwrap()
    }

    fn ts(t: SystemTime) -> buffa_types::google::protobuf::Timestamp {
        let d = t.duration_since(std::time::UNIX_EPOCH).unwrap();
        buffa_types::google::protobuf::Timestamp {
            seconds: d.as_secs() as i64,
            nanos: d.subsec_nanos() as i32,
            ..Default::default()
        }
    }

    /// Go's TestClientsFromRejectsForgedGrantKeepsVerifiedExpired
    /// (audit_regression_test.go): a grant signed by a key the root chain
    /// does not list is dropped, even at a higher version; an expired one
    /// that verifies is kept, offline.
    #[test]
    fn clients_from_rejects_forged_grant_keeps_verified_expired() {
        use aide_identity::pb::{RootCert, RootChain, RootKey};
        let root = SoftwareKey::generate();
        let attacker = SoftwareKey::generate();
        let root_spki = aide_identity::marshal_public_key(&root.public());
        let owner_id = aide_identity::owner_id(&root_spki);
        let rc = aide_identity::sign(
            &RootCert {
                owner_id: owner_id.clone(),
                version: 1,
                issued_at: MessageField::some(crate::login::now_ts()),
                root_keys: vec![RootKey { public_key: root_spki.clone(), ..Default::default() }],
                ..Default::default()
            },
            &root,
        )
        .unwrap();
        let trust = Trust::new(owner_id.clone());
        trust.accept_root_chain(&RootChain { certs: vec![rc], ..Default::default() }).unwrap();

        let legit = SoftwareKey::generate();
        let evil = SoftwareKey::generate();
        let pub_legit = aide_identity::marshal_public_key(&legit.public());
        let pub_evil = aide_identity::marshal_public_key(&evil.public());
        let now = SystemTime::now();
        let expired = Grant {
            grant_id: "g_1".into(),
            version: 1,
            owner_id: owner_id.clone(),
            client_id: aide_identity::client_id(&pub_legit),
            client_public_key: pub_legit.clone(),
            client_label: "Legit".into(),
            expires_at: MessageField::some(ts(now - Duration::from_secs(3600))),
            ..Default::default()
        };
        // Forged higher-version grant with attacker key signed by an
        // untrusted key.
        let forged = Grant {
            grant_id: "g_1".into(),
            version: 99,
            owner_id: owner_id.clone(),
            client_id: aide_identity::client_id(&pub_evil),
            client_public_key: pub_evil,
            client_label: "Evil".into(),
            machine_ids: vec!["*".into()],
            machine_exec: true,
            expires_at: MessageField::some(ts(now + Duration::from_secs(3600))),
            ..Default::default()
        };
        use aide_proto::aide::relay::v1::ClientEntry;
        let res = ListClientsResponse {
            clients: vec![
                ClientEntry {
                    grant: MessageField::some(signed_grant(&expired, &root)),
                    online: true,
                    ..Default::default()
                },
                ClientEntry {
                    grant: MessageField::some(signed_grant(&forged, &attacker)),
                    online: true,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let got = clients_from(&res, &owner_id, Some(&trust), &Default::default());
        assert_eq!(got.len(), 1, "clients_from returned {} clients, want 1", got.len());
        assert!(
            got[0].client_id == expired.client_id && got[0].grant_version == 1 && !got[0].online,
            "clients_from accepted forged grant or failed expiry check: {:?}",
            got[0].client_id
        );
    }
}
