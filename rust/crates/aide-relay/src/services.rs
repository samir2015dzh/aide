//! `services.go`: info and erase acks (anybody), the machines' and agents'
//! control, and the owner's lists and publishing.

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use aide_identity::pb::{EraseAck, OwnerDeviceCert, RevocationList};
use aide_proto::aide::relay::v1::__buffa::oneof::machine_update::Update as Kind;
use aide_proto::aide::relay::v1::*;
use buffa::MessageField;
use connectrpc::{ConnectError, ErrorCode, ServiceStream};

use crate::fanout::{Updates, WakeOwner};
use crate::log;
use crate::rpc::{Call, errf, unknown};
use crate::server::{Server, is_revoked};

/// `transport.ProtocolVersion`.
pub const PROTOCOL_VERSION: u32 = 1;

// ---------------------------------------------------------------------------
// Public: info, erase acks (setting up and logging in: account.rs).

pub(crate) async fn get_info(s: &Arc<Server>, _c: &Call, req: GetInfoRequest) -> Result<GetInfoResponse, ConnectError> {
    let mut resp =
        GetInfoResponse { relay_id: s.relay_id().into(), protocol_version: PROTOCOL_VERSION, ..Default::default() };
    let owner = s.single_owner();
    if !owner.is_empty() {
        resp.owner_id = owner.clone();
        resp.claimed = true;
        if let Ok(Some(t)) = s.load_tenant(&owner) {
            resp.root_chain = t.trust.root_chain().map(MessageField::some).unwrap_or_default();
        }
    }
    // An owner that erased everything: its order, for its devices to verify
    // against the chain it was signed under (docs/erase-everything.md).
    if !req.owner_id.is_empty()
        && req.owner_id != resp.owner_id
        && let Some((order, chain, acks)) = s.erase_order(&req.owner_id)
    {
        resp.erase_order = MessageField::some(order);
        resp.root_chain = MessageField::some(chain);
        resp.erase_acks = acks;
    }
    Ok(resp)
}

pub(crate) async fn ack_erase(
    s: &Arc<Server>,
    _c: &Call,
    req: AckEraseRequest,
) -> Result<AckEraseResponse, ConnectError> {
    let signed = req.ack.as_option().cloned().unwrap_or_default();
    // A trusted device's ack is verified against the chain its owner's order
    // was signed under.
    let mut trust = None;
    if let Ok(a) = aide_identity::unverified::<EraseAck>(&signed)
        && let Some(dc) = a.device_cert.as_option()
        && let Ok(dc) = aide_identity::unverified::<OwnerDeviceCert>(dc)
        && let Some((_, chain, _)) = s.erase_order(&dc.owner_id)
    {
        let t = aide_identity::Trust::new(dc.owner_id.clone());
        let _ = t.accept_root_chain(&chain);
        trust = Some(t);
    }
    let ack = aide_identity::verify_erase_ack(&signed, trust.as_ref())
        .map_err(|e| errf(ErrorCode::InvalidArgument, e.to_string()))?;
    s.store.ack_erase(&ack.erase_id, &ack.subject, SystemTime::now()).map_err(unknown)?;
    Ok(AckEraseResponse::default())
}

// ---------------------------------------------------------------------------
// Machines.

pub(crate) async fn machine_report_status(
    s: &Arc<Server>,
    c: &Call,
    req: ReportStatusRequest,
) -> Result<ReportStatusResponse, ConnectError> {
    let p = c.peer();
    let renamed = {
        let mut live = p.t.live.lock().unwrap();
        // A removed machine's report, taken before its connection is closed,
        // does not take back the name its removal freed (工单 #239, as L-05).
        is_revoked(&live.revocations, &p.subject).map_err(|e| errf(ErrorCode::PermissionDenied, e))?;
        let renamed = live.reported.get(&p.subject.id).map(|r| r.name.as_str()).unwrap_or("") != req.name;
        live.reported.insert(
            p.subject.id.clone(),
            ReportStatusRequest { name: req.name.clone(), version: req.version.clone(), ..Default::default() },
        );
        crate::fanout::wake_owner_locked(&live);
        renamed
    };
    if renamed && let Err(e) = s.store.put_machine_name(&p.subject.id, &req.name) {
        log::warn(
            "keeping a machine's name",
            &[("owner", p.t.owner_id.clone()), ("machine", p.subject.id.clone()), ("err", e.to_string())],
        );
    }
    Ok(ReportStatusResponse::default())
}

pub(crate) async fn machine_leave(
    s: &Arc<Server>,
    c: &Call,
    _req: LeaveRequest,
) -> Result<LeaveResponse, ConnectError> {
    let p = c.peer();
    log::info("machine leaves its owner", &[("owner", p.t.owner_id.clone()), ("machine", p.subject.id.clone())]);
    let r = RevocationList {
        owner_id: p.t.owner_id.clone(),
        revoked_machine_ids: vec![p.subject.id.clone()],
        ..Default::default()
    };
    s.apply_revocations(&p.t, &r).map_err(unknown)?;
    Ok(LeaveResponse::default())
}

