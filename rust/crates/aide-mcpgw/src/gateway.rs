//! The gateway (`gateway.go`): what it is configured with, what it asks of
//! its relay, its routes, locks and helpers.
//!
//! The Rust gateway is a self-hosted relay's: one owner, signed in as
//! "owner" on every browser (`SingleOwner`), one node (no `Shared`), the
//! SQLite store.

use std::collections::HashMap;
use std::future::Future;
use std::net::IpAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use aide_identity::SoftwareKey;
use aide_identity::pb::{RootChain, Signed};
use base64::Engine;
use bytes::Bytes;
use hmac::{Hmac, Mac};
use http::{Method, StatusCode};
use http_body::Body;
use http_body_util::BodyExt;
use sha2::{Digest, Sha256};

use crate::gourl::Url;
use crate::store::Store;
use crate::vault::Vault;
use crate::web::{self, Req, Resp};

/// Lifetimes and limits (`gateway.go`), in milliseconds where a time.
pub(crate) const AUTHORIZATION_TTL: i64 = 30 * 60 * 1000;
/// A code lives 10 minutes (工单 #96).
pub(crate) const CODE_TTL: i64 = 10 * 60 * 1000;
pub(crate) const ACCESS_TTL: i64 = 60 * 60 * 1000;
pub(crate) const REFRESH_IDLE: i64 = 30 * 24 * 60 * 60 * 1000;
pub(crate) const REFRESH_RETRY_WINDOW: i64 = 60 * 1000;
pub(crate) const MAX_CONNECTIONS: usize = 10;
pub(crate) const KEY_CACHE_TTL: i64 = 10 * 60 * 1000;

/// A boxed future, for the relay's calls that wait.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// The codes of the relay's errors the gateway tells apart (connect codes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorCode {
    PermissionDenied,
    ResourceExhausted,
    FailedPrecondition,
    NotFound,
    InvalidArgument,
    Other,
}

/// An error of the relay's.
#[derive(Debug, Clone)]
pub struct RelayError {
    pub code: ErrorCode,
    pub message: String,
}

impl std::fmt::Display for RelayError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// What the gateway asks of the relay it runs in (`*relay.Server`'s
/// methods it calls).
pub trait Relay: Send + Sync + 'static {
    /// `SingleOwner`: the owner of this relay, "" while it is not set up.
    fn single_owner(&self) -> String;
    /// `IssueGrant`: the owner's account and password sign in an agent
    /// whose key the gateway holds (custodian names the gateway).
    fn issue_grant(
        &self,
        account: String,
        password: String,
        client_key: Vec<u8>,
        label: String,
        custodian: String,
        replaces: Vec<String>,
    ) -> BoxFuture<'_, Result<(Signed, Option<RootChain>), RelayError>>;
    /// `ApplyRevocations` of grant ids.
    fn revoke_grants(&self, owner_id: &str, grant_ids: Vec<String>) -> Result<(), String>;
    /// `SetGrantReplaces`.
    fn set_grant_replaces(&self, grant_id: &str, replaces: Vec<String>) -> Result<Option<Signed>, RelayError>;
    /// `RenameGrant`.
    fn rename_grant(&self, grant_id: &str, from: &str, to: &str) -> Result<Option<Signed>, RelayError>;
    /// `ClientActive`: the agent did something at at.
    fn client_active(&self, owner_id: &str, client_id: &str, at: SystemTime);
    /// `IsAgent`: inbox is one of the owner's live agents.
    fn is_agent(&self, owner_id: &str, inbox: &str) -> bool;
    /// `InboxWaiting`: how many messages wait in the owner's agent's inbox.
    fn inbox_waiting(&self, owner_id: &str, inbox: &str) -> usize;
    /// `RingsWaiting`: the messages waiting in an inbox, by the doorbell
    /// their sender asked to ring ("" the agent's own).
    fn rings_waiting(&self, owner_id: &str, inbox: &str) -> HashMap<String, usize>;
    /// `HookMessageStates`: what became of the messages hooks put in a
    /// machine's inbox, by id (waiting, handed, held, handled, refused;
    /// missing when not known).
    fn hook_message_states(&self, owner_id: &str, ids: &[String]) -> HashMap<String, String>;
    /// `DeliverHookEvent`: seals what a hook took to the machine's inbox,
    /// as message id.
    fn deliver_hook_event(
        &self,
        owner_id: &str,
        machine_id: &str,
        id: &str,
        ev: aide_proto::aide::inbox::v1::HookEvent,
    ) -> Result<(), RelayError>;
    /// How the gateway's agents reach this relay: in its own process
    /// (Go's in-process pipe to `relay.internal`).
    fn connector(&self) -> aide_peer::relayconn::Connector;
}

