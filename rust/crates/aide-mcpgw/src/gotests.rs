//! The Go gateway's own tests of what only time,
//! order or the gateway's insides show, as Rust ones. What the answers say
//! is compared with the Go gateway's elsewhere (aide-relay/tests/mcpgw.rs);
//! here a relay of the tests' own (Fake) stands in for the relay, and the
//! requests go straight to `Gateway::serve`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use aide_identity::pb::{Grant, RootChain, Signed};
use aide_identity::{SoftwareKey, client_id, sign};
use aide_proto::aide::relay::v1 as pb;
use base64::Engine;
use buffa::Message;
use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use sha2::{Digest, Sha256};

use crate::doorbells::CallCode;
use crate::gateway::{BoxFuture, Config, ErrorCode, Gateway, Relay, RelayError};
use crate::store::{
    Client, Connection, ConnectionFilter, Doorbell, Inbox, STATE_ACTIVE, STATE_EXPIRED, STATE_REVOKED, Store,
};
use crate::vault::Vault;

const OWNER: &str = "o_testtesttesttesttesttest";
const ACCOUNT: &str = "owner@example.com";
const PASSWORD: &str = "correct horse battery staple";
const REDIRECT: &str = "http://127.0.0.1:4321/callback";
const BASE: &str = "http://gw.test";
const MCP: &str = "/mcp/k3y";

/// The relay the gateway runs in, as the tests need it: it signs grants
/// for the owner's account and password, and keeps what it was told.
#[derive(Default)]
struct Fake {
    key: Mutex<Option<SoftwareKey>>,
    next: AtomicU64,
    /// The grants revoked, and how many times it was asked.
    revoked: Mutex<Vec<String>>,
    revokes: AtomicUsize,
    /// While set, revoking waits for it to be dropped.
    hold_revoke: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    /// What waits in each inbox, by the name it rings ("" the agent's).
    waiting: Mutex<HashMap<String, HashMap<String, usize>>>,
    /// The agents told active, and when.
    active: Mutex<Vec<(String, SystemTime)>>,
    /// The machines have no inbox yet: no hook event reaches them.
    no_inbox: AtomicBool,
}

impl Fake {
    fn put(&self, inbox: &str, name: &str) {
        *self.waiting.lock().unwrap().entry(inbox.into()).or_default().entry(name.into()).or_default() += 1;
    }
}

impl Relay for Fake {
    fn single_owner(&self) -> String {
        OWNER.into()
    }
    fn issue_grant(
        &self,
        account: String,
        password: String,
        client_key: Vec<u8>,
        label: String,
        custodian: String,
        _replaces: Vec<String>,
    ) -> BoxFuture<'_, Result<(Signed, Option<RootChain>), RelayError>> {
        Box::pin(async move {
            if account != ACCOUNT || password != PASSWORD {
                return Err(RelayError { code: ErrorCode::PermissionDenied, message: "wrong password".into() });
            }
            let n = self.next.fetch_add(1, Ordering::SeqCst);
            let grant = Grant {
                owner_id: OWNER.into(),
                grant_id: format!("g_{n:04}"),
                version: 1,
                client_id: client_id(&client_key),
                client_public_key: client_key,
                client_label: label,
                custodian,
                ..Default::default()
            };
            let mut key = self.key.lock().unwrap();
            let key = key.get_or_insert_with(SoftwareKey::generate);
            Ok((sign(&grant, key).unwrap(), None))
        })
    }
    fn revoke_grants(&self, _owner_id: &str, grant_ids: Vec<String>) -> Result<(), String> {
        self.revokes.fetch_add(1, Ordering::SeqCst);
        let hold = self.hold_revoke.lock().unwrap().take();
        if let Some(rx) = hold {
            let _ = rx.recv();
        }
        self.revoked.lock().unwrap().extend(grant_ids);
        Ok(())
    }
    fn set_grant_replaces(&self, _: &str, _: Vec<String>) -> Result<Option<Signed>, RelayError> {
        Ok(None)
    }
    fn rename_grant(&self, _: &str, _: &str, _: &str) -> Result<Option<Signed>, RelayError> {
        Ok(None)
    }
    fn client_active(&self, _owner_id: &str, client_id: &str, at: SystemTime) {
        self.active.lock().unwrap().push((client_id.into(), at));
    }
    fn is_agent(&self, _owner_id: &str, _inbox: &str) -> bool {
        true
    }
    fn inbox_waiting(&self, _owner_id: &str, inbox: &str) -> usize {
        self.waiting.lock().unwrap().get(inbox).map(|m| m.values().sum()).unwrap_or(0)
    }
    fn rings_waiting(&self, _owner_id: &str, inbox: &str) -> HashMap<String, usize> {
        self.waiting.lock().unwrap().get(inbox).cloned().unwrap_or_default()
    }
    fn hook_message_states(&self, _: &str, _: &[String]) -> HashMap<String, String> {
        HashMap::new()
    }
    fn deliver_hook_event(
        &self,
        _: &str,
        _: &str,
        _: &str,
        _: aide_proto::aide::inbox::v1::HookEvent,
    ) -> Result<(), RelayError> {
        if self.no_inbox.load(Ordering::SeqCst) {
            return Err(RelayError { code: ErrorCode::FailedPrecondition, message: "no inbox".into() });
        }
        Ok(())
    }
    fn connector(&self) -> aide_peer::relayconn::Connector {
        aide_peer::relayconn::Connector::InProcess(Arc::new(|| {
            Box::pin(async { Err(std::io::Error::other("no relay in these tests")) })
        }))
    }
}

/// An answer of the gateway's.
struct Answer {
    status: u16,
    headers: http::HeaderMap,
    body: String,
}

impl Answer {
    fn header(&self, name: &str) -> &str {
        self.headers.get(name).and_then(|v| v.to_str().ok()).unwrap_or("")
    }

    fn access_token(&self) -> String {
        let v: serde_json::Value = serde_json::from_str(&self.body).unwrap_or_default();
        v["access_token"].as_str().unwrap_or("").into()
    }

    /// The document a tool answered, from its SSE event.
    fn tool_doc(&self) -> serde_json::Value {
        let data = self.body.lines().find_map(|l| l.strip_prefix("data: ")).unwrap_or("{}");
        let v: serde_json::Value = serde_json::from_str(data).unwrap_or_default();
        serde_json::from_str(v["result"]["content"][0]["text"].as_str().unwrap_or("{}")).unwrap_or_default()
    }

    /// The JSON-RPC message of its first SSE event.
    fn rpc(&self) -> serde_json::Value {
        let data = self.body.lines().find_map(|l| l.strip_prefix("data: ")).unwrap_or("{}");
        serde_json::from_str(data).unwrap_or_default()
    }
}

/// The gateway, its relay and its clock (`fixture`).
struct Fx {
    g: Arc<Gateway>,
    relay: Arc<Fake>,
    /// Added to the wall clock, in milliseconds.
    skew: Arc<AtomicI64>,
    logs: Arc<Mutex<Vec<String>>>,
    _dir: tempfile::TempDir,
}

fn fixture(trace: &[&str]) -> Fx {
    fixture_with(|c| c.trace = trace.iter().map(|s| s.to_string()).collect())
}

/// A gateway whose configuration tweak changes.
fn fixture_with(tweak: impl FnOnce(&mut Config)) -> Fx {
    fixture_in(tempfile::tempdir().unwrap(), Arc::new(Fake::default()), tweak)
}

/// A gateway on the stores in dir (a relay restarted: the same ones).
fn fixture_in(dir: tempfile::TempDir, relay: Arc<Fake>, tweak: impl FnOnce(&mut Config)) -> Fx {
    let skew = Arc::new(AtomicI64::new(0));
    let clock = skew.clone();
    let logs = Arc::new(Mutex::new(Vec::new()));
    let log = logs.clone();
    let mut cfg = Config {
        issuer: BASE.into(),
        resource_url: format!("{BASE}{MCP}"),
        relay: relay.clone(),
        store: Store::open(&dir.path().join("mcp.db")).unwrap(),
        vault: Vault::key_file(&dir.path().join("mcp-vault.key"), true).unwrap(),
        verified_clients: None,
        log: Arc::new(move |level: &str, msg: &str, args: &[(&str, String)]| {
            let mut line = format!("{level} {msg}");
            for (k, v) in args {
                line += &format!(" {k}={v}");
            }
            log.lock().unwrap().push(line);
        }),
        trusted_proxies: vec![],
        csrf_key: vec![],
        now: Some(Arc::new(move || crate::gateway::wall_ms() + clock.load(Ordering::SeqCst))),
        webhooks: crate::fetch::Allowed::Any,
        wake_page: String::new(),
        trace: vec![],
    };
    tweak(&mut cfg);
    let g = Gateway::new(cfg).unwrap();
    Fx { g, relay, skew, logs, _dir: dir }
}

fn enc(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn query_of<'a>(url: &'a str, key: &str) -> &'a str {
    let q = url.split_once('?').map(|(_, q)| q).unwrap_or("");
    q.split('&').find_map(|kv| kv.strip_prefix(&format!("{key}="))).unwrap_or("")
}

const FORM: (&str, &str) = ("content-type", "application/x-www-form-urlencoded");
const VERIFIER: &str = "vvvvvvvvvvvvvvvvvvvvvvvvvvvvvvvvvvvvvvvvvvv";

