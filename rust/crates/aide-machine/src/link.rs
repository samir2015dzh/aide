//! `link.go` and machine.go's `Run`: the relay connection (as
//! ROLE_MACHINE), kept up with jittered backoff; what the relay sends the
//! machine (root chain, revocations, its cert, push targets, grants); and
//! the tunnels of agents and owner devices, each an end-to-end handshake
//! and then their calls, checked again on every call.

use std::convert::Infallible;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use aide_identity::pb::{Grant, RootChain, Signed};
use aide_identity::{Signer, Subject, SubjectKind};
use aide_peer::{Connector, Dialer, RelayConn};
use aide_proto::aide::relay::v1::__buffa::oneof::machine_update::Update;
use aide_proto::aide::relay::v1::{
    MachineControlServiceClient, MachineUpdate, ReportStatusRequest, Role, StreamKind, WatchUpdatesRequest,
};
use connectrpc::interceptor::{UnaryRequest, UnaryResponse};
use connectrpc::{ConnectError, ConnectRpcService, ErrorCode, Interceptor, Next, RequestHead};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_util::sync::CancellationToken;

use crate::audit::AuditRecord;
use crate::metrics::M;
use crate::open::{K_MACHINE_CERT, K_ROOT_CHAIN, gone};
use crate::sessions::{Principal, PrincipalKind};
use crate::{Machine, Result, cerr, plain, text};

/// `ErrErased`: what `run` ends with once the owner's erase order came.
pub const ERR_ERASED: &str = "the owner erased everything";

/// How long a tunnel's end-to-end handshake may take (transport's
/// `handshake`).
const HANDSHAKE_WITHIN: Duration = Duration::from_secs(15);

/// The via of a connection from this computer (localdoor.rs).
pub(crate) const VIA_LOCAL: &str = "from this computer, not through the relay";

/// `tunnel`: an agent's or owner device's connection being served; closing
/// it ends it.
pub(crate) struct Tunnel {
    pub(crate) principal: Principal,
    pub(crate) close: CancellationToken,
}

/// The link's state that is not under `mu`.
#[derive(Default)]
pub(crate) struct Link {
    /// `stopCh`: the machine closed.
    pub(crate) stop: CancellationToken,
    /// `statusKick`: ReportStatus sent again.
    pub(crate) status_kick: tokio::sync::Notify,
    /// The tunnels' ids.
    next_tunnel: AtomicU64,
    /// `clientsMu`: the known agents' read-modify-write.
    pub(crate) clients_mu: Mutex<()>,
    /// `goneSaid`: the log said the owner is gone.
    pub(crate) gone_said: std::sync::atomic::AtomicBool,
}

/// Go's `time.Duration.String()` of whole seconds.
fn secs(d: Duration) -> String {
    format!("{}s", d.as_secs())
}