/// The log: level ("INFO", "WARN", "ERROR"), message and attributes, as
/// slog's.
pub type Log = Arc<dyn Fn(&str, &str, &[(&str, String)]) + Send + Sync>;

pub struct Config {
    /// Issuer is the authorization server's URL (`publicURL`).
    pub issuer: String,
    /// ResourceURL is the MCP endpoint, its path keyed (a self-hosted
    /// relay's: KeyedResource).
    pub resource_url: String,
    pub relay: Arc<dyn Relay>,
    pub store: Store,
    pub vault: Vault,
    /// The hosts whose metadata documents are verified (default: claude.ai,
    /// chatgpt.com, openai.com).
    pub verified_clients: Option<Vec<String>>,
    pub log: Log,
    /// The proxies whose X-Forwarded-For counts (`--trusted-proxy`).
    pub trusted_proxies: Vec<(IpAddr, u8)>,
    /// Keys the consent page's CSRF tokens; empty: a random one.
    pub csrf_key: Vec<u8>,
    /// The clock, in milliseconds since the epoch (tests).
    pub now: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
    /// Which addresses the doorbells' webhooks may be at (`WebhookClient`):
    /// public and tailnet ones; any, in tests.
    pub webhooks: crate::fetch::Allowed,
    /// Where an owner sets up a doorbell from an agent's link, its code
    /// appended (`WakePage`); "": the Aide app, or the relay's page.
    pub wake_page: String,
    /// The connection, account or owner ids whose MCP requests are logged
    /// (the relay's AIDE_MCP_TRACE: trace.rs).
    pub trace: Vec<String>,
}

pub(crate) struct CachedKey {
    pub key: SoftwareKey,
    pub exp: i64,
}

pub struct Gateway {
    pub(crate) relay: Arc<dyn Relay>,
    pub(crate) db: Store,
    pub(crate) vault: Vault,
    pub(crate) log: Log,
    pub(crate) issuer: Url,
    pub(crate) issuer_str: String,
    pub(crate) resource: Url,
    pub(crate) resource_url: String,
    pub(crate) verified_clients: Vec<String>,
    pub(crate) trusted_proxies: Vec<(IpAddr, u8)>,
    secret: Vec<u8>,
    now: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
    pub(crate) mu: Mutex<State>,
    /// The tools the MCP endpoint lists and runs.
    pub(crate) tools: Vec<crate::mcp::Tool>,
    pub(crate) limits: crate::tools::Limits,
    pub(crate) files: Mutex<crate::uploads::Uploads>,
    pub(crate) bells: crate::doorbells::Bells,
    /// The inboxes subscribed on this node (push.rs).
    pub(crate) pushes: crate::push::Pushes,
    pub(crate) hook_locks: crate::hooks::HookLocks,
    pub(crate) webhooks: crate::fetch::Allowed,
    pub(crate) wake_page: String,
    pub(crate) trace: std::collections::HashSet<String>,
    /// The work run apart that Close waits for (`work`).
    work: tokio_util::task::TaskTracker,
    stop: tokio::sync::watch::Sender<bool>,
    looping: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

/// What the gateway's mutex guards (`Gateway.mu`).
#[derive(Default)]
pub(crate) struct State {
    pub keys: HashMap<String, CachedKey>,
    pub conn_locks: HashMap<String, (Arc<tokio::sync::Mutex<()>>, usize)>,
    pub dcr: HashMap<String, Vec<i64>>,
    /// Each connection's peer and when it was last used.
    pub peers: HashMap<String, (Arc<aide_cli::Peer>, i64)>,
    /// Close began: nothing more runs apart.
    pub closing: bool,
}

/// A connection's lock, held: unlocked when dropped.
pub(crate) struct ConnGuard {
    g: Arc<Gateway>,
    id: String,
    _held: tokio::sync::OwnedMutexGuard<()>,
}

impl Drop for ConnGuard {
    fn drop(&mut self) {
        let mut st = self.g.mu.lock().unwrap();
        if let Some(e) = st.conn_locks.get_mut(&self.id) {
            e.1 -= 1;
            if e.1 == 0 {
                st.conn_locks.remove(&self.id);
            }
        }
    }
}

pub(crate) fn hash_secret(domain: &str, secret: &str) -> Vec<u8> {
    let mut h = Sha256::new();
    h.update(aide_identity::legacy::MCP_SECRET.as_bytes());
    h.update(domain.as_bytes());
    h.update(b"-v1\x00");
    h.update(secret.as_bytes());
    h.finalize().to_vec()
}

pub(crate) fn b64url(b: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b)
}