/// Takes a machine's watcher out of its tenant when the stream ends.
struct Unwatch {
    t: Arc<crate::server::Tenant>,
    machine: String,
    id: u64,
}

impl Drop for Unwatch {
    fn drop(&mut self) {
        let mut live = self.t.live.lock().unwrap();
        if let Some(set) = live.watchers.get_mut(&self.machine) {
            set.remove(&self.id);
            if set.is_empty() {
                live.watchers.remove(&self.machine); // not kept per subject for good (work order #40)
            }
        }
    }
}

pub(crate) async fn machine_watch_updates(
    s: &Arc<Server>,
    c: &Call,
    _req: WatchUpdatesRequest,
) -> Result<ServiceStream<MachineUpdate>, ConnectError> {
    let p = c.peer().clone();
    let t = p.t.clone();
    let q = Updates::new();
    let id = s.next_watch.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let rev = {
        let mut live = t.live.lock().unwrap();
        live.watchers.entry(p.subject.id.clone()).or_default().insert(id, q.clone());
        live.revocations.clone()
    };
    let unwatch = Unwatch { t: t.clone(), machine: p.subject.id.clone(), id };
    let mut first =
        vec![Kind::RootChain(Box::new(t.trust.root_chain().unwrap_or_default())), Kind::Revocations(Box::new(rev))];
    if let Ok(Some(cert)) = s.store.machine_cert(&p.subject.id) {
        first.push(Kind::MachineCert(Box::new(cert)));
    }
    first.push(Kind::PushTargets(Box::new(crate::push::push_targets_message(s, &t))));
    if let Some(g) = s.machine_grants(&t, &p.subject.id) {
        first.push(Kind::Grants(Box::new(g)));
    }
    let first: Vec<_> = first.into_iter().map(|u| MachineUpdate { update: Some(u), ..Default::default() }).collect();
    let closed = p.sess.clone();
    let stream = futures_util::stream::unfold(
        (std::collections::VecDeque::from(first), q, closed, unwatch),
        |(mut out, q, closed, unwatch)| async move {
            loop {
                if let Some(u) = out.pop_front() {
                    return Some((Ok(u), (out, q, closed, unwatch)));
                }
                tokio::select! {
                    _ = closed.closed() => return None,
                    _ = q.wake.notified() => out.extend(q.take()),
                }
            }
        },
    );
    Ok(Box::pin(stream))
}

/// The remote desktop's calls, which the protocol keeps.
fn remote_desktop() -> ConnectError {
    errf(ErrorCode::Unimplemented, "remote desktop was removed")
}

pub(crate) async fn machine_get_screen_servers(
    _s: &Arc<Server>,
    _c: &Call,
    _req: GetScreenServersRequest,
) -> Result<GetScreenServersResponse, ConnectError> {
    Err(remote_desktop())
}

// ---------------------------------------------------------------------------
// Agents.

pub(crate) async fn client_who_am_i(
    _s: &Arc<Server>,
    c: &Call,
    _req: WhoAmIRequest,
) -> Result<WhoAmIResponse, ConnectError> {
    let p = c.peer();
    Ok(WhoAmIResponse {
        subject_id: p.subject.id.clone(),
        role: p.role.into(),
        owner_id: p.t.owner_id.clone(),
        ..Default::default()
    })
}

pub(crate) async fn client_list_machines(
    s: &Arc<Server>,
    c: &Call,
    req: ListMachinesRequest,
) -> Result<ListMachinesResponse, ConnectError> {
    let p = c.peer();
    let scope = p.subject.grant.as_ref().map(|g| g.machine_ids.clone()).unwrap_or_default();
    let allowed = move |id: &str| aide_identity::allows(&scope, id);
    let machines = s.machine_entries(&p.t, Some(&allowed), req.online_only).map_err(unknown)?;
    Ok(ListMachinesResponse {
        machines,
        root_chain: p.t.trust.root_chain().map(MessageField::some).unwrap_or_default(),
        ..Default::default()
    })
}

pub(crate) async fn client_get_latest_grant(
    s: &Arc<Server>,
    c: &Call,
    _req: GetLatestGrantRequest,
) -> Result<GetLatestGrantResponse, ConnectError> {
    let p = c.peer();
    let g = s.store.grant_for_client(&p.subject.id).map_err(unknown)?;
    Ok(GetLatestGrantResponse {
        grant: g.map(MessageField::some).unwrap_or_default(),
        root_chain: p.t.trust.root_chain().map(MessageField::some).unwrap_or_default(),
        revoked: s.check_not_revoked(&p.t, &p.subject).is_err(),
        inbox_waiting: crate::messages::inbox_waiting(s, &p.subject.id) as u32,
        ..Default::default()
    })
}

// ---------------------------------------------------------------------------
// The owner's devices.