impl Machine {
    /// `Run`: serves until ctx is cancelled (or the machine closes).
    pub async fn run(self: &Arc<Self>, ctx: CancellationToken) -> Result<()> {
        if !self.paired() {
            return Err(plain("this machine is not logged in yet; run `aided login <server>`"));
        }
        self.sessions.recover()?;
        self.sessions.recover_continues().await;
        self.await_unseen_receipts();
        let run = self.link.stop.child_token();
        {
            let run = run.clone();
            tokio::spawn(async move {
                tokio::select! {
                    _ = ctx.cancelled() => run.cancel(),
                    _ = run.cancelled() => {}
                }
            });
        }
        tokio::spawn(self.clone().serve_control(run.clone()));
        tokio::spawn(self.clone().serve_local(run.clone()));
        tokio::spawn(self.clone().receipt_ack_watch(run.clone()));
        tokio::spawn(self.sessions.clone().janitor(run.clone()));
        tokio::spawn(self.clone().archive_watch(run.clone()));
        // M5.3: the Aide plugin in DSH Desktop followed (dshmail.rs).
        tokio::spawn(self.clone().serve_dsh(run.clone()));
        // M3.6: the work counted each quarter hour (work.go).
        tokio::spawn(self.sessions.clone().count_work(run.clone()));
        tokio::spawn(self.clone().serve_session_tools(run.clone()));
        tokio::spawn(self.clone().serve_held(run.clone()));
        // M3.2: the rooms' look (roomwatch.go).
        tokio::spawn(self.clone().room_watch(run.clone()));
        // M3.5: the automations' scheduler (machine.go).
        tokio::spawn(self.clone().automation_loop(run.clone()));
        // M4.1: the quota warm-up's scheduler (quotawarm.rs).
        tokio::spawn(self.clone().quota_warm_loop(run.clone()));
        if self.cfg.model_catalog_sync {
            let (catalog, run) = (self.catalog.clone(), run.clone());
            tokio::spawn(async move {
                tokio::select! {
                    _ = catalog.run() => {}
                    _ = run.cancelled() => {}
                }
            });
        }
        self.info(
            "aided machine running",
            &[("machine", self.machine_id.clone()), ("name", self.name()), ("relay", self.relay_url())],
        );
        self.run_link(run.clone()).await;
        run.cancel();
        if self.mu.lock().unwrap().erased {
            return Err(plain(ERR_ERASED));
        }
        Ok(())
    }

    /// `kickStatus`: ReportStatus sent again. It carries only the name and
    /// the version, so only a rename kicks it.
    pub(crate) fn kick_status(&self) {
        self.link.status_kick.notify_one();
    }

    fn dialer(self: &Arc<Self>) -> Dialer {
        let n = Arc::downgrade(self);
        Dialer {
            relay_url: self.relay_url(),
            role: Role::ROLE_MACHINE,
            key: self.key.clone(),
            credentials: Arc::new(move || n.upgrade().map(|n| n.credentials()).unwrap_or_default()),
            connector: self.cfg.connector.clone().unwrap_or(Connector::Network),
            pipeline: false,
            local: None,
            link: None,
        }
    }

    /// `runLink`: keeps the relay connection up with jittered exponential
    /// backoff.
    pub(crate) async fn run_link(self: &Arc<Self>, ctx: CancellationToken) {
        let mut backoff = Duration::from_secs(1);
        while !ctx.is_cancelled() {
            let d = self.dialer();
            let r = tokio::select! {
                _ = ctx.cancelled() => return,
                r = d.dial() => r,
            };
            let refused = gone(r.as_ref().err());
            self.mu.lock().unwrap().refused = refused;
            if refused && self.cfg.self_erase && self.check_erase().await {
                self.mu.lock().unwrap().erased = true;
                return;
            }
            match r {
                Err(e) => {
                    self.warn("relay connection failed", &[("err", e.to_string()), ("retry_in", secs(backoff))]);
                }
                Ok(conn) => {
                    let start = Instant::now();
                    self.set_connected(true);
                    self.info("connected to relay", &[]);
                    self.serve_conn(ctx.clone(), conn).await;
                    self.set_connected(false);
                    self.warn("relay connection lost", &[]);
                    if start.elapsed() > Duration::from_secs(10) {
                        backoff = Duration::from_secs(1);
                        continue;
                    }
                }
            }
            let jitter = rand_core::RngCore::next_u64(&mut rand_core::OsRng) % backoff.as_nanos() as u64;
            let sleep = Duration::from_nanos(jitter) + backoff / 2;
            tokio::select! {
                _ = ctx.cancelled() => return,
                _ = tokio::time::sleep(sleep) => {}
            }
            backoff = (backoff * 2).min(Duration::from_secs(10));
        }
    }

    fn set_connected(&self, v: bool) {
        self.mu.lock().unwrap().connected = v;
    }