pub(crate) fn random_bytes(n: usize) -> Vec<u8> {
    let mut b = vec![0u8; n];
    rand_core::RngCore::fill_bytes(&mut rand_core::OsRng, &mut b);
    b
}

/// `randomToken`.
pub(crate) fn random_token(n: usize) -> String {
    b64url(&random_bytes(n))
}

pub(crate) fn wall_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

impl Gateway {
    pub fn new(cfg: Config) -> Result<Arc<Gateway>, String> {
        let issuer_raw = cfg.issuer.strip_suffix('/').unwrap_or(&cfg.issuer);
        let issuer = match Url::parse(issuer_raw) {
            Some(u) if !u.host.is_empty() && (u.scheme == "https" || u.scheme == "http") => u,
            _ => return Err(format!("mcpgw: bad issuer {:?}", cfg.issuer)),
        };
        let resource = match Url::parse(&cfg.resource_url) {
            Some(u) if !u.host.is_empty() && !u.path.is_empty() && u.path != "/" => u,
            _ => {
                return Err(format!("mcpgw: bad resource URL {:?} (it needs a path such as /mcp)", cfg.resource_url));
            }
        };
        let secret = if cfg.csrf_key.is_empty() { random_bytes(32) } else { cfg.csrf_key };
        let g = Arc::new(Gateway {
            relay: cfg.relay,
            db: cfg.store,
            vault: cfg.vault,
            log: cfg.log,
            issuer_str: issuer.string(),
            issuer,
            resource,
            resource_url: cfg.resource_url,
            verified_clients: cfg
                .verified_clients
                .unwrap_or_else(|| vec!["claude.ai".into(), "chatgpt.com".into(), "openai.com".into()]),
            trusted_proxies: cfg.trusted_proxies,
            secret,
            now: cfg.now,
            mu: Mutex::new(State::default()),
            tools: crate::tools::tools(),
            limits: crate::tools::Limits::default(),
            files: Mutex::new(crate::uploads::Uploads::default()),
            bells: crate::doorbells::Bells::default(),
            pushes: crate::push::Pushes::default(),
            hook_locks: crate::hooks::HookLocks::default(),
            webhooks: cfg.webhooks,
            wake_page: cfg.wake_page.clone(),
            trace: cfg.trace.iter().map(|id| id.trim().to_string()).filter(|id| !id.is_empty()).collect(),
            work: tokio_util::task::TaskTracker::new(),
            stop: tokio::sync::watch::channel(false).0,
            looping: Mutex::new(None),
        });
        Ok(g)
    }

    /// Starts the gateway's background work (`loop`): what it tells the
    /// relay it was doing, once; then, every 10 minutes, it ends the
    /// connections that lapsed and sweeps what expired. Within a tokio
    /// runtime.
    pub fn start(self: &Arc<Self>) {
        let g = self.clone();
        let mut stop = self.stop.subscribe();
        let h = tokio::spawn(async move {
            g.recall_activity();
            g.recall_rings();
            if !g.relay.single_owner().is_empty() {
                g.rename_hosted().await; // once, on a self-hosted relay: its server signs the grants
                g.link_replaced().await;
            }
            let mut sweep = tokio::time::interval_at(
                tokio::time::Instant::now() + std::time::Duration::from_secs(600),
                std::time::Duration::from_secs(600),
            );
            let every = crate::doorbells::LOOP_EVERY;
            let mut beat = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
            loop {
                tokio::select! {
                    _ = stop.changed() => return,
                    _ = beat.tick() => {
                        g.ring_again_due();
                        g.push_again_due();
                        g.close_idle_peers(false);
                    }
                    _ = sweep.tick() => {
                        g.sweep().await;
                        g.sweep_limits();
                    }
                }
            }
        });
        *self.looping.lock().unwrap() = Some(h);
    }