/// A held answer: its body, read as it comes.
type Held = http::Response<crate::web::Body>;

impl Fx {
    fn later(&self, ms: i64) {
        self.skew.fetch_add(ms, Ordering::SeqCst);
    }

    async fn send(&self, method: &str, path: &str, headers: &[(&str, &str)], body: &str) -> Held {
        let mut b = http::Request::builder().method(method).uri(path).header("host", "gw.test");
        for (k, v) in headers {
            b = b.header(*k, *v);
        }
        let req = b.body(Full::new(Bytes::from(body.to_string()))).unwrap();
        match self.g.serve(req, "127.0.0.1:5000".into()).await {
            Ok(r) => r,
            Err(_) => panic!("{method} {path}: not the gateway's"),
        }
    }

    async fn ask(&self, method: &str, path: &str, headers: &[(&str, &str)], body: &str) -> Answer {
        let r = self.send(method, path, headers, body).await;
        let (parts, body) = r.into_parts();
        let body = body.collect().await.map(|b| b.to_bytes()).unwrap_or_default();
        Answer { status: parts.status.as_u16(), headers: parts.headers, body: String::from_utf8_lossy(&body).into() }
    }

    async fn register(&self) -> String {
        let a = self
            .ask(
                "POST",
                "/oauth/register",
                &[("content-type", "application/json")],
                &format!(r#"{{"client_name":"Test","redirect_uris":["{REDIRECT}"]}}"#),
            )
            .await;
        assert_eq!(a.status, 201, "{}", a.body);
        let v: serde_json::Value = serde_json::from_str(&a.body).unwrap();
        v["client_id"].as_str().unwrap().into()
    }

    /// What a client asks to be connected with, returning to redirect.
    fn authorize_path(client: &str, redirect: &str) -> String {
        let ch = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(VERIFIER.as_bytes()));
        format!(
            "/oauth/authorize?response_type=code&client_id={}&redirect_uri={}&code_challenge={ch}&code_challenge_method=S256&state=st&resource={}",
            enc(client),
            enc(redirect),
            enc(&format!("{BASE}{MCP}"))
        )
    }

    /// The owner connects client on the consent page: the code it gets.
    async fn consent_code(&self, client: &str) -> String {
        let to = self.consent(client, REDIRECT, &[]).await;
        let code = query_of(&to, "code").to_string();
        assert!(!code.is_empty(), "continue: {to:?}");
        code
    }

    /// The owner connects client on the consent page, with more headers on
    /// each request: where the browser goes in the end.
    async fn consent(&self, client: &str, redirect: &str, more: &[(&str, &str)]) -> String {
        let a = self.ask("GET", &Self::authorize_path(client, redirect), more, "").await;
        let id = query_of(a.header("location"), "id").to_string();
        assert!(!id.is_empty(), "authorize: {} {}", a.status, a.body);
        let cookie = format!("aide_mcp_authz={id}");
        let mut h = vec![("cookie", cookie.as_str())];
        h.extend_from_slice(more);
        let page = self.ask("GET", &format!("/oauth/consent?id={id}"), &h, "").await;
        let csrf = page.body.split("name=\"csrf\" value=\"").nth(1).and_then(|r| r.split('"').next()).unwrap();
        let form = format!("id={id}&csrf={csrf}&action=connect&account={}&password={}", enc(ACCOUNT), enc(PASSWORD));
        self.ask("POST", "/oauth/consent", &[&h[..], &[FORM]].concat(), &form).await;
        let a = self.ask("GET", &format!("/oauth/consent/continue?id={id}"), &h, "").await;
        a.header("location").into()
    }

    /// The app exchanges its code.
    async fn exchange(&self, client: &str, code: &str) -> Answer {
        let form = format!(
            "grant_type=authorization_code&code={code}&redirect_uri={}&client_id={client}&code_verifier={VERIFIER}&resource={}",
            enc(REDIRECT),
            enc(&format!("{BASE}{MCP}"))
        );
        self.ask("POST", "/oauth/token", &[FORM], &form).await
    }

    /// `connectApp`: an app registered and connected, its access token,
    /// and its connection.
    async fn connect(&self) -> (String, Connection) {
        let client = self.register().await;
        let code = self.consent_code(&client).await;
        let a = self.exchange(&client, &code).await;
        assert_eq!(a.status, 200, "{}", a.body);
        let conns = self
            .g
            .db
            .list_connections(&ConnectionFilter { states: vec![STATE_ACTIVE.into()], ..Default::default() })
            .unwrap();
        let c = conns.into_iter().filter(|c| c.client_id == client).max_by_key(|c| c.created_at).unwrap();
        (a.access_token(), c)
    }

    fn live(&self, id: &str) -> bool {
        self.g.db.get_connection(id).unwrap().unwrap().live()
    }

    /// What the MCP endpoint answers a ping with token.
    async fn ping(&self, token: &str) -> u16 {
        self.rpc(token, "", &[], r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#).await.status
    }

    /// The gateway's database, to make its store fail.
    fn sql(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(self._dir.path().join("mcp.db")).unwrap()
    }

    fn mcp_headers<'a>(auth: &'a str, version: &'a str) -> Vec<(&'a str, &'a str)> {
        let mut h = vec![
            ("authorization", auth),
            ("content-type", "application/json"),
            ("accept", "application/json, text/event-stream"),
        ];
        if !version.is_empty() {
            h.push(("mcp-protocol-version", version));
        }
        h
    }

    /// A JSON-RPC body POSTed to the MCP endpoint, at version ("" none).
    async fn rpc(&self, token: &str, version: &str, extra: &[(&str, &str)], body: &str) -> Answer {
        let auth = format!("Bearer {token}");
        let mut h = Self::mcp_headers(&auth, version);
        h.extend_from_slice(extra);
        self.ask("POST", MCP, &h, body).await
    }

    async fn call(&self, token: &str, tool: &str, args: &str) -> serde_json::Value {
        let body = format!(
            r#"{{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{{"name":"{tool}","arguments":{args}}}}}"#
        );
        self.rpc(token, "", &[], &body).await.tool_doc()
    }

    /// A listen on uris, held open; what it is told comes on the channel.
    async fn listen(&self, token: &str, uris: &[String]) -> Listening {
        let auth = format!("Bearer {token}");
        let mut h = Self::mcp_headers(&auth, "2026-07-28");
        h.push(("mcp-method", "subscriptions/listen"));
        let subs = serde_json::to_string(uris).unwrap();
        let body = format!(
            r#"{{"jsonrpc":"2.0","id":7,"method":"subscriptions/listen","params":{{"_meta":{{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{{}}}},"notifications":{{"resourceSubscriptions":{subs}}}}}}}"#
        );
        let r = self.send("POST", MCP, &h, &body).await;
        assert_eq!(r.status(), 200);
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let mut body = r.into_body();
        let task = tokio::spawn(async move {
            let mut buf = String::new();
            while let Some(Ok(f)) = body.frame().await {
                let Ok(data) = f.into_data() else { continue };
                buf += &String::from_utf8_lossy(&data);
                while let Some(i) = buf.find("\n\n") {
                    let event: String = buf.drain(..i + 2).collect();
                    if let Some(d) = event.lines().find_map(|l| l.strip_prefix("data: ")) {
                        let v: serde_json::Value = serde_json::from_str(d).unwrap_or_default();
                        if v["method"] == "notifications/resources/updated" {
                            let _ = tx.send((v["params"]["_meta"]["aide/ring"].clone(), std::time::Instant::now()));
                        }
                    }
                }
            }
        });
        Listening { rings: rx, task }
    }

    fn subscribed(&self, c: &Connection, name: &str) -> bool {
        matches!(self.g.push_status(c, name).get("subscribed"), Some(crate::goval::Val::Bool(true)))
    }
}

/// A listen held open, and the rings it was told.
struct Listening {
    rings: tokio::sync::mpsc::UnboundedReceiver<(serde_json::Value, std::time::Instant)>,
    task: tokio::task::JoinHandle<()>,
}

impl Listening {
    async fn next(&mut self, what: &str) -> (serde_json::Value, std::time::Instant) {
        tokio::time::timeout(Duration::from_secs(5), self.rings.recv())
            .await
            .unwrap_or_else(|_| panic!("timed out waiting for {what}"))
            .unwrap()
    }

    /// Nothing more is told within d.
    async fn quiet(&mut self, d: Duration, what: &str) {
        if let Ok(Some(r)) = tokio::time::timeout(d, self.rings.recv()).await {
            panic!("{what}: {r:?}");
        }
    }

    fn close(self) {
        self.task.abort();
    }
}

