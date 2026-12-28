//! The relay's connections (`pkg/relay/server.go`): admission, keepalive,
//! the peers of each owner, and the streams they open: control calls to the
//! relay and tunnels to machines.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicI32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use aide_identity::pb::__buffa::oneof::credentials::Subject as CredSubject;
use aide_identity::pb::{Grant, MachineCert, RevocationList, RootChain, Signed};
use aide_identity::{Subject, SubjectKind, Trust};
use aide_proto::aide::relay::v1::__buffa::oneof::machine_update::Update as MachineUpdateKind;
use aide_proto::aide::relay::v1::{Challenge, Hello, HelloResult, Role, StreamHeader, StreamKind, StreamRefusal};
use aide_yamux::Session;
use buffa::{EnumValue, MessageField};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::task::AbortHandle;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::frame::{FrameError, read_frame, write_frame};
use crate::gofmt::duration;
use crate::heard::{Heard, HeardIo, keep_alive};
use crate::limits::{HOARDED_STREAMS, MAX_STREAMS, REASON_BUSY, RateLimiter, WRITE_STALL};
use crate::log;
use crate::store::{Store, StoreError};

/// How long an owner device may say nothing before its connection is
/// closed: the iPhone app answers no ping while suspended in the background.
pub const OWNER_QUIET: Duration = Duration::from_secs(5 * 60);
/// The same for machines and agents: a machine that is gone shows as
/// offline this long after it was last heard from.
pub const PEER_QUIET: Duration = Duration::from_secs(20);
/// `transport.YamuxConfig`'s keepalive interval: how often the relay pings.
pub const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(15);

#[derive(Clone, Default)]
pub struct Config {
    /// Holds the relay's SQLite store (relay.db).
    pub data_dir: PathBuf,
    /// The address of this relay's own MCP gateway, with its key: told to the
    /// owner's devices alone (GetMCP). Empty: none (this relay runs none).
    pub mcp_url: String,
    /// Where notifications are written as files instead of being sent
    /// (`--push-spool`, tests); None sends none.
    pub push_spool: Option<PathBuf>,
    /// How long a setup code is taken, from when it is made; zero: forever.
    pub setup_code_ttl: Duration,
    /// How long one write to a peer may wait; None: `WRITE_STALL`. For
    /// tests, as the Go tests set `writeStall`.
    pub write_stall: Option<Duration>,
}

/// One owner's live state.
pub(crate) struct Tenant {
    pub owner_id: String,
    pub trust: Trust,
    /// One revocation applied at a time (`revMu`).
    pub rev_mu: Mutex<()>,
    /// From accepting a root chain to keeping it (`chainMu`).
    chain_mu: Mutex<()>,
    /// From building the grants and push targets for the machines' streams
    /// to putting them there: an older list is not put after a newer one
    /// (`sendMu`). After rev_mu, before live.
    pub send_mu: Mutex<()>,
    pub live: Mutex<Live>,
}

/// What `s.mu` guards of a tenant.
pub(crate) struct Live {
    pub machines: HashMap<String, Arc<Peer>>,
    pub peers: HashMap<u64, Arc<Peer>>,
    pub last_seen: HashMap<String, SystemTime>,
    pub revocations: RevocationList,
    /// The name and version each machine reported.
    pub reported: HashMap<String, aide_proto::aide::relay::v1::ReportStatusRequest>,
    /// Each machine's WatchUpdates streams.
    pub watchers: HashMap<String, HashMap<u64, Arc<crate::fanout::Updates>>>,
    /// Woken when what WatchOwner sends may have changed.
    pub owner_watchers: HashMap<u64, Arc<tokio::sync::Notify>>,
    /// Woken when a message arrives for their inbox.
    pub inbox_watchers: HashMap<String, HashMap<u64, Arc<tokio::sync::Notify>>>,
}

// device_cert and epoch are read by the services (stage 3).
#[allow(dead_code)]
pub(crate) struct Peer {
    pub(crate) id: u64,
    pub t: Arc<Tenant>,
    pub role: Role,
    pub subject: Subject,
    /// The root key that signed an owner device's credential: the device is
    /// cut off once that key leaves the chain.
    pub signer: String,
    pub device_cert: Option<Signed>,
    pub sess: Session,
    pub remote: String,
    /// Tells this connection from the subject's others.
    pub epoch: String,
    pub since: SystemTime,
    heard: Arc<Heard>,
    /// Streams of it being served, given how many the relay opened to it.
    taken: AtomicI32,
    given: AtomicI32,
    expiry: Mutex<Option<AbortHandle>>,
}