    /// The loop's sweep: the connections that lapsed end, and what expired
    /// goes.
    pub async fn sweep(self: &Arc<Self>) {
        self.end_lapsed().await;
        if let Err(e) = self.db.sweep(self.now()) {
            self.warn("mcp sweep", &[("err", e.to_string())]);
        }
    }

    /// `sweepLimits`: the rate windows no longer in use go, and so do the
    /// registrations counted more than an hour ago and the connections'
    /// keys past their time in memory.
    pub(crate) fn sweep_limits(&self) {
        let now = self.now();
        self.limits.sweep(now);
        let mut st = self.mu.lock().unwrap();
        st.dcr.retain(|_, ts| ts.last().is_some_and(|t| now - t < 3_600_000));
        st.keys.retain(|_, k| now <= k.exp);
    }

    /// `Close`: stops the background work and waits for it, and for the
    /// work run apart (工单 #239, found with G-01).
    pub async fn close(&self) {
        let _ = self.stop.send(true);
        let h = self.looping.lock().unwrap().take();
        if let Some(h) = h {
            let _ = h.await;
        }
        self.mu.lock().unwrap().closing = true;
        self.work.close();
        self.work.wait().await;
        self.close_idle_peers(true);
        self.files.lock().unwrap().close();
    }

    /// `background`: runs f apart, within the gateway's life: Close waits
    /// for it, and once it closes nothing runs (工单 #239, found with G-01).
    pub(crate) fn background(&self, f: impl std::future::Future<Output = ()> + Send + 'static) {
        let st = self.mu.lock().unwrap();
        if st.closing {
            return;
        }
        self.work.spawn(f);
        drop(st);
    }

    /// The gateway's clock, in milliseconds.
    pub(crate) fn now(&self) -> i64 {
        match &self.now {
            Some(f) => f(),
            None => wall_ms(),
        }
    }

    pub(crate) fn info(&self, msg: &str, args: &[(&str, String)]) {
        (self.log)("INFO", msg, args)
    }

    pub(crate) fn warn(&self, msg: &str, args: &[(&str, String)]) {
        (self.log)("WARN", msg, args)
    }

    pub(crate) fn error(&self, msg: &str, args: &[(&str, String)]) {
        (self.log)("ERROR", msg, args)
    }

    pub(crate) fn csrf_token(&self, authz_id: &str) -> String {
        let mut m = Hmac::<Sha256>::new_from_slice(&self.secret).expect("any key");
        m.update(b"consent\x00");
        m.update(authz_id.as_bytes());
        b64url(&m.finalize().into_bytes())
    }

    /// `connLock`: serialises the state changes of one connection (and of
    /// an authorization, a code's family).
    pub(crate) async fn conn_lock(self: &Arc<Self>, id: &str) -> ConnGuard {
        let m = {
            let mut st = self.mu.lock().unwrap();
            let e = st.conn_locks.entry(id.to_string()).or_insert_with(|| (Arc::new(tokio::sync::Mutex::new(())), 0));
            e.1 += 1;
            e.0.clone()
        };
        let held = m.lock_owned().await;
        ConnGuard { g: self.clone(), id: id.to_string(), _held: held }
    }

    pub(crate) fn resource_metadata_url(&self) -> String {
        format!(
            "{}://{}/.well-known/oauth-protected-resource{}",
            self.resource.scheme, self.resource.host, self.resource.path
        )
    }

    pub(crate) fn secure_cookies(&self) -> bool {
        self.issuer.scheme == "https"
    }