async fn eventually(what: &str, mut cond: impl FnMut() -> bool) {
    for _ in 0..1000 {
        if cond() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out waiting for {what}");
}

/// `TestTraceLogsWhatCallersSend`: AIDE_MCP_TRACE logs what a connection's
/// MCP requests carry besides the call, never its token, addresses or
/// arguments.
#[tokio::test(flavor = "multi_thread")]
async fn trace_logs_what_callers_send() {
    let f = fixture(&["a1", OWNER]);
    let (token, _) = f.connect().await;
    let init = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"grok-bot","version":"1.2"},"_meta":{"bot":"tech-demos"}}}"#;
    let extra = [("x-forwarded-for", "203.0.113.9"), ("x-bot-id", "bot_42")];
    f.rpc(&token, "", &extra, init).await;
    let call = r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"aide_status","arguments":{"secret":"do-not-log"}}}"#;
    f.rpc(&token, "", &extra, call).await;
    let out = f.logs.lock().unwrap().join("\n");
    for want in ["mcp trace", "grok-bot", "tech-demos", "X-Bot-Id", "bot_42", "aide_status", "argumentNames"] {
        assert!(out.contains(want), "the trace lacks {want:?}: {out}");
    }
    for never in [token.as_str(), "203.0.113.9", "do-not-log"] {
        assert!(!out.contains(never), "the trace logged {never:?}: {out}");
    }

    // A connection it doesn't name: nothing.
    let f = fixture(&["mc_someoneelse"]);
    let (token, _) = f.connect().await;
    f.rpc(&token, "", &[], init).await;
    assert!(!f.logs.lock().unwrap().iter().any(|l| l.contains("mcp trace")));
}