    /// `serveConn`: what the relay sends while the connection lasts, and
    /// the tunnels it splices; any other stream is closed.
    async fn serve_conn(self: &Arc<Self>, ctx: CancellationToken, conn: RelayConn) {
        let lctx = ctx.child_token();
        tokio::spawn(self.clone().watch_updates(lctx.clone(), conn.clone()));
        tokio::spawn(self.clone().report_status(lctx.clone(), conn.clone()));
        // M3.6: the connection is the machine's while it lasts; the news
        // that waited goes, and the inbox is registered and followed (link.go).
        let news = self.news_connected(&conn, &lctx);
        // M3.5: the notices that waited for a connection (link.go).
        tokio::spawn(self.clone().send_waiting_notices(conn.clone()));
        loop {
            let r = tokio::select! {
                _ = lctx.cancelled() => break,
                r = conn.accept_stream() => r,
            };
            let Ok((st, hdr)) = r else { break };
            if hdr.kind.as_known() != Some(StreamKind::STREAM_KIND_TUNNEL) {
                drop(st);
                continue;
            }
            tokio::spawn(self.clone().serve_tunnel(lctx.clone(), st, String::new()));
        }
        lctx.cancel();
        self.news_disconnected(news);
        conn.close();
    }

    /// `LeaveOwner`: has the relay remove this machine from its owner, as
    /// a trusted device would.
    pub async fn leave_owner(self: &Arc<Self>) -> Result<()> {
        let d = self.dialer();
        let conn = match d.dial().await {
            Err(e) if gone(Some(&e)) => return Ok(()), // removed already
            Err(e) => return Err(plain(e.to_string())),
            Ok(c) => c,
        };
        let r = match Self::control(&conn).await {
            Ok(c) => c.leave(aide_proto::aide::relay::v1::LeaveRequest::default()).await.map(|_| ()),
            Err(e) => Err(e),
        };
        conn.close();
        let Err(err) = r else { return Ok(()) };
        // The relay drops this machine's connections as it removes it,
        // possibly before the answer arrives: being refused now says it did.
        match self.dialer().dial().await {
            Ok(again) => again.close(),
            Err(e) if gone(Some(&e)) => return Ok(()),
            Err(_) => {}
        }
        Err(err)
    }

    pub(crate) async fn control(conn: &RelayConn) -> Result<MachineControlServiceClient<aide_peer::h2::H2Client>> {
        let h = conn.control().await.map_err(|e| plain(e.to_string()))?;
        Ok(MachineControlServiceClient::new(h, aide_peer::client_config("http://relay".parse().unwrap())))
    }

    /// `reportStatus`: tells the relay the machine's name and version when
    /// it connects and again when it is renamed: nothing else about the
    /// machine goes to the relay.
    async fn report_status(self: Arc<Self>, ctx: CancellationToken, conn: RelayConn) {
        loop {
            let r = async {
                let c = Self::control(&conn).await?;
                let req = ReportStatusRequest {
                    name: self.name(),
                    version: aide_cli::VERSION.to_string(),
                    ..Default::default()
                };
                c.report_status(req).await.map(|_| ())
            };
            let failed = tokio::select! {
                _ = ctx.cancelled() => return,
                r = r => r.is_err(),
            };
            tokio::select! {
                _ = ctx.cancelled() => return,
                _ = tokio::time::sleep(Duration::from_secs(5)), if failed => {}
                _ = self.link.status_kick.notified() => {}
            }
        }
    }

    /// `watchUpdates`: follows what the relay has for this machine while
    /// the connection lasts; a stream that ends is opened again.
    async fn watch_updates(self: Arc<Self>, ctx: CancellationToken, conn: RelayConn) {
        loop {
            if let Ok(c) = Self::control(&conn).await {
                let opened = tokio::select! {
                    _ = ctx.cancelled() => return,
                    s = c.watch_updates(WatchUpdatesRequest::default()) => s,
                };
                if let Ok(mut stream) = opened {
                    loop {
                        let m = tokio::select! {
                            _ = ctx.cancelled() => return,
                            m = stream.message::<MachineUpdate>() => m,
                        };
                        match m {
                            Ok(Some(u)) => self.handle_update(&u.to_owned_message()),
                            _ => break,
                        }
                    }
                }
            }
            tokio::select! {
                _ = ctx.cancelled() => return,
                _ = tokio::time::sleep(Duration::from_secs(5)) => {}
            }
        }
    }