    pub(crate) fn authz_cookie(&self) -> &'static str {
        if self.secure_cookies() { "__Host-aide_mcp_authz" } else { "aide_mcp_authz" }
    }

    /// `callerIP`.
    pub(crate) fn caller_ip(&self, r: &Req) -> String {
        let mut ip = client_ip(&r.remote);
        if !self.trusted_proxy(&ip) {
            return ip;
        }
        let joined: Vec<&str> = r.headers.get_all("x-forwarded-for").iter().map(|v| v.to_str().unwrap_or("")).collect();
        let joined = joined.join(",");
        let hops: Vec<&str> = joined.split(',').collect();
        for h in hops.iter().rev() {
            let Ok(a) = h.trim().parse::<IpAddr>() else { break };
            ip = unmap(a).to_string();
            if !self.trusted_proxy(&ip) {
                break;
            }
        }
        ip
    }

    fn trusted_proxy(&self, ip: &str) -> bool {
        let Ok(a) = ip.parse::<IpAddr>() else { return false };
        let a = unmap(a);
        self.trusted_proxies.iter().any(|(p, bits)| prefix_contains(*p, *bits, a))
    }

    /// Serves the gateway's endpoints; a request for a path that is not one
    /// comes back.
    #[allow(clippy::result_large_err)] // the request, given back as it came
    pub async fn serve<B>(
        self: &Arc<Self>,
        req: http::Request<B>,
        remote: String,
    ) -> Result<http::Response<web::Body>, http::Request<B>>
    where
        B: Body<Data = Bytes> + Send,
        B::Error: std::fmt::Display,
    {
        let path = req.uri().path().to_string();
        let method = req.method().clone();
        if let Some((id, receipt)) = hook_path(&path) {
            let Some(receipt) = receipt else {
                if method != Method::POST {
                    return Ok(web::boxed(method_not_allowed("POST")));
                }
                let (h, limit) = match self.hook_before_body(id, req.headers()) {
                    Ok(x) => x,
                    Err(r) => return Ok(web::boxed(r)),
                };
                let (parts, body) = req.into_parts();
                let body = read_capped(body, limit + 1).await;
                return Ok(web::boxed(self.handle_hook(h, limit, &parts.headers, body)));
            };
            if method != Method::GET && method != Method::HEAD {
                return Ok(web::boxed(method_not_allowed("GET, HEAD")));
            }
            return Ok(web::boxed(self.handle_hook_receipt(id, receipt, req.headers())));
        }
        let prm = "/.well-known/oauth-protected-resource";
        // (method or any, limit of what is read of the body)
        let route: Option<(Option<Method>, usize)> = match path.as_str() {
            "/.well-known/oauth-authorization-server"
            | "/oauth/authorize"
            | "/oauth/client.json"
            | "/oauth/consent/continue" => Some((Some(Method::GET), 0)),
            "/oauth/token" | "/oauth/revoke" => Some((Some(Method::POST), web::MAX_FORM + 1)),
            "/oauth/register" => Some((Some(Method::POST), crate::clients::MAX_CIMD_BYTES)),
            "/oauth/consent" => Some((None, web::MAX_FORM + 1)),
            p if p == format!("{prm}{}", self.resource.path) => Some((Some(Method::GET), 0)),
            p if p == self.resource.path => Some((None, crate::mcp::MAX_BODY + 1)),
            p if upload_id(p).is_some() => Some((Some(Method::PUT), 0)),
            p if wake_code_of(p).is_some() => Some((Some(Method::GET), 0)),
            _ => None,
        };
        let Some((want, limit)) = route else { return Err(req) };
        // An upload is PUT only; another method finds the relay's answer
        // for its /mcp/ paths (Go's mux: the most specific pattern that
        // takes the method).
        if upload_id(&path).is_some() && method != Method::PUT {
            return Err(req);
        }
        if path == "/oauth/consent" && method != Method::GET && method != Method::POST && method != Method::HEAD {
            return Ok(web::boxed(method_not_allowed("GET, HEAD, POST")));
        }
        if let Some(m) = &want
            && method != *m
            && !(*m == Method::GET && method == Method::HEAD)
        {
            let allow = if *m == Method::GET { "GET, HEAD" } else { m.as_str() };
            return Ok(web::boxed(method_not_allowed(allow)));
        }
        if let Some(code) = wake_code_of(&path) {
            return Ok(web::boxed(wake_page_answer(code)));
        }
        if let Some(id) = upload_id(&path) {
            let id = id.to_string();
            let (room, file) = match self.begin_upload(&id) {
                Ok(x) => x,
                Err(resp) => return Ok(web::boxed(resp)),
            };
            let body = read_capped(req.into_body(), room as usize + 1).await;
            return Ok(web::boxed(self.finish_upload(&id, room, file, body)));
        }
        let (parts, body) = req.into_parts();
        let body = if limit == 0 { Bytes::new() } else { read_limited(body, limit).await };
        let r = Req {
            method: parts.method,
            path: parts.uri.path().to_string(),
            raw_query: parts.uri.query().unwrap_or("").to_string(),
            headers: parts.headers,
            body,
            remote,
        };
        let resp = match path.as_str() {
            "/.well-known/oauth-authorization-server" => self.handle_as_metadata(),
            "/oauth/authorize" => self.handle_authorize(&r).await,
            "/oauth/token" => self.handle_token(&r).await,
            "/oauth/register" => self.handle_register(&r),
            "/oauth/revoke" => self.handle_revoke(&r).await,
            "/oauth/client.json" => self.handle_her_client(),
            "/oauth/consent" if r.method == Method::POST => self.handle_consent_action(&r).await,
            "/oauth/consent" => self.handle_consent_page(&r).await,
            "/oauth/consent/continue" => self.handle_consent_continue(&r).await,
            p if p == self.resource.path => {
                let too_big = r.body.len() > crate::mcp::MAX_BODY;
                self.serve_mcp(&r, too_big).await
            }
            _ => self.handle_prm(),
        };
        Ok(web::boxed(resp))
    }
}