/// `TestG01RevokedAgentEndsItsConnection`: the owner revoking an MCP agent
/// in the app (the relay tells the gateway, Forget) ends its connection,
/// its key destroyed and its tokens refused.
#[tokio::test(flavor = "multi_thread")]
async fn a_revoked_agent_ends_its_connection() {
    let f = fixture(&[]);
    let (token, conn) = f.connect().await;
    assert_eq!(f.rpc(&token, "", &[], r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#).await.status, 200);
    f.g.forget(OWNER, &crate::connections::agent_id(&conn));
    let live = || f.g.db.get_connection(&conn.id).unwrap().unwrap().live();
    eventually("the revoked agent's connection to end", || !live()).await;
    let c = f.g.db.get_connection(&conn.id).unwrap().unwrap();
    assert_eq!((c.state.as_str(), c.sealed_key.is_none()), (STATE_REVOKED, true));
    assert_eq!(f.rpc(&token, "", &[], r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#).await.status, 401);
    // The connection is recorded ended before its grant is revoked at the
    // relay (工单 #239 G-03), so that comes a moment later.
    eventually("the revoked agent's grant to be revoked at the relay", || {
        f.relay.revoked.lock().unwrap().contains(&conn.grant_id)
    })
    .await;
}

/// `TestG239CloseWaitsForARevokedAgentsEnd`: the connection a revocation
/// ends is ended within the gateway's life: Close waits for it, and nothing
/// starts after.
#[tokio::test(flavor = "multi_thread")]
async fn close_waits_for_a_revoked_agents_end() {
    let f = fixture(&[]);
    let (_, first) = f.connect().await;
    let (_, second) = f.connect().await;
    let (release, held) = std::sync::mpsc::channel::<()>();
    *f.relay.hold_revoke.lock().unwrap() = Some(held);
    let before = f.relay.revokes.load(Ordering::SeqCst);
    f.g.forget(OWNER, &crate::connections::agent_id(&first));
    eventually("the revocation to begin", || f.relay.revokes.load(Ordering::SeqCst) > before).await;
    let g = f.g.clone();
    let mut closed = tokio::spawn(async move { g.close().await });
    assert!(
        tokio::time::timeout(Duration::from_millis(200), &mut closed).await.is_err(),
        "Close returned while a revoked agent's connection was being ended"
    );
    drop(release);
    closed.await.unwrap();
    assert!(!f.g.db.get_connection(&first.id).unwrap().unwrap().live());
    f.g.forget(OWNER, &crate::connections::agent_id(&second));
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(f.g.db.get_connection(&second.id).unwrap().unwrap().live(), "a closed gateway ended a connection");
}

/// `sweepLimits`: what the gateway keeps in memory goes in time: the
/// registrations it counted an hour on, and a connection's key past its
/// time (it is unsealed again when needed).
#[tokio::test(flavor = "multi_thread")]
async fn the_sweep_forgets_what_memory_keeps() {
    let f = fixture(&[]);
    let (token, conn) = f.connect().await;
    {
        let st = f.g.mu.lock().unwrap();
        assert!(st.keys.contains_key(&conn.id) && !st.dcr.is_empty());
    }
    f.g.sweep_limits();
    assert!(f.g.mu.lock().unwrap().keys.contains_key(&conn.id), "a key in its time is kept");
    f.later(crate::gateway::KEY_CACHE_TTL + 1000);
    f.g.sweep_limits();
    assert!(!f.g.mu.lock().unwrap().keys.contains_key(&conn.id), "a key past its time is kept");
    // The connection works on.
    let ping = r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;
    assert_eq!(f.rpc(&token, "", &[], ping).await.status, 200);
    assert!(!f.g.mu.lock().unwrap().dcr.is_empty(), "registrations within the hour are counted");
    f.later(3_600_000);
    f.g.sweep_limits();
    assert!(f.g.mu.lock().unwrap().dcr.is_empty(), "registrations an hour ago are still counted");
}

/// `TestCallsKeepTheConnectionOnline`, `TestPingKeepsOnline`: the token
/// taken, and any request of a connection after, a ping too, tell the
/// relay the agent is active, then.
#[tokio::test(flavor = "multi_thread")]
async fn calls_keep_the_connection_online() {
    let f = fixture(&[]);
    let (token, conn) = f.connect().await;
    let agent = crate::connections::agent_id(&conn);
    let told = |after: SystemTime| f.relay.active.lock().unwrap().iter().any(|(id, at)| *id == agent && *at >= after);
    assert!(told(SystemTime::now() - Duration::from_secs(60)), "the token taken tells the relay");
    f.later(10 * 60 * 1000);
    let at = UNIX_EPOCH + Duration::from_millis((crate::gateway::wall_ms() + 10 * 60 * 1000 - 1000) as u64);
    assert!(!told(at));
    f.rpc(&token, "", &[], r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#).await;
    assert!(told(at), "a ping tells the relay");
}

/// `TestOwnerGoneForgetsConnectionsAndDoorbells`: an owner the server forgot
/// (it started over, or erased everything): its connections end, and their
/// inboxes and its doorbells go; another owner's stay.
#[tokio::test(flavor = "multi_thread")]
async fn an_owner_gone_takes_its_connections_and_doorbells() {
    let f = fixture(&[]);
    let now = f.g.now();
    for (id, owner) in [("mc_1", "o_x"), ("mc_2", "o_y")] {
        let c = Connection {
            id: id.into(),
            account_id: "a1".into(),
            owner_id: owner.into(),
            state: STATE_ACTIVE.into(),
            created_at: now,
            ..Default::default()
        };
        f.g.db.put_connection(&c).unwrap();
        f.g.db
            .put_inbox(&Inbox {
                connection_id: id.into(),
                sealed_key: b"k".to_vec(),
                updated_at: now,
                ..Default::default()
            })
            .unwrap();
        let d = Doorbell {
            owner_id: owner.into(),
            inbox: "c_bot".into(),
            url: "https://bot.example/hook".into(),
            sealed_secret: b"s".to_vec(),
            updated_at: now,
            ..Default::default()
        };
        f.g.db.put_doorbell(&d).unwrap();
    }
    f.g.owner_gone("o_x").await;
    assert!(!f.g.db.get_connection("mc_1").unwrap().unwrap().live());
    assert!(f.g.db.get_inbox("mc_1").unwrap().is_none(), "its inbox is kept");
    assert!(f.g.db.list_doorbells("o_x", "").unwrap().is_empty(), "its doorbells are kept");
    assert!(f.g.db.get_connection("mc_2").unwrap().unwrap().live());
    assert!(f.g.db.get_inbox("mc_2").unwrap().is_some(), "another owner's inbox went");
    assert_eq!(f.g.db.list_doorbells("o_y", "").unwrap().len(), 1);
}

/// `TestInboxPush`: an agent that keeps a listen open on its own inbox
/// hears of a message within moments of it landing (工单 #281 B): the
/// ring's body, never what the message says. What already waits is told
/// as the listen opens; another agent's inbox is refused; a burst is one
/// push, told how many wait; the loop tells only what is new, and again
/// 15 minutes on; and once the listen goes, nothing more.
#[tokio::test(flavor = "multi_thread")]
async fn the_inbox_is_pushed() {
    let f = fixture(&[]);
    let (token, conn) = f.connect().await;
    let inbox = crate::connections::agent_id(&conn);
    let status = f.call(&token, "aide_status", "{}").await;
    let uri = status["messages"]["push"]["uri"].as_str().unwrap().to_string();
    assert_eq!(uri, format!("aide://inbox/{inbox}"), "the push address is the agent's own inbox");
    let put = |name: &str| {
        f.relay.put(&inbox, name);
        let at = std::time::Instant::now();
        f.g.on_message(OWNER, &inbox, if name.is_empty() { None } else { Some(name) });
        at
    };

    // Another's inbox: refused.
    let refused = f.rpc(
        &token,
        "2026-07-28",
        &[("mcp-method", "subscriptions/listen")],
        r#"{"jsonrpc":"2.0","id":7,"method":"subscriptions/listen","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}},"notifications":{"resourceSubscriptions":["aide://inbox/c_someoneelse"]}}}"#,
    )
    .await;
    assert!(refused.rpc()["error"].is_object(), "{}", refused.body);
    assert!(!f.subscribed(&conn, ""));

    // A message waits before it listens: told as it opens.
    put("");
    let mut l = f.listen(&token, std::slice::from_ref(&uri)).await;
    let (ring, _) = l.next("what waited, told on listening").await;
    assert_eq!(ring["type"], "aide.message", "{ring}");
    assert_eq!(ring["waiting"], 1, "{ring}");
    assert!(ring["text"].as_str().unwrap().contains("message_list"), "{ring}");
    assert!(f.subscribed(&conn, ""));

    // A new message: pushed within moments (after the 2 s gap since the
    // last push, at most).
    tokio::time::sleep(Duration::from_secs(2)).await;
    let sent = put("");
    let (ring, at) = l.next("a push for a new message").await;
    assert!(at - sent < Duration::from_secs(1), "pushed {:?} after the message landed", at - sent);
    assert_eq!(ring["waiting"], 2, "{ring}");

    // A burst: one push, after the gap, telling how many.
    put("");
    put("");
    put("");
    let (ring, _) = l.next("the burst's push").await;
    assert_eq!(ring["waiting"], 5, "{ring}");
    l.quiet(Duration::from_millis(2500), "a burst of three pushed more than once").await;

    // Nothing new: nothing pushed by the loop.
    f.g.push_again_due();
    l.quiet(Duration::from_millis(2200), "the loop pushed with nothing new").await;
    // A message that came with no hook (another node took it in): the
    // loop tells it.
    f.relay.put(&inbox, "");
    f.g.push_again_due();
    let (ring, _) = l.next("the loop's push").await;
    assert_eq!(ring["waiting"], 6, "{ring}");
    // Still waiting 15 minutes on: told again, as rings are.
    f.later(16 * 60 * 1000);
    f.g.push_again_due();
    l.next("the push again after 15 minutes").await;

    // Reading the inbox says how many wait, and nothing of what.
    let read = |u: &str| format!(r#"{{"jsonrpc":"2.0","id":3,"method":"resources/read","params":{{"uri":"{u}"}}}}"#);
    let a = f.rpc(&token, "", &[], &read(&uri)).await;
    assert!(a.rpc()["result"]["contents"][0]["text"].as_str().unwrap_or("").contains(r#""waiting":6"#), "{}", a.body);
    let a = f.rpc(&token, "", &[], &read("aide://inbox/c_someoneelse")).await;
    assert!(a.rpc()["error"].is_object(), "reading another's inbox: {}", a.body);

    // The listen gone: no more pushes, and aide_status says so.
    let mut rings = std::mem::replace(&mut l.rings, tokio::sync::mpsc::unbounded_channel().1);
    l.close();
    eventually("the subscription to end", || !f.subscribed(&conn, "")).await;
    put("");
    tokio::time::sleep(Duration::from_millis(2500)).await;
    assert!(rings.try_recv().is_err(), "pushed after the listen went");
    assert_eq!(f.call(&token, "aide_status", "{}").await["messages"]["push"]["subscribed"], false);
}

/// `TestInboxPushNames`: a name under an agent subscribes to its own
/// messages: a message to it is pushed to it and to the agent's own
/// subscription.
#[tokio::test(flavor = "multi_thread")]
async fn a_name_is_pushed_its_own() {
    let f = fixture(&[]);
    let (token, conn) = f.connect().await;
    let inbox = crate::connections::agent_id(&conn);
    let own = format!("aide://inbox/{inbox}");
    let mut l = f.listen(&token, &[own.clone(), format!("{own}?as=tech-demos")]).await;
    eventually("both subscribed", || f.subscribed(&conn, "") && f.subscribed(&conn, "tech-demos")).await;
    f.relay.put(&inbox, "tech-demos");
    f.g.on_message(OWNER, &inbox, Some("tech-demos"));
    let (a, _) = l.next("a push").await;
    let (b, _) = l.next("a second push").await;
    assert!(
        [&a, &b].iter().any(|r| r["as"] == "tech-demos" && r["waiting"] == 1),
        "the name's push must name it: {a} {b}"
    );
    assert!(crate::push::parse_inbox_uri(&format!("aide://inbox/c_x?as={}", "x".repeat(80))).is_err());
    l.close();
}

/// `TestInboxPushOlderClient`: an older client's subscription would live in
/// a session this gateway doesn't keep: refused, saying what works.
#[tokio::test(flavor = "multi_thread")]
async fn an_older_client_is_told_what_works() {
    let f = fixture(&[]);
    let (token, conn) = f.connect().await;
    let uri = format!("aide://inbox/{}", crate::connections::agent_id(&conn));
    let a = f
        .rpc(
            &token,
            "2025-11-25",
            &[],
            &format!(r#"{{"jsonrpc":"2.0","id":4,"method":"resources/subscribe","params":{{"uri":"{uri}"}}}}"#),
        )
        .await;
    let msg = a.rpc()["error"]["message"].as_str().unwrap_or("").to_string();
    assert!(msg.contains("2026-07-28"), "an older client's subscription: {}", a.body);
    assert!(!f.subscribed(&conn, ""));
}

/// What a webhook runs as it answers.
type During = Arc<Mutex<Option<Box<dyn FnMut() + Send>>>>;

/// A webhook on this computer.
#[derive(Clone)]
struct Hook {
    url: String,
    rings: Arc<AtomicUsize>,
    during: During,
    /// What it answers.
    status: Arc<AtomicUsize>,
    /// The Authorization of each ring, "" for none.
    auth: Arc<Mutex<Vec<String>>>,
}

/// A webhook on this computer, counting its rings.
async fn webhook() -> (String, Arc<AtomicUsize>) {
    let h = hook().await;
    (h.url, h.rings)
}

/// A webhook on this computer that runs what `during` holds as it answers.
async fn hook() -> Hook {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let ln = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let hook = Hook {
        url: format!("http://{}/hook", ln.local_addr().unwrap()),
        rings: Arc::default(),
        during: Arc::default(),
        status: Arc::new(AtomicUsize::new(200)),
        auth: Arc::default(),
    };
    let of = hook.clone();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = ln.accept().await {
            let of = of.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut b = [0u8; 4096];
                // The head, then the body its length says.
                loop {
                    let Ok(k) = s.read(&mut b).await else { return };
                    if k == 0 {
                        return;
                    }
                    buf.extend_from_slice(&b[..k]);
                    let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") else { continue };
                    let head = String::from_utf8_lossy(&buf[..i]).to_ascii_lowercase();
                    let len = head
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length:"))
                        .and_then(|v| v.trim().parse::<usize>().ok())
                        .unwrap_or(0);
                    if buf.len() >= i + 4 + len {
                        let auth = head.lines().find_map(|l| l.strip_prefix("authorization:")).unwrap_or("");
                        of.auth.lock().unwrap().push(auth.trim().into());
                        break;
                    }
                }
                of.rings.fetch_add(1, Ordering::SeqCst);
                if let Some(f) = of.during.lock().unwrap().as_mut() {
                    f();
                }
                let status = of.status.load(Ordering::SeqCst);
                let answer = format!("HTTP/1.1 {status} x\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                let _ = s.write_all(answer.as_bytes()).await;
            });
        }
    });
    hook
}

/// `ringFixture`: a doorbell for the agent c_bot at a webhook here, and a
/// message waiting for it.
async fn ring_fixture() -> (Fx, Doorbell, Arc<AtomicUsize>) {
    let f = fixture(&[]);
    let (url, rings) = webhook().await;
    let mut d =
        Doorbell { owner_id: OWNER.into(), inbox: "c_bot".into(), url, updated_at: f.g.now(), ..Default::default() };
    d.sealed_secret = f.g.seal_doorbell_secret(&d, b"secret");
    f.g.db.put_doorbell(&d).unwrap();
    f.relay.put("c_bot", "");
    (f, d, rings)
}

/// `TestGL01AQuietedRingRingsNoMore`: a ring that waited for its minute
/// when the doorbell was cleared (ClearWake, then set again) rings no more:
/// the ringing a new message starts is the one that rings, once.
#[tokio::test(flavor = "multi_thread")]
async fn a_quieted_ring_rings_no_more() {
    let (f, d, rings) = ring_fixture().await;
    let key = f.g.rang_at(&d.owner_id, &d.inbox, &d.name, f.g.now() - 60_000 + 300);
    f.g.ring_soon_for(&key); // waits 300 ms for its minute
    f.g.quiet_for(&key); // ClearWake
    f.g.ring_soon_for(&key); // a new message
    eventually("the new message's ring", || rings.load(Ordering::SeqCst) == 1).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(rings.load(Ordering::SeqCst), 1, "rang more than once within a minute");
}

/// `TestG02OwedRingsSurviveARestart`: a ring a doorbell owes (here the one
/// 15 minutes after a ring the webhook failed) still rings after the relay
/// restarted.
#[tokio::test(flavor = "multi_thread")]
async fn owed_rings_survive_a_restart() {
    let (f, mut d, rings) = ring_fixture().await;
    let now = f.g.now();
    d.last_ring_at = now - 5 * 60_000;
    d.last_status = 503;
    d.failing = "the webhook failed (503)".into();
    d.fail_step = "http".into();
    d.failures = 1;
    f.g.db.put_doorbell(&d).unwrap();

    // The relay restarts: a gateway on the same stores, its ringer new.
    let Fx { g, relay, skew, _dir: dir, .. } = f;
    g.close().await;
    drop(g);
    let f2 = fixture_in(dir, relay, |_| ());
    f2.skew.store(skew.load(Ordering::SeqCst), Ordering::SeqCst);
    assert!(!f2.g.ringing(OWNER, "c_bot", ""));
    f2.g.recall_rings();
    assert!(f2.g.ringing(OWNER, "c_bot", ""), "the owed ring recalled");
    f2.later(10 * 60_000);
    f2.g.ring_again_due();
    eventually("the owed ring", || rings.load(Ordering::SeqCst) == 1).await;
}

/// `TestGL03AnEndedConnectionsInboxGoes`: an inbox made again for an ended
/// connection (a tool call under way when it ended) goes at the sweep.
#[tokio::test(flavor = "multi_thread")]
async fn an_ended_connections_inbox_goes() {
    let f = fixture(&[]);
    let (_, conn) = f.connect().await;
    f.g.inbox(&conn).await.unwrap();
    let in_flight = conn.clone();
    f.g.end_connection(&conn.id, STATE_REVOKED, "disconnected by the app").await.unwrap();
    f.g.identity(&in_flight).await.unwrap();
    (f.g.inbox_registered(&conn.id))("poll");
    assert!(f.g.db.get_inbox(&conn.id).unwrap().is_some(), "the inbox was not made again: the test shows nothing");
    f.g.db.sweep(f.g.now()).unwrap();
    assert!(f.g.db.get_inbox(&conn.id).unwrap().is_none(), "an ended connection's inbox outlives the sweep");
}

/// `TestGL02ALateAnswerOfAReplacedDoorbell`: a late answer from a
/// doorbell's earlier webhook (the owner set another since, or cleared it)
/// neither stops the new one's ringing nor is listed.
#[tokio::test(flavor = "multi_thread")]
async fn a_late_answer_of_a_replaced_doorbell() {
    let (f, mut d, _) = ring_fixture().await;
    let stale = d.clone();
    // The owner sets another webhook; its check marked what waits as rung.
    f.later(1000);
    d.url += "/new";
    d.updated_at = f.g.now();
    f.g.db.put_doorbell(&d).unwrap();
    f.g.tried(&d);
    f.later(1000);
    f.g.rang(stale, "", 401, None);
    assert!(f.g.ringing(&d.owner_id, &d.inbox, &d.name), "the new webhook's ringing stopped");
    let cur = f.g.db.get_doorbell(&d.owner_id, &d.inbox, &d.name).unwrap().unwrap();
    assert_eq!(cur.broken, "", "the new webhook: {cur:?}");
    assert!(f.g.db.list_rings(&d.owner_id, &d.inbox, &d.name).unwrap().is_empty(), "the earlier answer is listed");
    // Cleared: nothing is left behind.
    f.g.clear_wake(&d.owner_id, &d.inbox, &d.name).unwrap();
    f.g.rang(d.clone(), "", 503, None);
    assert!(f.g.db.list_rings(&d.owner_id, &d.inbox, &d.name).unwrap().is_empty(), "a cleared doorbell's rings");
}

/// `TestG239CheckOfAChangedDoorbellLeavesNoRing`: a check of a doorbell
/// cleared, or set again, while it rang lists no ring of its own and marks
/// nothing as rung.
#[tokio::test(flavor = "multi_thread")]
async fn a_check_of_a_changed_doorbell_leaves_no_ring() {
    let f = Arc::new(fixture(&[]));
    let Hook { url, rings: rang, during, .. } = hook().await;
    let put = |f: &Fx, url: &str| {
        let mut d = Doorbell {
            owner_id: OWNER.into(),
            inbox: "c_bot".into(),
            url: url.into(),
            updated_at: f.g.now(),
            ..Default::default()
        };
        d.sealed_secret = f.g.seal_doorbell_secret(&d, b"secret");
        f.g.db.put_doorbell(&d).unwrap();
    };
    f.relay.put("c_bot", "");
    let no_ring = |f: &Fx, what: &str| {
        assert!(f.g.db.list_rings(OWNER, "c_bot", "").unwrap().is_empty(), "{what}: rings listed");
        assert!(!f.g.ringing(OWNER, "c_bot", ""), "{what}: what waits is marked rung");
    };

    // Cleared while it was checked.
    put(&f, &url);
    let g = f.clone();
    *during.lock().unwrap() = Some(Box::new(move || g.g.db.delete_doorbell(OWNER, "c_bot", "").unwrap()));
    let _ = f.g.check_wake(OWNER, "c_bot", "").await;
    assert_eq!(rang.load(Ordering::SeqCst), 1, "the check reached the webhook");
    no_ring(&f, "cleared");

    // Set again, to another webhook, while it was checked.
    put(&f, &url);
    let (g, again) = (f.clone(), format!("{url}/new"));
    *during.lock().unwrap() = Some(Box::new(move || {
        g.later(1000);
        put(&g, &again);
    }));
    let _ = f.g.check_wake(OWNER, "c_bot", "").await;
    *during.lock().unwrap() = None;
    assert_eq!(rang.load(Ordering::SeqCst), 2, "the check reached the webhook");
    no_ring(&f, "set again");
}

/// Two consents of one app at once, both stored before either ends the
/// earlier ones: one connection stays, the newer.
#[tokio::test(flavor = "multi_thread")]
async fn two_consents_at_once_leave_one() {
    let f = fixture(&[]);
    let now = f.g.now();
    let made = ["mc_a", "mc_b"].map(|id| Connection {
        id: id.into(),
        account_id: "owner".into(),
        client_id: "app".into(),
        state: STATE_ACTIVE.into(),
        created_at: now,
        ..Default::default()
    });
    for c in &made {
        f.g.db.put_connection(c).unwrap();
    }
    tokio::join!(f.g.replace_older(&made[0]), f.g.replace_older(&made[1]));
    assert_eq!((f.live("mc_a"), f.live("mc_b")), (false, true));
}

/// A grant signed for a connection that could not be stored is revoked.
#[tokio::test(flavor = "multi_thread")]
async fn a_grant_without_its_connection_is_revoked() {
    let f = fixture(&[]);
    let sql = "CREATE TRIGGER full BEFORE INSERT ON mcp_connections BEGIN SELECT RAISE(ABORT, 'disk full'); END";
    f.sql().execute_batch(sql).unwrap();
    let c = Client { id: "app".into(), name: "App".into(), redirect_uris: vec![REDIRECT.into()], ..Default::default() };
    assert!(f.g.create_connection(&c, "ua", ACCOUNT, PASSWORD).await.is_err(), "stored nothing, and succeeded");
    assert_eq!(*f.relay.revoked.lock().unwrap(), ["g_0000"]);
}

/// A message whose doorbell could not be looked up still rings.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_lookup_still_rings() {
    let (f, d, rings) = ring_fixture().await;
    let sql = f.sql();
    sql.execute_batch("ALTER TABLE mcp_doorbells RENAME TO away").unwrap();
    f.g.on_message(&d.owner_id, &d.inbox, None);
    eventually("the lookup to fail", || f.logs.lock().unwrap().iter().any(|l| l.contains("looking up a doorbell")))
        .await;
    sql.execute_batch("ALTER TABLE away RENAME TO mcp_doorbells").unwrap();
    eventually("the ring", || rings.load(Ordering::SeqCst) == 1).await;
}

/// Behind a trusted proxy, the limits count the caller its last
/// X-Forwarded-For entry names, not what the caller wrote before it.
/// (Untrusted, the header counts for nothing: e2e TestMCPTrustedProxy.)
#[tokio::test(flavor = "multi_thread")]
async fn a_trusted_proxy_names_the_caller() {
    let f = fixture_with(|c| c.trusted_proxies = vec![([127, 0, 0, 0].into(), 8)]);
    let register = async |from: String| {
        let h = [("content-type", "application/json"), ("x-forwarded-for", from.as_str())];
        f.ask("POST", "/oauth/register", &h, r#"{"client_name":"T","redirect_uris":["http://127.0.0.1/cb"]}"#)
            .await
            .status
    };
    for i in 0..12 {
        assert_eq!(register(format!("203.0.113.{i}")).await, 201, "caller {i} behind the proxy");
    }
    for i in 0..10 {
        assert_eq!(register(format!("198.51.100.{i}, 192.0.2.1")).await, 201, "registration {i} of one caller");
    }
    assert_eq!(register("198.51.100.99, 192.0.2.1".into()).await, 429, "under names it made up");
}

/// The sweep ends the connections no app can use any more: no refresh token
/// that works, or a grant that expired. One whose code may still be
/// exchanged is left alone.
#[tokio::test(flavor = "multi_thread")]
async fn the_sweep_ends_lapsed_connections() {
    let f = fixture(&[]);
    let minute = 60_000;
    // Its tokens revoked by the app.
    let (access, revoked) = f.connect().await;
    let form = format!("token={access}&client_id={}", revoked.client_id);
    assert_eq!(f.ask("POST", "/oauth/revoke", &[FORM], &form).await.status, 200);
    // Just made, its code not exchanged yet.
    let waiting = Connection { id: "mc_waiting".into(), client_id: "other".into(), ..revoked.clone() };
    f.g.db.put_connection(&waiting).unwrap();
    f.g.sweep().await;
    assert!(f.live(&revoked.id) && f.live(&waiting.id), "a connection made within a code's life is ended");
    f.later(crate::gateway::CODE_TTL + minute);
    f.g.sweep().await;
    assert!(!f.live(&revoked.id) && !f.live(&waiting.id), "connections without a working refresh token are kept");

    // Unused for as long as a refresh token lasts.
    let (_, idle) = f.connect().await;
    f.later(60 * minute);
    f.g.sweep().await;
    assert!(f.live(&idle.id), "a connection in use is ended");
    f.later(crate::gateway::REFRESH_IDLE);
    f.g.sweep().await;
    assert!(!f.live(&idle.id), "an unused connection is kept");

    // Its grant expired, though its refresh token works.
    let (_, mut expiring) = f.connect().await;
    let g = Grant {
        grant_id: "g_expiring".into(),
        client_id: "c_expiring".into(),
        expires_at: buffa::MessageField::some(crate::doorbells::stamp(f.g.now() + 60 * minute)),
        ..Default::default()
    };
    expiring.grant = Some(sign(&g, &SoftwareKey::generate()).unwrap().encode_to_vec());
    f.g.db.put_connection(&expiring).unwrap();
    f.g.sweep().await;
    assert!(f.live(&expiring.id), "a connection with a live grant is ended");
    f.later(120 * minute);
    f.g.sweep().await;
    assert_eq!(f.g.db.get_connection(&expiring.id).unwrap().unwrap().state, STATE_EXPIRED);
}

/// A connection's end runs to its end though the request that ended it goes
/// away midway.
#[tokio::test(flavor = "multi_thread")]
async fn an_end_outlives_its_request() {
    let f = fixture(&[]);
    let (token, conn) = f.connect().await;
    f.g.inbox(&conn).await.unwrap();
    let inbox = crate::connections::agent_id(&conn);
    let d = Doorbell {
        owner_id: OWNER.into(),
        inbox: inbox.clone(),
        url: "https://bot.example/hook".into(),
        sealed_secret: b"s".to_vec(),
        updated_at: f.g.now(),
        ..Default::default()
    };
    f.g.db.put_doorbell(&d).unwrap();
    // It waits here, a call on the connection holding its lock.
    let held = f.g.conn_lock(&conn.id).await;
    let (g, id) = (f.g.clone(), conn.id.clone());
    let asked = tokio::spawn(async move { g.end_connection(&id, STATE_REVOKED, "disconnected by the app").await });
    eventually("the end to begin", || f.g.mu.lock().unwrap().conn_locks[&conn.id].1 == 2).await;
    asked.abort();
    assert!(asked.await.unwrap_err().is_cancelled());
    drop(held);
    eventually("its inbox and doorbells to go", || {
        f.g.db.get_inbox(&conn.id).unwrap().is_none() && f.g.db.list_doorbells(OWNER, &inbox).unwrap().is_empty()
    })
    .await;
    let c = f.g.db.get_connection(&conn.id).unwrap().unwrap();
    assert!(!c.live() && c.sealed_key.is_none());
    assert_eq!(*f.relay.revoked.lock().unwrap(), [conn.grant_id]);
    assert_eq!(f.ping(&token).await, 401);
}

/// A code replayed while its first exchange has yet to store the tokens it
/// gives still revokes them.
#[tokio::test(flavor = "multi_thread")]
async fn a_replay_during_the_exchange_revokes() {
    let f = Arc::new(fixture(&[]));
    let client = f.register().await;
    let code = f.consent_code(&client).await;
    let conn = f.g.db.list_connections(&ConnectionFilter::default()).unwrap().remove(0);
    // The first exchange stops here, the code used and no token stored.
    let held = f.g.conn_lock(&format!("oauth:{}", conn.id)).await;
    let exchange = || {
        let (f, client, code) = (f.clone(), client.clone(), code.clone());
        tokio::spawn(async move { f.exchange(&client, &code).await })
    };
    let waiting =
        |what: &str| f.g.mu.lock().unwrap().conn_locks.iter().find(|(k, _)| k.starts_with(what)).map(|e| e.1.1);
    let first = exchange();
    eventually("the first exchange", || waiting("oauth:") == Some(2)).await;
    let replay = exchange();
    eventually("the replay", || waiting("code:") == Some(2) || replay.is_finished()).await;
    drop(held);
    let (first, replay) = (first.await.unwrap(), replay.await.unwrap());
    assert_eq!((first.status, replay.status), (200, 400), "{} {}", first.body, replay.body);
    assert_eq!(f.ping(&first.access_token()).await, 401, "the tokens of a replayed code still work");
}

/// The sweep never lets go of a connection's lock that is held, and one
/// nobody holds is not kept.
#[tokio::test(flavor = "multi_thread")]
async fn the_sweep_keeps_a_held_lock() {
    let f = fixture(&[]);
    let held = f.g.conn_lock("mc_x").await;
    f.g.sweep_limits();
    let g = f.g.clone();
    let mut second = tokio::spawn(async move { drop(g.conn_lock("mc_x").await) });
    let both = tokio::time::timeout(Duration::from_millis(200), &mut second).await;
    assert!(both.is_err(), "two callers hold one connection's lock");
    drop(held);
    second.await.unwrap();
    assert!(f.g.mu.lock().unwrap().conn_locks.is_empty(), "locks nobody holds are kept");
}

/// Metadata documents not seen before are fetched at most as often as
/// clients register, and never for a stranger without the address's key;
/// those never used for a connection are swept.
#[tokio::test(flavor = "multi_thread")]
async fn unknown_client_documents_are_limited() {
    let f = fixture(&[]);
    // Refused by its address once it is tried.
    let id = |i: usize| format!("https://127.0.0.1/c/{i}.json");
    let authorize = async |i: usize| f.ask("GET", &Fx::authorize_path(&id(i), REDIRECT), &[], "").await.status;
    let stranger = Fx::authorize_path(&id(0), REDIRECT).split("&resource=").next().unwrap().to_string();
    for _ in 0..12 {
        let a = f.ask("GET", &stranger, &[], "").await;
        assert!(a.status == 400 && a.body.contains("resource must be"), "{} {}", a.status, a.body);
    }
    for i in 0..10 {
        assert_eq!(authorize(i).await, 400, "document {i}");
    }
    assert_eq!(authorize(10).await, 429, "past the limit");
    let known = Client {
        id: id(11),
        source: "cimd".into(),
        name: "Any".into(),
        redirect_uris: vec![REDIRECT.into()],
        created_at: f.g.now(),
        cache_until: f.g.now() + 60_000,
        ..Default::default()
    };
    f.g.db.put_client(&known).unwrap();
    assert_eq!(authorize(11).await, 302, "a known client is refused");
    f.g.db.sweep(f.g.now() + 8 * 24 * 3_600_000).unwrap();
    assert!(f.g.db.get_client(&known.id).unwrap().is_none(), "a document never used is kept");
}

/// Her's own document is known without fetching it: she signs in from any
/// loopback port, as a verified app. Another host's app is said to be
/// unverified.
#[tokio::test(flavor = "multi_thread")]
async fn her_is_a_verified_app() {
    let f = fixture_with(|c| c.issuer = "https://aide.test".into());
    let page = async |client: &str, redirect: &str| {
        let a = f.ask("GET", &Fx::authorize_path(client, redirect), &[], "").await;
        assert_eq!(a.status, 302, "{}", a.body);
        let cookie = a.header("set-cookie").split(';').next().unwrap().to_string();
        f.ask("GET", a.header("location"), &[("cookie", &cookie)], "").await.body
    };
    let her = page("https://aide.test/oauth/client.json", "http://127.0.0.1:63251/callback").await;
    assert!(her.contains("Connect Her to Aide") && her.contains("Verified app"), "{her}");
    let other = Client {
        id: "https://app.example/c.json".into(),
        source: "cimd".into(),
        name: "Any".into(),
        redirect_uris: vec!["https://app.example/cb".into()],
        cache_until: f.g.now() + 60_000,
        ..Default::default()
    };
    f.g.db.put_client(&other).unwrap();
    let other = page(&other.id, "https://app.example/cb").await;
    assert!(other.contains("could not verify this app") && !other.contains("Verified app"), "{other}");
}

/// A code lasts 10 minutes, once: a second use is refused and revokes the
/// tokens it gave.
#[tokio::test(flavor = "multi_thread")]
async fn a_code_lasts_ten_minutes() {
    let f = fixture(&[]);
    let client = f.register().await;
    let code = f.consent_code(&client).await;
    f.later(10 * 60_000 - 1000);
    let a = f.exchange(&client, &code).await;
    assert_eq!((a.status, f.ping(&a.access_token()).await), (200, 200), "{}", a.body);
    let again = f.exchange(&client, &code).await;
    assert!(again.status == 400 && again.body.contains("invalid_grant"), "{}", again.body);
    assert_eq!(f.ping(&a.access_token()).await, 401, "the token of a code used twice still works");
    let code = f.consent_code(&client).await;
    f.later(10 * 60_000 + 1000);
    let late = f.exchange(&client, &code).await;
    assert!(late.status == 400 && late.body.contains("invalid_grant"), "{}", late.body);
}

/// The browser goes back to the app at exactly the redirect URI it asked
/// for, whatever a proxy in front says of itself.
#[tokio::test(flavor = "multi_thread")]
async fn the_callback_is_the_registered_redirect() {
    let f = fixture(&[]);
    let client = f.register().await;
    let redirect = "http://127.0.0.1:8799/callback";
    let proxied = [
        ("x-forwarded-host", "relay.example"),
        ("x-forwarded-proto", "https"),
        ("x-forwarded-prefix", "/proxy_path"),
        ("x-forwarded-for", "203.0.113.9"),
        ("forwarded", "host=relay.example;proto=https"),
    ];
    let to = f.consent(&client, redirect, &proxied).await;
    let code = query_of(&to, "code");
    assert!(!code.is_empty());
    assert_eq!(to, format!("{redirect}?code={code}&iss={}&state=st", enc(BASE)));
}

/// A connection's peer is kept while it is used, and goes when unused or
/// when the connection ends. (One relay connection for every call, and a
/// grant signed again meanwhile: e2e TestMCPRoundTrips.)
#[tokio::test(flavor = "multi_thread")]
async fn connections_keep_their_peers() {
    let f = fixture(&[]);
    let (_, conn) = f.connect().await;
    let kept = || f.g.mu.lock().unwrap().peers.contains_key(&conn.id);
    let first = f.g.peer(&conn.id);
    f.later(crate::gateway::KEY_CACHE_TTL - 1000);
    f.g.close_idle_peers(false);
    assert!(Arc::ptr_eq(&first, &f.g.peer(&conn.id)), "closed before it was idle long enough");
    f.later(crate::gateway::KEY_CACHE_TTL);
    f.g.close_idle_peers(false);
    assert!(!kept(), "an idle peer is kept");
    f.g.peer(&conn.id);
    f.g.end_connection(&conn.id, STATE_REVOKED, "test").await.unwrap();
    assert!(!kept(), "an ended connection keeps its peer");
}

/// What a wake link carries, and a doorbell's states: the problems with
/// what the agent gave are kept; the agent's key goes nowhere but to the
/// URL it gave; a name is read in any case; failing, broken and failing
/// again; expired links are swept, and an owner gone takes the others.
#[tokio::test(flavor = "multi_thread")]
async fn doorbells_and_their_links() {
    let f = fixture(&[]);
    let (_, conn) = f.connect().await;
    let inbox = crate::connections::agent_id(&conn);
    let h = hook().await;

    let l = f.g.wake_link(OWNER, &inbox, "", &h.url, "Bearer a\nb", "not-valid-base64!").unwrap();
    assert!(l.problems.len() >= 2, "{:?}", l.problems);
    let asked = f.g.list_wake_requests(OWNER).unwrap();
    assert_eq!(asked.len(), 1);
    for field in ["authorization", "signing_secret"] {
        assert!(asked[0].problems.iter().any(|p| p.field == field), "{field}: {:?}", asked[0].problems);
    }

    let secret = "whsec_AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
    let link = |url: &str| {
        let l = f.g.wake_link(OWNER, &inbox, "My Bot", url, "Bearer agent-secret-token", secret).unwrap();
        l.link.strip_prefix("aide://wake?code=").unwrap().to_string()
    };
    // The URL the agent gave gets its key, and its secret signs.
    let set = f.g.set_wake(OWNER, &pb::SetWakeRequest { code: link(&h.url), ..Default::default() }).await.unwrap();
    assert_eq!(set.signing_secret, "");
    // The owner's own URL gets neither.
    let req =
        pb::SetWakeRequest { code: link("http://127.0.0.1:1/agent-hook"), url: h.url.clone(), ..Default::default() };
    let set = f.g.set_wake(OWNER, &req).await.unwrap();
    assert_eq!(*h.auth.lock().unwrap(), ["bearer agent-secret-token", ""]);
    assert!(set.signing_secret.starts_with("whsec_") && set.signing_secret != secret, "{}", set.signing_secret);

    let states = async |status: usize| {
        h.status.store(status, Ordering::SeqCst);
        let w = f.g.check_wake(OWNER, &inbox, "My Bot").await.unwrap().wake.as_option().unwrap().clone();
        let step = f.g.db.get_doorbell(OWNER, &inbox, "my-bot").unwrap().unwrap().fail_step;
        assert_eq!(step, w.step);
        (w.state, w.failures, w.step)
    };
    assert_eq!(states(503).await, ("failing".into(), 1, "http".into()));
    let st = f.g.doorbell_status(&conn, "my-bot");
    assert_eq!(st.get("doorbell").unwrap().str(), "failing");
    assert_eq!(states(401).await, ("broken".into(), 0, "http".into()));
    assert_eq!(states(503).await, ("failing".into(), 1, "http".into()));

    // Kept though its check failed.
    f.g.clear_wake(OWNER, &inbox, "My Bot").unwrap();
    let mut req = pb::SetWakeRequest {
        client_id: inbox.clone(),
        name: "My Bot".into(),
        url: h.url.clone(),
        ..Default::default()
    };
    assert!(f.g.set_wake(OWNER, &req).await.unwrap().wake.as_option().is_none());
    req.keep = true;
    let kept = f.g.set_wake(OWNER, &req).await.unwrap().wake.as_option().unwrap().clone();
    assert_eq!((kept.state.as_str(), kept.step.as_str()), ("failing", "http"));

    let links = || f.g.db.list_wake_links(OWNER, 0).unwrap().len();
    assert_eq!(links(), 1);
    f.later(crate::store::WAKE_LINK_TTL_MS + 60_000);
    f.g.db.sweep(f.g.now()).unwrap();
    assert_eq!(links(), 0, "an expired link is kept");
    f.g.wake_link(OWNER, &inbox, "", &h.url, "", "").unwrap();
    f.g.owner_gone(OWNER).await;
    assert_eq!(links(), 0, "an owner gone leaves links behind");
}

/// Setting a doorbell without its link ends the link too; and what an
/// earlier webhook answered neither changes the doorbell set since nor
/// brings back one that was cleared.
#[tokio::test(flavor = "multi_thread")]
async fn a_doorbell_set_again_forgets_the_earlier() {
    let f = fixture(&[]);
    let (_, conn) = f.connect().await;
    let inbox = crate::connections::agent_id(&conn);
    let h = hook().await;
    let set = async |url: String| {
        let req = pb::SetWakeRequest { client_id: inbox.clone(), name: "bot1".into(), url, ..Default::default() };
        f.g.set_wake(OWNER, &req).await.unwrap();
        f.g.db.get_doorbell(OWNER, &inbox, "bot1").unwrap().unwrap()
    };
    f.g.wake_link(OWNER, &inbox, "bot1", "http://127.0.0.1:1/old", "", "").unwrap();
    let mut stale = set(h.url.clone()).await;
    assert!(f.g.db.list_wake_links(OWNER, 0).unwrap().is_empty(), "its link is kept");
    let before = stale.updated_at;
    f.later(1000);
    let rotated = set(format!("{}/rotated", h.url)).await;
    stale.failures = 5;
    stale.updated_at = f.g.now();
    f.g.db.update_doorbell_health(&stale, before).unwrap();
    let cur = f.g.db.get_doorbell(OWNER, &inbox, "bot1").unwrap().unwrap();
    assert_eq!((cur.url, cur.failures), (rotated.url, 0));
    f.g.clear_wake(OWNER, &inbox, "bot1").unwrap();
    f.g.db.update_doorbell_health(&stale, cur.updated_at).unwrap();
    assert!(f.g.db.get_doorbell(OWNER, &inbox, "bot1").unwrap().is_none(), "a cleared doorbell is back");
}

/// What registering a hook refuses, and that it is its machine's alone; and
/// neither its token nor its secret is ever logged. (What its endpoint
/// answers: aide-relay/tests/mcpgw.rs.)
#[tokio::test(flavor = "multi_thread")]
async fn a_hook_is_its_machines() {
    let f = fixture(&[]);
    let (token, secret) = (format!("aidehk_{}", "t".repeat(43)), "s".repeat(40));
    let sum = Sha256::digest(token.as_bytes()).to_vec();
    let (id, gh, new) =
        ("hk_01jf0000000000000000000000", "hk_01jf0000000000000000000001", "hk_01jf0000000000000000000002");
    let req = |id: &str, kind: &str, token_sha256: &[u8], secret: &str| pb::RegisterHookRequest {
        hook_id: id.into(),
        kind: kind.into(),
        token_sha256: token_sha256.to_vec(),
        secret: secret.into(),
        ..Default::default()
    };
    let register = |machine: &str, r: pb::RegisterHookRequest| f.g.register_hook(OWNER, machine, &r);
    assert_eq!(register("m_one", req(id, "generic", &sum, "")).unwrap().url, format!("{BASE}/hooks/{id}"));
    register("m_one", req(gh, "github", b"", &secret)).unwrap();
    for bad in [
        req("hk_short", "generic", &sum, ""),
        req(new, "generic", &sum, &token),
        req(new, "github", b"", "short"),
        req(new, "slack", b"", &secret),
    ] {
        let kind = format!("{} {}", bad.hook_id, bad.kind);
        assert_eq!(register("m_one", bad).unwrap_err().code, CallCode::InvalidArgument, "{kind}");
    }
    assert_eq!(register("m_two", req(id, "generic", &[0; 32], "")).unwrap_err().code, CallCode::AlreadyExists);
    f.g.remove_hook(OWNER, "m_two", id).unwrap();
    assert!(f.g.db.get_hook(id).unwrap().is_some(), "another machine removed the hook");
    assert_eq!(f.g.test_hook(OWNER, "m_two", id).unwrap_err().code, CallCode::NotFound);

    let path = format!("/hooks/{id}");
    let auth = format!("Bearer {token}");
    let post = async |auth: &str| {
        f.ask("POST", &path, &[("authorization", auth), ("content-type", "application/json")], r#"{"message":"x"}"#)
            .await
            .status
    };
    assert_eq!(post("Bearer aidehk_wrong").await, 401);
    assert_eq!(f.ask("POST", &format!("{path}?token={token}"), &[], r#"{"message":"x"}"#).await.status, 401);
    // The machine never connected: no inbox to seal to.
    f.relay.no_inbox.store(true, Ordering::SeqCst);
    assert_eq!(post(&auth).await, 503);
    f.relay.no_inbox.store(false, Ordering::SeqCst);
    assert_eq!(post(&auth).await, 202);
    let signed = [("x-github-event", "ping"), ("x-hub-signature-256", "sha256=00")];
    assert_eq!(f.ask("POST", &format!("/hooks/{gh}"), &signed, "{}").await.status, 401);
    let logs = f.logs.lock().unwrap().join("\n");
    assert!(logs.contains("hook registered") && !logs.contains(&token) && !logs.contains(&secret), "{logs}");
    f.g.remove_hook(OWNER, "m_one", id).unwrap();
    assert_eq!(post(&auth).await, 404);
}

/// An upload is its connection's alone, waits until a message carried it or
/// it expired, and what a connection has waiting stays within the limits.
#[tokio::test(flavor = "multi_thread")]
async fn uploads_attach_files() {
    use crate::uploads::{MAX_UPLOAD_BYTES, MAX_UPLOADS, UPLOAD_TTL};
    let f = fixture(&[]);
    let (token, conn) = f.connect().await;
    let upload = async |name: &str| {
        let d = f.call(&token, "file_upload", &serde_json::json!({ "name": name }).to_string()).await;
        let s = |k: &str| d["upload"][k].as_str().unwrap_or("").to_string();
        (s("file"), s("url").replace(BASE, ""), d["error"]["message"].as_str().unwrap_or("").to_string())
    };
    let put = async |path: &str, body: &str| {
        let a = f.ask("PUT", path, &[], body).await;
        (a.status, a.body)
    };
    let start = aide_cli::tools().into_iter().find(|t| t.name == "session_start").unwrap();
    let attach = |conn: &str, ids: &[&str]| {
        let mut values = serde_json::Map::new();
        values.insert("attach".into(), ids.into());
        let r = f.g.attach_args(conn, &start, &mut values);
        assert!(values.is_empty(), "attach stays among the CLI's values");
        r
    };

    let (id, url, _) = upload(r"C:\shots\screen shot.png").await;
    assert!(attach(&conn.id, &[&id]).unwrap_err().contains("has not been uploaded"));
    assert_eq!(put(&url, "fake").await.0, 200);
    assert_eq!(put(&url, "fake").await.0, 409);
    assert!(attach("mc_another", &[&id]).is_err(), "another connection attached the file");
    let (ids, args) = attach(&conn.id, &[&id, &id]).unwrap();
    assert_eq!((&ids[..], args.len()), (&[id.clone()][..], 1));
    let file = std::path::PathBuf::from(args[0].strip_prefix("--file=").unwrap());
    assert_eq!(file.file_name().unwrap(), "screen shot.png");
    assert_eq!(std::fs::read(&file).unwrap(), b"fake");
    // A call that did not reach the session keeps it; one that did forgets it.
    f.g.sent(&ids, 2);
    attach(&conn.id, &[&id]).unwrap();
    f.g.sent(&ids, 0);
    assert!(attach(&conn.id, &[&id]).is_err() && !file.exists(), "the file stayed after the message carried it");

    // Too large: refused at once, and the address can be used again.
    let full = "x".repeat(MAX_UPLOAD_BYTES as usize);
    let (_, big, _) = upload("big.zip").await;
    let (status, body) = put(&big, &format!("{full}x")).await;
    assert!(status == 413 && body.contains("32 MiB") && body.contains("20 files"), "{status} {body}");
    assert_eq!(put(&big, "small").await.0, 200);
    // What waits counts.
    let (_, rest, _) = upload("rest.bin").await;
    let (status, body) = put(&rest, &full).await;
    assert!(status == 413 && body.contains("room for"), "{status} {body}");
    for _ in 2..MAX_UPLOADS {
        assert_eq!(upload("n.txt").await.2, "");
    }
    assert!(upload("one-too-many.txt").await.2.contains("20 files"));
    f.later(UPLOAD_TTL + 60_000);
    assert_eq!(put(&rest, "late").await.0, 404, "an expired address");
    assert_eq!(upload("fresh.txt").await.2, "");
}

/// An upload's name is one file in a directory of its own, whatever it is:
/// forgetting it never takes another's.
#[tokio::test(flavor = "multi_thread")]
async fn an_uploads_name_stays_in_its_directory() {
    let f = fixture(&[]);
    let (token, _) = f.connect().await;
    let upload = async |name: &str| {
        let d = f.call(&token, "file_upload", &serde_json::json!({ "name": name }).to_string()).await;
        let s = |k: &str| d["upload"][k].as_str().unwrap_or("").to_string();
        let (id, url) = (s("file"), s("url").replace(BASE, ""));
        let put = !id.is_empty() && f.ask("PUT", &url, &[], "x").await.status == 200;
        (id, put)
    };
    let (keep, put) = upload("keep.txt").await;
    assert!(put);
    for name in ["", ".", "/", "..", "a/..", r"..\", "C:", r"C:\", "NUL"] {
        let (id, put) = upload(name).await;
        assert_eq!(put, !matches!(name, "" | "." | "/" | ".." | "a/.." | r"..\"), "{name}");
        // As if a message had carried it.
        f.g.sent(&[id], 0);
    }
    let start = aide_cli::tools().into_iter().find(|t| t.name == "session_start").unwrap();
    let mut values = serde_json::Map::from_iter([("attach".to_string(), vec![keep].into())]);
    let conn = f.g.db.list_connections(&ConnectionFilter::default()).unwrap().remove(0);
    let (_, args) = f.g.attach_args(&conn.id, &start, &mut values).unwrap();
    assert!(std::path::Path::new(args[0].strip_prefix("--file=").unwrap()).exists(), "another upload went with it");
}

/// Which metadata documents make a client: ones that name the address they
/// came from, for a public client with a good redirect.
#[tokio::test]
async fn client_metadata_documents() {
    let f = fixture_with(|c| c.verified_clients = Some(vec!["app.example".into()]));
    let id = "https://app.example/client.json";
    let read = |host: &str, content_type: &str, body: &str| {
        let mut h = http::HeaderMap::new();
        h.insert("content-type", content_type.parse().unwrap());
        f.g.client_of(id, host, &h, body.replace("$ID", id).as_bytes())
    };
    let json = |body: &str| read("app.example", "application/json", body);
    let cb = r#""redirect_uris":["https://app.example/callback"]"#;
    let good = format!(r#"{{"client_id":"$ID","client_name":"Good App",{cb},"token_endpoint_auth_method":"none"}}"#);
    let c = json(&good).unwrap();
    assert_eq!(
        (c.name.as_str(), c.verified, &c.redirect_uris[..]),
        ("Good App", true, &["https://app.example/callback".to_string()][..])
    );
    assert!(read("sub.app.example", "application/cimd+json", &good).unwrap().verified);
    assert!(!read("notapp.example", "application/json", &good).unwrap().verified);
    assert!(read("app.example", "text/html", &good).is_err());
    // ChatGPT's: private_key_jwt by default, none also supported.
    json(&format!(
        r#"{{"client_id":"$ID","client_name":"ChatGPT",{cb},"token_endpoint_auth_method":"private_key_jwt","token_endpoint_auth_methods_supported":["none","private_key_jwt"]}}"#
    ))
    .unwrap();
    let long = "x".repeat(crate::clients::MAX_CIMD_BYTES);
    for (what, body) in [
        ("other client_id", format!(r#"{{"client_id":"https://elsewhere.example/c.json","client_name":"X",{cb}}}"#)),
        (
            "confidential",
            format!(
                r#"{{"client_id":"$ID","client_name":"X",{cb},"token_endpoint_auth_method":"client_secret_basic"}}"#
            ),
        ),
        (
            "confidential only",
            format!(
                r#"{{"client_id":"$ID","client_name":"X",{cb},"token_endpoint_auth_method":"private_key_jwt","token_endpoint_auth_methods_supported":["private_key_jwt"]}}"#
            ),
        ),
        ("no redirect_uris", r#"{"client_id":"$ID","client_name":"X"}"#.into()),
        (
            "http redirect",
            r#"{"client_id":"$ID","client_name":"X","redirect_uris":["http://app.example/callback"]}"#.into(),
        ),
        ("too large", format!(r#"{{"client_id":"$ID","client_name":"{long}",{cb}}}"#)),
        ("not an object", "[]".into()),
    ] {
        assert!(json(&body).is_err(), "{what}");
    }
}