#[cfg(test)]
impl Peer {
    /// A peer of t's as a call has it, on a session nobody is at the other
    /// end of (the Go tests' `&peer{...}` in a context).
    pub(crate) fn for_test(t: &Arc<Tenant>, role: Role, subject: Subject, device_cert: Option<Signed>) -> Arc<Peer> {
        let (a, b) = tokio::io::duplex(1 << 16);
        tokio::spawn(async move {
            let _b = b;
            std::future::pending::<()>().await
        });
        Arc::new(Peer {
            id: 0,
            t: t.clone(),
            role,
            subject,
            signer: device_cert.as_ref().map(|d| d.signer_key_id.clone()).unwrap_or_default(),
            device_cert,
            sess: Session::server(a, aide_yamux::Config::default()),
            remote: String::new(),
            epoch: String::new(),
            since: SystemTime::now(),
            heard: Heard::new(),
            taken: AtomicI32::new(0),
            given: AtomicI32::new(0),
            expiry: Mutex::new(None),
        })
    }
}

/// What admit decided a peer is, before it has a session.
struct Admitted {
    t: Arc<Tenant>,
    role: Role,
    subject: Subject,
    signer: String,
    device_cert: Option<Signed>,
    /// What it was admitted with, kept once it is registered.
    save: Option<Save>,
}

enum Save {
    MachineCert(String, Signed),
    Grant(Box<Grant>, Signed),
}

pub(crate) struct State {
    pub tenants: HashMap<String, Arc<Tenant>>,
    /// The owner of the server ("" until it is set up).
    pub single: String,
}

pub struct Server {
    pub(crate) cfg: Config,
    pub(crate) store: Store,
    relay_id: String,
    pub(crate) mu: Mutex<State>,
    stop: CancellationToken,
    serving: TaskTracker,
    refusals: RateLimiter,
    next_peer: AtomicU64,
    /// Bounds the notices each machine sends (push.go).
    pub(crate) notice_limit: RateLimiter,
    /// At most this many notices being sent at a time.
    pub(crate) push_sem: Arc<tokio::sync::Semaphore>,
    /// The post office's limits (messages.go).
    pub(crate) message_limit: RateLimiter,
    pub(crate) pair_limit: RateLimiter,
    /// Logging in (account.go): attempts per address, and the account's run
    /// of wrong passwords.
    pub(crate) login_limit: RateLimiter,
    pub(crate) logins: Mutex<crate::account::LoginGuard>,
    /// One setup, account change or conversion at a time.
    pub(crate) setup_mu: tokio::sync::Mutex<()>,
    /// One change to an agent's grant signed again by the server at a time
    /// (`grantMu`).
    pub(crate) grant_mu: Mutex<()>,
    /// One change to the contacts at a time (工单 #239 L-L05).
    pub(crate) persona_mu: Mutex<()>,
    /// One information boundary published at a time.
    pub(crate) boundary_mu: Mutex<()>,
    /// One message taken into an inbox at a time, against its quota.
    pub(crate) inbox_mu: Mutex<()>,
    /// When messages were last expired (messages.go maybeExpire).
    pub(crate) expired_at: Mutex<Option<std::time::Instant>>,
    /// Ids for watchers' entries.
    pub(crate) next_watch: AtomicU64,
    /// The MCP gateway (`serve --mcp`), once it is started; none: this
    /// relay runs without it.
    pub(crate) gateway: std::sync::OnceLock<Arc<aide_mcpgw::Gateway>>,
    /// For tests (`admitHook`): run once, when a peer is admitted, before
    /// it is registered.
    #[cfg(test)]
    pub(crate) admit_hook: Mutex<Option<std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>>>,
}

pub(crate) fn role_name(r: &EnumValue<Role>) -> String {
    match r.as_known() {
        Some(k) => buffa::Enumeration::proto_name(&k).to_string(),
        None => r.to_i32().to_string(),
    }
}

/// `transport.AdmitMessage`: what a peer signs to prove it holds its key.
pub fn admit_message(relay_id: &str, nonce: &[u8], role: i32) -> Vec<u8> {
    let mut m = format!("{}{relay_id}\x00", aide_identity::legacy::ADMIT).into_bytes();
    m.extend_from_slice(nonce);
    m.extend_from_slice(&[0, role as u8]);
    m
}

fn store_err(e: StoreError) -> String {
    e.to_string()
}

impl Server {
    pub fn open(cfg: Config) -> Result<Arc<Server>, String> {
        let store = Store::open(&cfg.data_dir.join("relay.db")).map_err(store_err)?;
        let relay_id = store.relay_id().map_err(store_err)?;
        let s = Arc::new(Server {
            cfg,
            notice_limit: RateLimiter::new(crate::push::NOTICES_PER_MINUTE, Duration::from_secs(60)),
            push_sem: Arc::new(tokio::sync::Semaphore::new(64)),
            message_limit: RateLimiter::new(crate::messages::MESSAGES_PER_MINUTE, Duration::from_secs(60)),
            pair_limit: RateLimiter::new(crate::messages::PAIR_PER_HOUR, Duration::from_secs(3600)),
            login_limit: RateLimiter::new(crate::account::LOGINS_PER_MINUTE, Duration::from_secs(60)),
            logins: Mutex::new(Default::default()),
            setup_mu: tokio::sync::Mutex::new(()),
            grant_mu: Mutex::new(()),
            persona_mu: Mutex::new(()),
            boundary_mu: Mutex::new(()),
            inbox_mu: Mutex::new(()),
            expired_at: Mutex::new(None),
            next_watch: AtomicU64::new(1),
            gateway: std::sync::OnceLock::new(),
            store,
            relay_id,
            mu: Mutex::new(State { tenants: HashMap::new(), single: String::new() }),
            stop: CancellationToken::new(),
            serving: TaskTracker::new(),
            refusals: RateLimiter::new(1, Duration::from_secs(60)),
            next_peer: AtomicU64::new(1),
            #[cfg(test)]
            admit_hook: Mutex::new(None),
        });
        s.register_metrics();
        let owner = s.store.owner_id().map_err(store_err)?;
        if !owner.is_empty() {
            s.load_tenant(&owner).map_err(|e| format!("stored owner: {e}"))?;
            s.mu.lock().unwrap().single = owner;
        }
        if let Err(e) = s.store.purge_erases(SystemTime::now()) {
            log::warn("purging erase orders", &[("err", e.to_string())]);
        }
        Ok(s)
    }