    /// `handleUpdate`.
    pub(crate) fn handle_update(&self, u: &MachineUpdate) {
        match &u.update {
            Some(Update::RootChain(rc)) => self.accept_root_chain(rc),
            Some(Update::Revocations(r)) => self.apply_revocations(r),
            Some(Update::MachineCert(c)) => self.accept_machine_cert(c),
            Some(Update::PushTargets(t)) => self.accept_push_targets(t),
            Some(Update::Grants(g)) => self.accept_grants(g),
            None => {}
        }
    }

    /// `acceptRootChain`: a longer chain of the owner's root keys; the
    /// tunnels whose credential a root key no longer there signed end.
    pub(crate) fn accept_root_chain(&self, rc: &RootChain) {
        let Some(trust) = self.mu.lock().unwrap().trust.clone() else { return };
        match trust.accept_root_chain(rc) {
            Err(e) => self.warn("ignored root chain", &[("err", e.to_string())]),
            Ok(false) => {}
            Ok(true) => {
                if let Some(chain) = trust.root_chain() {
                    let _ = self.st.set_proto(K_ROOT_CHAIN, &chain);
                }
                let drop: Vec<_> = self
                    .mu
                    .lock()
                    .unwrap()
                    .tunnels
                    .values()
                    .filter(|t| !t.principal.signer_key.is_empty() && !trust.has_root_key(&t.principal.signer_key))
                    .map(|t| t.close.clone())
                    .collect();
                for t in drop {
                    t.cancel();
                }
                let v = trust.root_version();
                self.audit_log(AuditRecord {
                    kind: "root_chain".into(),
                    detail: format!("the owner's root keys changed (root cert v{v})"),
                    ..Default::default()
                });
                self.info("adopted a longer owner root chain", &[("version", v.to_string())]);
            }
        }
    }

    /// `acceptMachineCert`: a newer cert for this machine's key.
    pub(crate) fn accept_machine_cert(&self, nc: &Signed) {
        let Some(trust) = self.mu.lock().unwrap().trust.clone() else { return };
        match trust.verify_machine_cert(nc) {
            Ok((_, public)) if public == self.key.public() => {}
            _ => return,
        }
        self.mu.lock().unwrap().machine_cert = Some(nc.clone());
        let _ = self.st.set_proto(K_MACHINE_CERT, nc);
    }

    /// The accept of a tunnel's handshake: an agent's grant must let it in
    /// now, and an owner device must not be signed out.
    fn accept(self: &Arc<Self>) -> aide_peer::e2e::Accept {
        let n = Arc::downgrade(self);
        Arc::new(move |s: &Subject| {
            let Some(n) = n.upgrade() else { return Err(aide_peer::Error::Closed) };
            match s.kind {
                SubjectKind::Client => n
                    .check_grant(s.grant.as_ref().unwrap_or(&Grant::default()))
                    .map_err(|e| aide_peer::Error::other(text(&e))),
                SubjectKind::OwnerDevice if n.device_signed_out(&aide_identity::key_id(&s.public_key)) => {
                    Err(aide_peer::Error::other("this device was signed out"))
                }
                _ => Ok(()),
            }
        })
    }