pub(crate) async fn owner_list_machines(
    s: &Arc<Server>,
    c: &Call,
    req: ListMachinesRequest,
) -> Result<ListMachinesResponse, ConnectError> {
    let t = &c.peer().t;
    let machines = s.machine_entries(t, None, req.online_only).map_err(unknown)?;
    Ok(ListMachinesResponse {
        machines,
        root_chain: t.trust.root_chain().map(MessageField::some).unwrap_or_default(),
        ..Default::default()
    })
}

pub(crate) async fn owner_list_clients(
    s: &Arc<Server>,
    c: &Call,
    _req: ListClientsRequest,
) -> Result<ListClientsResponse, ConnectError> {
    Ok(ListClientsResponse { clients: s.client_entries(&c.peer().t).map_err(unknown)?, ..Default::default() })
}

pub(crate) async fn owner_publish_grant(
    s: &Arc<Server>,
    c: &Call,
    req: PublishGrantRequest,
) -> Result<PublishGrantResponse, ConnectError> {
    let t = &c.peer().t;
    let signed = req.grant.as_option().cloned().unwrap_or_default();
    let (g, _) = t
        .trust
        .verify_grant(&signed, SystemTime::now())
        .map_err(|e| errf(ErrorCode::InvalidArgument, e.to_string()))?;
    let _wake = WakeOwner(t);
    s.store.put_grant(&g, &signed).map_err(unknown)?;
    s.push_grants(t);
    Ok(PublishGrantResponse::default())
}

pub(crate) async fn owner_publish_machine_cert(
    s: &Arc<Server>,
    c: &Call,
    req: PublishMachineCertRequest,
) -> Result<PublishMachineCertResponse, ConnectError> {
    let t = &c.peer().t;
    let signed = req.machine_cert.as_option().cloned().unwrap_or_default();
    let (nc, _) = t.trust.verify_machine_cert(&signed).map_err(|e| errf(ErrorCode::InvalidArgument, e.to_string()))?;
    s.store.put_machine_cert(&nc.machine_id, &signed).map_err(unknown)?;
    let live = t.live.lock().unwrap();
    crate::fanout::wake_owner_locked(&live);
    for q in live.watchers.get(&nc.machine_id).into_iter().flat_map(|w| w.values()) {
        q.put(Kind::MachineCert(Box::new(signed.clone())));
    }
    Ok(PublishMachineCertResponse::default())
}

pub(crate) async fn owner_revoke(
    s: &Arc<Server>,
    c: &Call,
    req: RevokeRequest,
) -> Result<RevokeResponse, ConnectError> {
    let Some(r) = req.revocations.as_option() else {
        return Err(errf(ErrorCode::InvalidArgument, "missing revocations"));
    };
    s.apply_revocations(&c.peer().t, r).map_err(unknown)?;
    Ok(RevokeResponse::default())
}

pub(crate) async fn owner_erase_owner(
    s: &Arc<Server>,
    c: &Call,
    req: EraseOwnerRequest,
) -> Result<EraseOwnerResponse, ConnectError> {
    let t = &c.peer().t;
    let signed = req.order.as_option().cloned().unwrap_or_default();
    let order = t.trust.verify_erase_order(&signed).map_err(|e| errf(ErrorCode::InvalidArgument, e.to_string()))?;
    let now = SystemTime::now();
    let fresh = order.issued_at.as_option().is_some_and(|ts| {
        let at = SystemTime::UNIX_EPOCH + Duration::new(ts.seconds.max(0) as u64, ts.nanos.max(0) as u32);
        let ago = now.duration_since(at).unwrap_or(Duration::ZERO);
        let ahead = at.duration_since(now).unwrap_or(Duration::ZERO);
        ts.seconds >= 0 && ago <= Duration::from_secs(600) && ahead <= aide_identity::CLOCK_SKEW
    });
    if !fresh {
        return Err(errf(ErrorCode::InvalidArgument, "erase order: not issued just now"));
    }
    s.store
        .erase_owner(&t.owner_id, &order.erase_id, &signed, &t.trust.root_chain().unwrap_or_default(), now)
        .map_err(unknown)?;
    s.erased(&t.owner_id);
    Ok(EraseOwnerResponse::default())
}

/// No account picture: a server of one's own has none (GetLogin names the
/// account).
pub(crate) async fn owner_get_account(
    _s: &Arc<Server>,
    _c: &Call,
    _req: GetAccountRequest,
) -> Result<GetAccountResponse, ConnectError> {
    Ok(GetAccountResponse::default())
}

pub(crate) async fn owner_get_screen_servers(
    _s: &Arc<Server>,
    _c: &Call,
    _req: GetScreenServersRequest,
) -> Result<GetScreenServersResponse, ConnectError> {
    Err(remote_desktop())
}

pub(crate) async fn owner_get_mcp(
    s: &Arc<Server>,
    _c: &Call,
    _req: GetMCPRequest,
) -> Result<GetMCPResponse, ConnectError> {
    Ok(GetMCPResponse { url: s.cfg.mcp_url.clone(), ..Default::default() })
}