    /// The peers connected, by role (`registerMetrics`).
    fn register_metrics(self: &Arc<Self>) {
        crate::metrics::init();
        for (role, name) in
            [(Role::ROLE_MACHINE, "machine"), (Role::ROLE_CLIENT, "client"), (Role::ROLE_OWNER, "owner")]
        {
            let w = Arc::downgrade(self);
            crate::metrics::DEFAULT.gauge_fn(&format!("aide_relay_peers{{role=\"{name}\"}}"), move || {
                let Some(s) = w.upgrade() else { return 0 };
                let tenants: Vec<_> = s.mu.lock().unwrap().tenants.values().cloned().collect();
                tenants
                    .iter()
                    .map(|t| t.live.lock().unwrap().peers.values().filter(|p| p.role == role).count() as i64)
                    .sum()
            });
        }
    }

    pub fn relay_id(&self) -> &str {
        &self.relay_id
    }

    /// The owner of the server ("" before it is set up).
    pub fn single_owner(&self) -> String {
        self.mu.lock().unwrap().single.clone()
    }

    /// Ends every connection, and waits for them.
    pub async fn close(&self) {
        self.stop.cancel();
        let tenants: Vec<_> = self.mu.lock().unwrap().tenants.values().cloned().collect();
        for t in tenants {
            for p in t.live.lock().unwrap().peers.values() {
                p.sess.close();
            }
        }
        self.serving.close();
        self.serving.wait().await;
    }

    pub(crate) fn stopping(&self) -> bool {
        self.stop.is_cancelled()
    }

    pub(crate) async fn stopped(&self) {
        self.stop.cancelled().await
    }

    /// Runs f as one of the connections Close waits for.
    pub(crate) fn track(&self, f: impl std::future::Future<Output = ()> + Send + 'static) {
        self.serving.spawn(f);
    }

    pub(crate) fn refused(&self, why: &str, who: &str, msg: &str, mut args: Vec<(&str, String)>) {
        crate::metrics::refused(why);
        if self.refusals.allow(&format!("{why} {who}")) {
            args.push(("who", who.to_string()));
            args.push(("more", "not logged for a minute".into()));
            log::warn(msg, &args);
        }
    }

    /// The owner's tenant, loaded from the store; None for an owner it does
    /// not know.
    pub(crate) fn load_tenant(&self, owner_id: &str) -> Result<Option<Arc<Tenant>>, String> {
        {
            let st = self.mu.lock().unwrap();
            if let Some(t) = st.tenants.get(owner_id) {
                return Ok(Some(t.clone()));
            }
            if !st.single.is_empty() && st.single != owner_id {
                return Ok(None);
            }
        }
        let Some(rc) = self.store.root_chain(owner_id).map_err(store_err)? else { return Ok(None) };
        let trust = Trust::new(owner_id);
        trust.accept_root_chain(&rc).map_err(|e| format!("stored root chain of {owner_id}: {e}"))?;
        let revocations = self.store.revocations().map_err(store_err)?;
        // The names its machines last reported, kept (工单 #84): each says
        // its own again, and its version, once it is back.
        let reported = (self.store.machine_names().map_err(store_err)?.into_iter())
            .map(|(id, name)| (id, aide_proto::aide::relay::v1::ReportStatusRequest { name, ..Default::default() }))
            .collect();
        let t = Arc::new(Tenant {
            owner_id: owner_id.to_string(),
            trust,
            rev_mu: Mutex::new(()),
            chain_mu: Mutex::new(()),
            send_mu: Mutex::new(()),
            live: Mutex::new(Live {
                machines: HashMap::new(),
                peers: HashMap::new(),
                last_seen: HashMap::new(),
                revocations,
                reported,
                watchers: HashMap::new(),
                owner_watchers: HashMap::new(),
                inbox_watchers: HashMap::new(),
            }),
        });
        let mut st = self.mu.lock().unwrap();
        Ok(Some(st.tenants.entry(owner_id.to_string()).or_insert(t).clone()))
    }

