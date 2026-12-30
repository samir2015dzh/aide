//! WatchOwner (docs/state-sync.md §3.2). An owner's devices
//! are told what ListMachines, ListClients and ListDevices return whenever
//! it changes; where presence, names, grants and logins change, the
//! tenant's watchers are woken, and each sends the lists that changed.

use std::sync::Arc;
use std::time::Duration;

use aide_proto::aide::relay::v1::*;
use buffa::{Message, MessageField};
use connectrpc::{ConnectError, ServiceStream};
use tokio::sync::Notify;

use crate::rpc::{Call, unknown};
use crate::server::{Server, Tenant};

/// Spaces a watcher's messages, and lets what belongs together come in one: a
/// machine says its name a moment after it connects, and a new one told of
/// before that would show as its id.
const OWNER_WATCH_EVERY: Duration = Duration::from_millis(200);
/// A watcher also looks this often, for a change made where none is woken.
const OWNER_WATCH_CHECK: Duration = Duration::from_secs(30);

/// The lists as last sent.
#[derive(Default)]
struct Sent {
    machines: Option<ListMachinesResponse>,
    clients: Option<ListClientsResponse>,
    devices: Option<ListDevicesResponse>,
}

/// `ownerUpdate`: t's lists that differ from those sent (all of them the
/// first time), which it then holds as sent; None when none does.
fn owner_update(s: &Server, t: &Tenant, sent: &mut Sent) -> Result<Option<OwnerUpdate>, ConnectError> {
    let mut machines = s.machine_entries(t, None, false).map_err(unknown)?;
    let mut clients = s.client_entries(t).map_err(unknown)?;
    let mut devices = crate::account::devices(s, t)?;
    // In a set order, so an unchanged list compares equal.
    machines
        .sort_by(|a, b| a.machine_cert.as_option().map(|c| &c.body).cmp(&b.machine_cert.as_option().map(|c| &c.body)));
    clients.sort_by(|a, b| a.grant.as_option().map(|c| &c.body).cmp(&b.grant.as_option().map(|c| &c.body)));
    devices.devices.sort_by(|a, b| a.key_id.cmp(&b.key_id));
    let mut u = OwnerUpdate::default();
    let m = ListMachinesResponse {
        machines,
        root_chain: t.trust.root_chain().map(MessageField::some).unwrap_or_default(),
        ..Default::default()
    };
    if !same(sent.machines.as_ref(), &m) {
        u.machines = MessageField::some(m.clone());
        sent.machines = Some(m);
    }
    let c = ListClientsResponse { clients, ..Default::default() };
    if !same(sent.clients.as_ref(), &c) {
        u.clients = MessageField::some(c.clone());
        sent.clients = Some(c);
    }
    if !same(sent.devices.as_ref(), &devices) {
        u.devices = MessageField::some(devices.clone());
        sent.devices = Some(devices);
    }
    if u.machines.as_option().is_none() && u.clients.as_option().is_none() && u.devices.as_option().is_none() {
        return Ok(None);
    }
    Ok(Some(u))
}

/// `proto.Equal` for what was sent: the same wire bytes (the messages are
/// built the same way each time, maps aside: the lists hold none).
fn same<M: Message + PartialEq>(sent: Option<&M>, now: &M) -> bool {
    sent.is_some_and(|s| s == now)
}

struct Unwatch {
    t: Arc<Tenant>,
    id: u64,
}

impl Drop for Unwatch {
    fn drop(&mut self) {
        self.t.live.lock().unwrap().owner_watchers.remove(&self.id);
    }
}

pub(crate) async fn watch_owner(
    s: &Arc<Server>,
    c: &Call,
    _req: WatchOwnerRequest,
) -> Result<ServiceStream<OwnerUpdate>, ConnectError> {
    let p = c.peer().clone();
    let wake = Arc::new(Notify::new());
    let id = s.next_watch.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    p.t.live.lock().unwrap().owner_watchers.insert(id, wake.clone());
    let unwatch = Unwatch { t: p.t.clone(), id };
    struct St {
        s: Arc<Server>,
        p: Arc<crate::server::Peer>,
        wake: Arc<Notify>,
        sent: Sent,
        first: bool,
        _unwatch: Unwatch,
    }
    let st = St { s: s.clone(), p, wake, sent: Sent::default(), first: true, _unwatch: unwatch };
    let stream = futures_util::stream::unfold(st, |mut st| async move {
        loop {
            if !st.first {
                tokio::select! {
                    _ = st.p.sess.closed() => return None,
                    _ = st.wake.notified() => {}
                    _ = tokio::time::sleep(OWNER_WATCH_CHECK) => {}
                }
                // What changes meanwhile comes in the same message.
                tokio::time::sleep(OWNER_WATCH_EVERY).await;
            }
            st.first = false;
            match owner_update(&st.s, &st.p.t, &mut st.sent) {
                Err(e) => return Some((Err(e), st)),
                Ok(Some(u)) => return Some((Ok(u), st)),
                Ok(None) => {}
            }
        }
    });
    Ok(Box::pin(stream))
}