    /// `serveTunnel`: an agent or an owner device over raw, a tunnel the
    /// relay spliced or, with via non-empty, a connection from this
    /// computer (localdoor.rs): the end-to-end handshake, then their calls.
    /// There is no other door: the machine takes nothing straight off the
    /// network.
    pub(crate) async fn serve_tunnel<IO>(self: Arc<Self>, ctx: CancellationToken, raw: IO, via: String)
    where
        IO: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let Some(trust) = self.mu.lock().unwrap().trust.clone() else { return };
        let creds = self.credentials();
        let began = Instant::now();
        let hs = tokio::select! {
            _ = ctx.cancelled() => return,
            r = aide_peer::e2e::server_handshake(raw, &self.key, &creds, &trust, self.accept(), HANDSHAKE_WITHIN) => r,
        };
        let (tc, sub) = match hs {
            Ok(x) => x,
            Err(e) => {
                self.audit_log(AuditRecord {
                    kind: "tunnel".into(),
                    decision: "deny".into(),
                    reason: e.to_string(),
                    detail: via,
                    ..Default::default()
                });
                return;
            }
        };
        M.handshake.since(began);
        let _active = crate::metrics::up(&M.tunnels);
        let mut p = Principal::owner();
        match sub.kind {
            SubjectKind::OwnerDevice => {
                p.device_key = aide_identity::key_id(&sub.public_key);
                p.signer_key = sub.signer_key_id.clone();
            }
            SubjectKind::Client => {
                p.kind = PrincipalKind::Client;
                p.client_id = sub.id.clone();
                p.grant = sub.grant.clone();
                p.signer_key = sub.signer_key_id.clone();
                if let Some(g) = &sub.grant {
                    self.remember_client(&sub.id, g);
                }
            }
            SubjectKind::Machine => {}
        }
        let id = self.link.next_tunnel.fetch_add(1, Ordering::Relaxed);
        let close = ctx.child_token();
        self.mu.lock().unwrap().tunnels.insert(id, Tunnel { principal: p.clone(), close: close.clone() });
        self.audit_log(AuditRecord {
            kind: "tunnel".into(),
            subject: p.id(),
            decision: "allow".into(),
            detail: via,
            ..Default::default()
        });
        let svc = self.tunnel_service();
        let service = hyper::service::service_fn(move |mut req: http::Request<hyper::body::Incoming>| {
            let (mut svc, p) = (svc.clone(), p.clone());
            async move {
                req.extensions_mut().insert(p);
                match tower_call(&mut svc, req).await {
                    Ok(r) => Ok::<_, Infallible>(r),
                    Err(e) => match e {},
                }
            }
        });
        tokio::select! {
            _ = close.cancelled() => {}
            _ = aide_peer::h2::serve_h2(tc, service) => {}
        }
        self.mu.lock().unwrap().tunnels.remove(&id);
    }

    /// `handler`: the services a tunnel serves, behind the check of every
    /// call (authInterceptor).
    fn tunnel_service(self: &Arc<Self>) -> ConnectRpcService<connectrpc::Router> {
        ConnectRpcService::new(self.tunnel_router())
            .with_compression(connectrpc::CompressionRegistry::new()) // transport.NoCompression
            // A message comes with its attachments; what is too much of
            // them is the handler's to say, as in Go.
            .with_limits(connectrpc::Limits::unlimited())
            .with_interceptor(Auth(self.clone()))
    }

    /// `authInterceptor`'s check: the caller's grant again on every call
    /// (it may have been revoked since the tunnel opened), and the admin
    /// calls the owner's only.
    pub(crate) fn authorize(&self, p: Option<&Principal>, procedure: &str) -> Result<()> {
        let Some(p) = p else { return Err(cerr(ErrorCode::Unauthenticated, "unauthenticated")) };
        let trust = self.mu.lock().unwrap().trust.clone();
        let root_gone = |key: &str| !key.is_empty() && trust.as_ref().is_some_and(|t| !t.has_root_key(key));
        match p.kind {
            PrincipalKind::Owner => {
                if !p.device_key.is_empty() && self.device_signed_out(&p.device_key) {
                    return Err(cerr(ErrorCode::PermissionDenied, "this device was signed out"));
                }
                if root_gone(&p.signer_key) {
                    return Err(cerr(ErrorCode::PermissionDenied, "device certificate root key was removed"));
                }
            }
            PrincipalKind::Client => {
                if root_gone(&p.signer_key) {
                    return Err(cerr(ErrorCode::PermissionDenied, "grant root key was removed"));
                }
                if let Err(e) = self.check_grant(p.grant.as_ref().unwrap_or(&Grant::default())) {
                    return Err(cerr(ErrorCode::PermissionDenied, text(&e)));
                }
                if is_admin_procedure(procedure) {
                    return Err(cerr(ErrorCode::PermissionDenied, "owner only"));
                }
            }
        }
        Ok(())
    }

    /// `rememberClient`: keeps an agent's name and grant as its grant says,
    /// and when it came, when they are new or the time is a minute old.
    pub(crate) fn remember_client(&self, client_id: &str, g: &Grant) {
        let _held = self.link.clients_mu.lock().unwrap();
        let mut m = self.known_clients();
        let now = crate::store::now_unix();
        let old = m.get(client_id).cloned().unwrap_or_default();
        if old.label == g.client_label && old.grant_id == g.grant_id && now - old.seen < 60 {
            return;
        }
        m.insert(
            client_id.into(),
            KnownClient { label: g.client_label.clone(), grant_id: g.grant_id.clone(), seen: now },
        );
        if let Ok(b) = serde_json::to_vec(&m) {
            let _ = self.st.set(K_CLIENTS, &b);
        }
    }

    /// `knownClients`: the agents that reached this machine, by client id.
    pub(crate) fn known_clients(&self) -> std::collections::BTreeMap<String, KnownClient> {
        match self.st.get(K_CLIENTS) {
            Ok(Some(b)) if !b.is_empty() => serde_json::from_slice(&b).unwrap_or_default(),
            _ => Default::default(),
        }
    }
}