    /// `eraseOrder`: an erased owner's order, root chain and acks, while the
    /// relay keeps them.
    /// `tenantFor`: the owner's tenant, or why there is none.
    pub(crate) fn tenant_for(&self, owner_id: &str) -> Result<Arc<Tenant>, String> {
        self.load_tenant(owner_id)?.ok_or_else(|| format!("unknown owner {owner_id:?}"))
    }

    pub(crate) fn erase_order(&self, owner_id: &str) -> Option<(Signed, RootChain, Vec<String>)> {
        match self.store.erase_order(owner_id, SystemTime::now()) {
            Ok(o) => o,
            Err(e) => {
                log::warn("reading an erase order", &[("owner", owner_id.into()), ("err", e.to_string())]);
                None
            }
        }
    }

    /// Installs a longer root chain for t, and disconnects the trusted
    /// devices it removed.
    pub(crate) fn accept_root_chain(&self, t: &Arc<Tenant>, c: &RootChain) -> Result<(), String> {
        let _wake = crate::fanout::WakeOwner(t);
        let changed = {
            let _g = t.chain_mu.lock().unwrap();
            let changed = t.trust.accept_root_chain(c).map_err(|e| e.to_string())?;
            if changed && let Some(rc) = t.trust.root_chain() {
                self.store.set_root_chain(&rc).map_err(store_err)?;
            }
            changed
        };
        if changed {
            self.chain_changed(t);
        }
        Ok(())
    }

    pub(crate) fn chain_changed(&self, t: &Arc<Tenant>) {
        self.broadcast_machine_update(
            t,
            MachineUpdateKind::RootChain(Box::new(t.trust.root_chain().unwrap_or_default())),
        );
        // A removed device gets no more notices.
        self.broadcast_push_targets(t);
        let current = current_root_keys(&t.trust);
        let kick: Vec<_> = t
            .live
            .lock()
            .unwrap()
            .peers
            .values()
            .filter(|p| p.role == Role::ROLE_OWNER && !current.contains(&p.signer))
            .cloned()
            .collect();
        for p in kick {
            log::info("disconnecting a removed device", &[("owner", t.owner_id.clone())]);
            p.sess.close();
        }
    }

    // -----------------------------------------------------------------------
    // Admission.