/// `POST /hooks/{id}`, `GET /hooks/{id}/receipts/{receipt}`: the hook's id,
/// and the receipt's.
fn hook_path(path: &str) -> Option<(&str, Option<&str>)> {
    let rest = path.strip_prefix("/hooks/")?;
    let seg = |s: &str| !s.is_empty() && !s.contains('/');
    match rest.split_once('/') {
        None => seg(rest).then_some((rest, None)),
        Some((id, r)) => {
            let receipt = r.strip_prefix("receipts/")?;
            (seg(id) && seg(receipt)).then_some((id, Some(receipt)))
        }
    }
}

/// The code of `GET /wake/{code}`: one segment.
fn wake_code_of(path: &str) -> Option<&str> {
    path.strip_prefix("/wake/").filter(|c| !c.is_empty() && !c.contains('/'))
}

/// `handleWakePage`: the relay's page for a wake link (工单 #228), which
/// opens it in the Aide app. It reads nothing.
fn wake_page_answer(code: &str) -> Resp {
    if !crate::doorbells::wake_code(code) {
        let mut r = web::status_only(StatusCode::NOT_FOUND);
        *r.body_mut() = http_body_util::Full::new(Bytes::from_static(b"404 page not found\n"));
        let h = r.headers_mut();
        h.insert(http::header::CONTENT_TYPE, http::HeaderValue::from_static("text/plain; charset=utf-8"));
        h.insert("x-content-type-options", http::HeaderValue::from_static("nosniff"));
        return r;
    }
    let mut r = web::status_only(StatusCode::OK);
    *r.body_mut() = http_body_util::Full::new(Bytes::from(crate::doorbells::wake_page(code)));
    let h = r.headers_mut();
    h.insert(http::header::CONTENT_TYPE, http::HeaderValue::from_static("text/html; charset=utf-8"));
    h.insert(http::header::CACHE_CONTROL, http::HeaderValue::from_static("no-store"));
    h.insert("referrer-policy", http::HeaderValue::from_static("no-referrer"));
    h.insert(
        http::header::CONTENT_SECURITY_POLICY,
        http::HeaderValue::from_static("default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'"),
    );
    r
}

/// Go's ServeMux answer to a method a pattern does not take.
fn method_not_allowed(allow: &str) -> Resp {
    let mut r = web::status_only(StatusCode::METHOD_NOT_ALLOWED);
    *r.body_mut() = http_body_util::Full::new(Bytes::from_static(b"Method Not Allowed\n"));
    let h = r.headers_mut();
    h.insert(http::header::ALLOW, http::HeaderValue::from_str(allow).unwrap());
    h.insert(http::header::CONTENT_TYPE, http::HeaderValue::from_static("text/plain; charset=utf-8"));
    h.insert("x-content-type-options", http::HeaderValue::from_static("nosniff"));
    r
}

/// Reads at most limit bytes of a body (what a LimitReader gives).
async fn read_limited<B>(body: B, limit: usize) -> Bytes
where
    B: Body<Data = Bytes>,
{
    let mut out = Vec::new();
    let mut body = std::pin::pin!(body);
    while out.len() < limit {
        match body.frame().await {
            Some(Ok(f)) => {
                if let Ok(d) = f.into_data() {
                    let room = limit - out.len();
                    out.extend_from_slice(&d[..d.len().min(room)]);
                }
            }
            _ => break,
        }
    }
    Bytes::from(out)
}