/// `kClients`: the agents that reached this machine, by client id, with
/// the name and grant their owner-signed grant gave them (JSON).
pub(crate) const K_CLIENTS: &str = "clients";

/// `knownClient`, as Go's JSON has it.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct KnownClient {
    #[serde(default)]
    pub(crate) label: String,
    #[serde(default)]
    pub(crate) grant_id: String,
    /// When it last reached this machine (Unix seconds), kept to the
    /// minute or so.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub(crate) seen: i64,
}

fn is_zero(v: &i64) -> bool {
    *v == 0
}

/// `isAdminProcedure`.
pub(crate) fn is_admin_procedure(p: &str) -> bool {
    p.starts_with("/aide.machine.v1.MachineAdminService/")
}

/// `authInterceptor`: every call checked before its body is read.
struct Auth(Arc<Machine>);

#[connectrpc::async_trait]
impl Interceptor for Auth {
    async fn intercept_head(&self, head: &mut RequestHead<'_>) -> std::result::Result<(), ConnectError> {
        let p = head.extensions().get::<Principal>().cloned();
        self.0.authorize(p.as_ref(), head.path())
    }

    async fn intercept_unary(
        &self,
        req: UnaryRequest,
        next: Next<'_>,
    ) -> std::result::Result<UnaryResponse, ConnectError> {
        let method = req.ctx.path().unwrap_or_default().rsplit('/').next().unwrap_or_default().to_string();
        let start = Instant::now();
        let res = next.run(req).await;
        crate::metrics::RPC.of(&method).since(start);
        res
    }
}

/// Calls the tower service a connectrpc service is.
async fn tower_call<B>(
    svc: &mut ConnectRpcService<connectrpc::Router>,
    req: http::Request<B>,
) -> std::result::Result<http::Response<connectrpc::ConnectRpcBody>, Infallible>
where
    B: http_body::Body<Data = bytes::Bytes> + Send + Unpin + 'static,
    B::Error: std::error::Error + Send + Sync + 'static,
{
    tower_service::Service::call(svc, req).await
}

#[cfg(test)]
mod tests;