    /// Serves one admitted-to-be connection, from the challenge on.
    pub(crate) async fn serve_conn<T>(self: Arc<Self>, mut conn: crate::ws::WsIo<T>, remote: String)
    where
        T: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        let stop = self.stop.clone();
        let admitted = tokio::select! {
            r = tokio::time::timeout_at(deadline, self.admission(&mut conn, &remote)) => match r {
                Ok(Some(a)) => a,
                _ => {
                    // As Go's deferred conn.Close: a peer that was refused
                    // reads why before the connection ends.
                    conn.close_handshake().await;
                    return;
                }
            },
            _ = stop.cancelled() => return,
        };
        #[cfg(test)]
        {
            let hook = self.admit_hook.lock().unwrap().take();
            if let Some(hook) = hook {
                hook.await;
            }
        }
        let quiet = if admitted.role == Role::ROLE_OWNER { OWNER_QUIET } else { PEER_QUIET };
        let heard = Heard::new();
        let too_big = conn.too_big.clone();
        let sess = Session::server(
            HeardIo::new(conn, heard.clone(), self.cfg.write_stall.unwrap_or(WRITE_STALL)),
            aide_yamux::Config::default(),
        );
        {
            let (sess, heard) = (sess.clone(), heard.clone());
            tokio::spawn(async move {
                if keep_alive(&sess, &heard, KEEPALIVE_INTERVAL, quiet).await {
                    heard.end(format!("not heard from for {}", duration(quiet)));
                    sess.close();
                }
            });
        }
        let p = Arc::new(Peer {
            id: self.next_peer.fetch_add(1, Ordering::Relaxed),
            t: admitted.t,
            role: admitted.role,
            subject: admitted.subject,
            signer: admitted.signer,
            device_cert: admitted.device_cert,
            sess: sess.clone(),
            remote,
            epoch: aide_identity::random_code(16),
            since: SystemTime::now(),
            heard: heard.clone(),
            taken: AtomicI32::new(0),
            given: AtomicI32::new(0),
            expiry: Mutex::new(None),
        });
        if let Err(e) = self.register(&p, admitted.save) {
            log::info(
                "admitted peer revoked before it was registered",
                &[
                    ("owner", p.t.owner_id.clone()),
                    ("role", role_name(&p.role.into())),
                    ("subject", p.subject.id.clone()),
                    ("err", e),
                ],
            );
            sess.close();
            return;
        }
        loop {
            let st = tokio::select! {
                r = sess.accept() => match r { Ok(st) => st, Err(_) => break },
                _ = stop.cancelled() => { sess.close(); break }
            };
            let n = sess.num_streams() as i64 - p.given.load(Ordering::Relaxed) as i64;
            if n > HOARDED_STREAMS as i64 {
                drop(st);
                heard.end(format!("holds {n} streams open"));
                break;
            }
            let (s, p) = (self.clone(), p.clone());
            self.serving.spawn(async move { s.handle_stream(p, st).await });
        }
        if too_big.load(Ordering::Relaxed) {
            heard.end("sent a message too large");
        }
        self.unregister(&p);
    }

    /// The challenge, the peer's Hello and the answer: who it is, or None
    /// once refused (or gone).
    async fn admission<T>(&self, conn: &mut crate::ws::WsIo<T>, remote: &str) -> Option<Admitted>
    where
        T: AsyncRead + AsyncWrite + Unpin,
    {
        let mut nonce = vec![0u8; 32];
        rand_core::RngCore::fill_bytes(&mut rand_core::OsRng, &mut nonce);
        let challenge = Challenge {
            nonce: nonce.clone(),
            relay_id: self.relay_id.clone(),
            server_time: MessageField::some(buffa_types::google::protobuf::Timestamp::now()),
            ..Default::default()
        };
        write_frame(conn, &challenge).await.ok()?;
        let hello: Hello = match read_frame(conn).await {
            Ok(h) => h,
            Err(FrameError::TooLarge(n)) => {
                self.refused(
                    "too_big",
                    &client_ip(remote),
                    "admission refused: its first message is too large",
                    vec![("remote", remote.into()), ("err", format!("frame too large: {n}"))],
                );
                let res =
                    HelloResult { ok: false, error: "the first message is too large".into(), ..Default::default() };
                let _ = write_frame(conn, &res).await;
                return None;
            }
            Err(_) => return None,
        };
        let admit_start = std::time::Instant::now();
        let admitted = self.admit(&hello, &nonce);
        crate::metrics::RELAY.admission.since(admit_start);
        match admitted {
            Err(e) => {
                crate::metrics::RELAY.admissions_refused.inc();
                log::info(
                    "admission refused",
                    &[("remote", remote.into()), ("role", role_name(&hello.role)), ("err", e.clone())],
                );
                let _ = write_frame(conn, &HelloResult { ok: false, error: e, ..Default::default() }).await;
                None
            }
            Ok(a) => {
                write_frame(conn, &HelloResult { ok: true, ..Default::default() }).await.ok()?;
                crate::metrics::RELAY.admissions_ok.inc();
                Some(a)
            }
        }
    }

    fn admit(&self, h: &Hello, nonce: &[u8]) -> Result<Admitted, String> {
        let creds = h.credentials.as_option();
        let owner_id = creds.and_then(|c| c.root_chain.as_option()).map(aide_identity::chain_owner).unwrap_or_default();
        if owner_id.is_empty() {
            return Err("missing root chain".into());
        }
        // An owner that erased everything moments ago: its devices ask for its
        // order (docs/erase-everything.md). Only for an owner not served here.
        let err_erased = "this relay no longer serves this device's owner (the owner erased everything)";
        let single = self.single_owner();
        if single != owner_id && self.erase_order(&owner_id).is_some() {
            return Err(err_erased.into());
        }
        if single.is_empty() {
            return Err("this server is not set up yet".into());
        }
        let Some(t) = self.load_tenant(&owner_id)? else {
            return Err("this relay does not serve that owner".into());
        };
        let creds = creds.expect("a root chain came in credentials");
        let mut superseded = false;
        let mut sub = match t.trust.clone().verify_credentials(creds, SystemTime::now()) {
            Ok(s) => s,
            Err(e) => {
                // A machine or agent whose credential was replaced (owner
                // recovery or a lowered grant) is admitted with the newer
                // stored credential for the same key; it then fetches it.
                match self.superseding_credential(&t, creds) {
                    Ok(s) => {
                        superseded = true;
                        s
                    }
                    Err(_) => return Err(e.to_string()),
                }
            }
        };
        let want = match h.role.as_known() {
            Some(Role::ROLE_MACHINE) => Some(SubjectKind::Machine),
            Some(Role::ROLE_CLIENT) => Some(SubjectKind::Client),
            Some(Role::ROLE_OWNER) => Some(SubjectKind::OwnerDevice),
            _ => None,
        };
        if want != Some(sub.kind) {
            return Err("credentials do not match role".into());
        }
        let role = h.role.as_known().expect("a known role");
        if aide_identity::verify_raw(&sub.public_key, &admit_message(&self.relay_id, nonce, role as i32), &h.proof)
            .is_err()
        {
            return Err("bad admission proof".into());
        }
        if let Err(e) = self.check_not_revoked(&t, &sub) {
            // A lowered grant: admit with the newer version for the same key.
            let alt = self.superseding_credential(&t, creds);
            match alt {
                Ok(alt) if !superseded && self.check_not_revoked(&t, &alt).is_ok() => {
                    sub = alt;
                    superseded = true;
                }
                _ => return Err(e),
            }
        }
        if let Some(rc) = creds.root_chain.as_option() {
            self.accept_root_chain(&t, rc)?;
        }
        if sub.kind == SubjectKind::Machine {
            // Machines become known by logging in (or the owner publishing a
            // cert); a removed machine's cert is gone.
            if self.store.machine_cert(&sub.id).map_err(store_err)?.is_none() {
                return Err("unknown or removed machine".into());
            }
        }
        let device_cert = match &creds.subject {
            Some(CredSubject::DeviceCert(s)) => Some((**s).clone()),
            _ => None,
        };
        let save = if superseded {
            None
        } else {
            match (&creds.subject, sub.kind) {
                (Some(CredSubject::MachineCert(s)), SubjectKind::Machine) => {
                    Some(Save::MachineCert(sub.id.clone(), (**s).clone()))
                }
                (Some(CredSubject::Grant(s)), SubjectKind::Client) => {
                    sub.grant.clone().map(|g| Save::Grant(Box::new(g), (**s).clone()))
                }
                _ => None,
            }
        };
        Ok(Admitted {
            t,
            role,
            signer: device_cert.as_ref().map(|d| d.signer_key_id.clone()).unwrap_or_default(),
            device_cert,
            subject: sub,
            save,
        })
    }

    fn superseding_credential(&self, t: &Tenant, creds: &aide_identity::pb::Credentials) -> Result<Subject, String> {
        match &creds.subject {
            Some(CredSubject::MachineCert(s)) => {
                let old: MachineCert = aide_identity::unverified(s).map_err(|e| e.to_string())?;
                let id = aide_identity::machine_id(&old.machine_public_key);
                let stored = self.store.machine_cert(&id).map_err(store_err)?.ok_or("no stored machine cert")?;
                let (nc, pub_key) = t.trust.verify_machine_cert(&stored).map_err(|e| e.to_string())?;
                if nc.machine_public_key != old.machine_public_key {
                    return Err("key mismatch".into());
                }
                Ok(Subject {
                    kind: SubjectKind::Machine,
                    id: nc.machine_id.clone(),
                    public_key: pub_key,
                    signer_key_id: String::new(),
                    machine: Some(nc),
                    machine_name: String::new(),
                    grant: None,
                    device: None,
                })
            }
            Some(CredSubject::Grant(s)) => {
                let old: Grant = aide_identity::unverified(s).map_err(|e| e.to_string())?;
                let id = aide_identity::client_id(&old.client_public_key);
                let stored = match self.store.grant_for_client(&id) {
                    Ok(Some(g)) => g,
                    _ => return Err("no stored grant".into()),
                };
                let (g, pub_key) = t.trust.verify_grant(&stored, SystemTime::now()).map_err(|e| e.to_string())?;
                if g.client_public_key != old.client_public_key {
                    return Err("key mismatch".into());
                }
                Ok(Subject {
                    kind: SubjectKind::Client,
                    id: g.client_id.clone(),
                    public_key: pub_key,
                    signer_key_id: String::new(),
                    machine: None,
                    machine_name: String::new(),
                    grant: Some(g),
                    device: None,
                })
            }
            _ => Err("no superseding credential".into()),
        }
    }

    pub(crate) fn check_not_revoked(&self, t: &Tenant, sub: &Subject) -> Result<(), String> {
        is_revoked(&t.live.lock().unwrap().revocations, sub)
    }

    /// Adds an admitted peer to its tenant, unless it was revoked or its
    /// device removed from the root chain since admit checked it. Under
    /// revMu, so that what it was admitted with is kept before a revocation
    /// running meanwhile deletes it, or not at all.
    fn register(&self, p: &Arc<Peer>, save: Option<Save>) -> Result<(), String> {
        let t = &p.t;
        let _rev = t.rev_mu.lock().unwrap();
        let old = {
            let mut live = t.live.lock().unwrap();
            still_allowed(p, &live.revocations)?;
            live.peers.insert(p.id, p.clone());
            let old =
                if p.role == Role::ROLE_MACHINE { live.machines.insert(p.subject.id.clone(), p.clone()) } else { None };
            if p.role == Role::ROLE_CLIENT
                && let Some(exp) = p.subject.grant.as_ref().and_then(|g| g.expires_at.as_option())
                && exp.seconds < aide_identity::NO_EXPIRY_UNIX
            {
                let at = SystemTime::UNIX_EPOCH
                    + Duration::new(exp.seconds.max(0) as u64, exp.nanos.max(0) as u32)
                    + aide_identity::CLOCK_SKEW;
                let d = at.duration_since(SystemTime::now()).unwrap_or(Duration::ZERO);
                if d < Duration::from_secs(100 * 365 * 24 * 3600) {
                    let sess = p.sess.clone();
                    let h = tokio::spawn(async move {
                        tokio::time::sleep(d).await;
                        sess.close();
                    });
                    *p.expiry.lock().unwrap() = Some(h.abort_handle());
                }
            }
            live.last_seen.insert(p.subject.id.clone(), SystemTime::now());
            crate::fanout::wake_owner_locked(&live);
            old
        };
        match save {
            Some(Save::MachineCert(id, cert)) => {
                let _ = self.store.put_machine_cert(&id, &cert);
            }
            Some(Save::Grant(g, signed)) => {
                let _ = self.store.put_grant(&g, &signed);
            }
            None => {}
        }
        if let Some(old) = old {
            old.sess.close();
        }
        self.store.log_connection(p.role as i32, &p.subject.id, &p.remote, "connect");
        log::info(
            "peer connected",
            &[
                ("owner", t.owner_id.clone()),
                ("role", role_name(&p.role.into())),
                ("subject", p.subject.id.clone()),
                ("remote", p.remote.clone()),
            ],
        );
        Ok(())
    }

    fn unregister(&self, p: &Arc<Peer>) {
        let t = &p.t;
        {
            let mut live = t.live.lock().unwrap();
            if let Some(h) = p.expiry.lock().unwrap().take() {
                h.abort();
            }
            live.peers.remove(&p.id);
            if p.role == Role::ROLE_MACHINE && live.machines.get(&p.subject.id).is_some_and(|m| m.id == p.id) {
                live.machines.remove(&p.subject.id);
                // When it was last heard from, not when that was found to be
                // over: owners count how long it has been gone from it.
                let now = SystemTime::now();
                let h = p.heard.last();
                let seen = if h < now && h > p.since { h } else { now };
                live.last_seen.insert(p.subject.id.clone(), seen);
            } else if p.role == Role::ROLE_CLIENT {
                live.last_seen.insert(p.subject.id.clone(), SystemTime::now()); // an agent: when it left
            }
            crate::fanout::wake_owner_locked(&live);
        }
        p.sess.close();
        self.store.log_connection(p.role as i32, &p.subject.id, &p.remote, "disconnect");
        let mut args =
            vec![("owner", t.owner_id.clone()), ("role", role_name(&p.role.into())), ("subject", p.subject.id.clone())];
        let why = p.heard.why();
        if !why.is_empty() {
            crate::metrics::RELAY.dropped.inc();
            args.push(("dropped", why));
        }
        log::info("peer disconnected", &args);
    }

    // -----------------------------------------------------------------------
    // Streams.

    async fn handle_stream(self: Arc<Self>, p: Arc<Peer>, mut st: aide_yamux::Stream) {
        let h: StreamHeader = match tokio::time::timeout(Duration::from_secs(10), read_frame(&mut st)).await {
            Ok(Ok(h)) => h,
            Ok(Err(FrameError::TooLarge(n))) => {
                self.refused(
                    "too_big",
                    &p.subject.id,
                    "stream refused: its header is too large",
                    vec![("role", role_name(&p.role.into())), ("err", format!("frame too large: {n}"))],
                );
                return;
            }
            _ => return,
        };
        let n = p.taken.fetch_add(1, Ordering::SeqCst) + 1;
        if n > MAX_STREAMS {
            p.taken.fetch_sub(1, Ordering::SeqCst);
            self.refused(
                "too_many_streams",
                &p.subject.id,
                "stream refused: its peer has as many open as it may",
                vec![("role", role_name(&p.role.into())), ("open", (n - 1).to_string())],
            );
            refuse(
                &mut st,
                &h,
                REASON_BUSY,
                &format!(
                    "the server has {MAX_STREAMS} connections open for this device, the most it takes; close some or restart Aide, then try again"
                ),
            )
            .await;
            return;
        }
        match h.kind.as_known() {
            Some(StreamKind::STREAM_KIND_CONTROL) => crate::control::serve(self.clone(), p.clone(), st).await,
            Some(StreamKind::STREAM_KIND_TUNNEL) => self.handle_tunnel(&p, st, &h.machine_id).await,
            _ => {}
        }
        p.taken.fetch_sub(1, Ordering::SeqCst);
    }

    async fn handle_tunnel(&self, p: &Arc<Peer>, st: aide_yamux::Stream, machine_id: &str) {
        if p.role != Role::ROLE_CLIENT && p.role != Role::ROLE_OWNER {
            return;
        }
        if p.role == Role::ROLE_CLIENT {
            if grant_expired(&p.subject, SystemTime::now()) {
                p.sess.close();
                return;
            }
            let scope = p.subject.grant.as_ref().map(|g| g.machine_ids.as_slice()).unwrap_or(&[]);
            if !aide_identity::allows(scope, machine_id) || self.check_not_revoked(&p.t, &p.subject).is_err() {
                return;
            }
        }
        let machine = p.t.live.lock().unwrap().machines.get(machine_id).cloned(); // only this owner's machines
        let Some(machine) = machine else { return };
        self.splice_to_machine(st, &machine, machine_id, p.role, &p.subject.id).await;
    }

    /// Opens a tunnel stream on a machine's connection for a principal and
    /// splices st with it.
    async fn splice_to_machine(
        &self,
        st: aide_yamux::Stream,
        machine: &Arc<Peer>,
        machine_id: &str,
        role: Role,
        subject_id: &str,
    ) {
        let open_start = std::time::Instant::now();
        machine.given.fetch_add(1, Ordering::SeqCst);
        let opened = machine.sess.open().await;
        if let Ok(mut ns) = opened {
            let m = &crate::metrics::RELAY;
            m.tunnel_open.since(open_start);
            m.tunnels_total.inc();
            m.tunnels_active.add(1);
            struct Active;
            impl Drop for Active {
                fn drop(&mut self) {
                    crate::metrics::RELAY.tunnels_active.add(-1);
                }
            }
            let _active = Active;
            let tid = aide_identity::random_code(12);
            let hdr = StreamHeader {
                kind: StreamKind::STREAM_KIND_TUNNEL.into(),
                machine_id: machine_id.to_string(),
                principal_role: role.into(),
                subject_id: subject_id.to_string(),
                tunnel_id: tid.clone(),
                trace_id: tid,
                ..Default::default()
            };
            if write_frame(&mut ns, &hdr).await.is_ok() {
                splice(st, ns).await;
            }
        }
        machine.given.fetch_sub(1, Ordering::SeqCst);
    }
}