/// The body, at most limit bytes of it, or why it broke off.
async fn read_capped<B>(body: B, limit: usize) -> Result<Bytes, String>
where
    B: Body<Data = Bytes>,
    B::Error: std::fmt::Display,
{
    let mut out = Vec::new();
    let mut body = std::pin::pin!(body);
    while out.len() < limit {
        match body.frame().await {
            Some(Ok(f)) => {
                if let Ok(d) = f.into_data() {
                    let room = limit - out.len();
                    out.extend_from_slice(&d[..d.len().min(room)]);
                }
            }
            Some(Err(e)) => return Err(e.to_string()),
            None => break,
        }
    }
    Ok(Bytes::from(out))
}

/// The id of a `PUT /mcp/upload/{id}` path.
fn upload_id(path: &str) -> Option<&str> {
    path.strip_prefix("/mcp/upload/").filter(|id| !id.is_empty() && !id.contains('/'))
}

fn client_ip(remote: &str) -> String {
    match remote.rsplit_once(':') {
        Some((h, _)) if !h.is_empty() => h.trim_start_matches('[').trim_end_matches(']').to_string(),
        _ => remote.to_string(),
    }
}

pub(crate) fn unmap(a: IpAddr) -> IpAddr {
    match a {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(IpAddr::V6(v6)),
        v4 => v4,
    }
}

pub(crate) fn prefix_contains(p: IpAddr, bits: u8, a: IpAddr) -> bool {
    match (p, a) {
        (IpAddr::V4(p), IpAddr::V4(a)) => {
            let bits = bits.min(32) as u32;
            let mask = if bits == 0 { 0 } else { u32::MAX << (32 - bits) };
            u32::from(p) & mask == u32::from(a) & mask
        }
        (IpAddr::V6(p), IpAddr::V6(a)) => {
            let bits = bits.min(128) as u32;
            let mask = if bits == 0 { 0 } else { u128::MAX << (128 - bits) };
            u128::from(p) & mask == u128::from(a) & mask
        }
        _ => false,
    }
}

/// A monotonic ULID, lowercased (`strings.ToLower(ulid.Make().String())`).
pub(crate) fn ulid_lower() -> String {
    static LAST: Mutex<(u64, u128)> = Mutex::new((0, 0));
    let ms = wall_ms() as u64;
    let mut last = LAST.lock().unwrap();
    let rand = if ms == last.0 {
        let mut inc = [0u8; 4];
        rand_core::RngCore::fill_bytes(&mut rand_core::OsRng, &mut inc);
        (last.1 + u32::from_le_bytes(inc) as u128 + 1) & ((1u128 << 80) - 1)
    } else {
        let b = random_bytes(10);
        b.iter().fold(0u128, |acc, x| acc << 8 | *x as u128)
    };
    *last = (ms, rand);
    let v: u128 = (ms as u128) << 80 | rand;
    const ALPHA: &[u8] = b"0123456789abcdefghjkmnpqrstvwxyz";
    let mut out = [0u8; 26];
    for (i, o) in out.iter_mut().enumerate() {
        let shift = 125 - 5 * i as i32;
        let idx = if shift >= 0 { (v >> shift) & 31 } else { (v << -shift) & 31 };
        *o = ALPHA[idx as usize];
    }
    String::from_utf8(out.to_vec()).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ulids_sort_and_look_as_go() {
        let a = ulid_lower();
        let b = ulid_lower();
        assert_eq!(a.len(), 26);
        assert!(a < b, "{a} {b}");
        assert!(a.starts_with('0'));
    }

    #[test]
    fn prefixes() {
        let p: IpAddr = "10.0.0.0".parse().unwrap();
        assert!(prefix_contains(p, 8, "10.2.3.4".parse().unwrap()));
        assert!(!prefix_contains(p, 8, "11.2.3.4".parse().unwrap()));
        assert_eq!(client_ip("[::1]:80"), "::1");
        assert_eq!(unmap("::ffff:1.2.3.4".parse().unwrap()).to_string(), "1.2.3.4");
    }
}