/// The key ids of the current root keys.
fn current_root_keys(trust: &Trust) -> Vec<String> {
    trust
        .root()
        .map(|r| {
            r.root_keys
                .iter()
                .filter_map(|rk| aide_identity::parse_public_key(&rk.public_key).ok())
                .map(|k| aide_identity::key_id(&k))
                .collect()
        })
        .unwrap_or_default()
}

/// Why sub is no longer allowed, if it is not.
pub(crate) fn is_revoked(r: &RevocationList, sub: &Subject) -> Result<(), String> {
    match sub.kind {
        SubjectKind::Machine => {
            if r.revoked_machine_ids.contains(&sub.id) {
                return Err("machine removed".into());
            }
        }
        SubjectKind::Client => grant_revoked(r, sub.grant.as_ref().expect("a client's grant"))?,
        SubjectKind::OwnerDevice => {
            if r.revoked_device_keys.contains(&aide_identity::key_id(&sub.public_key)) {
                return Err("this device was signed out".into());
            }
        }
    }
    Ok(())
}

/// Why an agent's grant is no longer allowed, if it is not.
pub(crate) fn grant_revoked(r: &RevocationList, g: &Grant) -> Result<(), String> {
    if r.revoked_grant_ids.contains(&g.grant_id) {
        return Err("grant revoked".into());
    }
    if g.version < r.min_grant_versions.get(&g.grant_id).copied().unwrap_or(0) {
        return Err("grant superseded".into());
    }
    Ok(())
}

/// Why p may no longer be registered, if it may not: it was revoked, or it is
/// an owner device whose signer left the root chain.
fn still_allowed(p: &Peer, revocations: &RevocationList) -> Result<(), String> {
    is_revoked(revocations, &p.subject)?;
    if p.role == Role::ROLE_OWNER && !current_root_keys(&p.t.trust).contains(&p.signer) {
        return Err("this device was removed".into());
    }
    Ok(())
}

pub(crate) fn grant_expired(sub: &Subject, now: SystemTime) -> bool {
    if sub.kind != SubjectKind::Client {
        return false;
    }
    let Some(exp) = sub.grant.as_ref().and_then(|g| g.expires_at.as_option()) else { return true };
    let exp_ns = exp.seconds as i128 * 1_000_000_000 + exp.nanos as i128;
    let now_ns = match now.duration_since(SystemTime::UNIX_EPOCH) {
        Ok(d) => d.as_nanos() as i128,
        Err(e) => -(e.duration().as_nanos() as i128),
    };
    now_ns - aide_identity::CLOCK_SKEW.as_nanos() as i128 > exp_ns
}

/// Closes a stream the relay does not take, saying why to an opener that
/// reads it (`transport.Refuse`).
async fn refuse(st: &mut aide_yamux::Stream, h: &StreamHeader, reason: &str, message: &str) {
    if h.takes_refusal {
        let r = StreamRefusal { reason: reason.into(), message: message.into(), ..Default::default() };
        let _ = write_frame(st, &r).await;
    }
    st.close();
}

/// Copies each way; once either side is done, both are closed for writing
/// (what the other still sends goes nowhere), as `splice`.
async fn splice(a: aide_yamux::Stream, b: aide_yamux::Stream) {
    let (ca, cb) = (a.closer(), b.closer());
    let (mut ar, mut aw) = tokio::io::split(a);
    let (mut br, mut bw) = tokio::io::split(b);
    let bytes = &crate::metrics::RELAY.tunnel_bytes;
    let mut to_b = Box::pin(async {
        if let Ok(n) = tokio::io::copy(&mut ar, &mut bw).await {
            bytes.add(n as i64);
        }
    });
    let mut to_a = Box::pin(async {
        if let Ok(n) = tokio::io::copy(&mut br, &mut aw).await {
            bytes.add(n as i64);
        }
    });
    let first_b = tokio::select! {
        _ = &mut to_b => true,
        _ = &mut to_a => false,
    };
    ca.close();
    cb.close();
    if first_b { to_a.await } else { to_b.await }
}

/// `clientIP`: the host of an address, or the address.
pub(crate) fn client_ip(addr: &str) -> String {
    match addr.parse::<std::net::SocketAddr>() {
        Ok(a) => a.ip().to_string(),
        Err(_) => addr.to_string(),
    }
}
