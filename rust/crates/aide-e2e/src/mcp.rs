//! An agent product that connects to the relay's MCP gateway: its OAuth
//! part, a person's browser at the consent page, and its MCP client.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::SystemTime;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use regex::Regex;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::http::{Browser, Held, ask, get_json, param, post_form, post_json, post_lines, query};
use crate::local::Local;
use crate::testing::{OrFatal, T};
use crate::util::*;
use crate::world::{ACCOUNT, OwnerMac, PASSWORD};

/// The gateway's address, once the owner's status says it.
#[track_caller]
pub fn mcp_address(t: &T, app: &Local) -> String {
    let mut url = String::new();
    eventually(t, secs(30), "the MCP address in the owner's status", || {
        url = app.get_status(Default::default()).unwrap_or_default().mcp_url;
        !url.is_empty()
    });
    url
}

/// An agent product: it finds the authorization server from the MCP
/// endpoint's 401, registers, and runs the authorization code flow with
/// PKCE through the consent page, as a browser would.
pub struct OauthApp {
    pub t: T,
    pub resource: String,
    pub name: String,
    pub issuer: String,
    pub client_id: String,
    pub redirect: String,
    pub browser: Browser,
    pub authorize_ep: String,
    pub token_ep: String,
    pub revoke_ep: String,
    pub verifier: String,
    pub state: String,
    /// Where the browser is.
    pub consent_url: String,
}

#[derive(Clone, Debug)]
pub struct Tokens {
    pub access: String,
    pub refresh: String,
    /// The code they were got with, and its verifier.
    pub code: String,
    pub verifier: String,
}

fn found(re: &LazyLock<Regex>, s: &str) -> Option<String> {
    re.captures(s).map(|c| c[1].to_string())
}

fn strs(v: &Value) -> Vec<&str> {
    list(v).iter().filter_map(Value::as_str).collect()
}

impl OwnerMac {
    /// Has the relay serve MCP, with env as its environment (it restarts).
    #[track_caller]
    pub fn serve_mcp(&self, env: &[&str]) {
        self.relay().stop();
        self.relay_args.lock().unwrap().push("--mcp".into());
        *self.relay_env.lock().unwrap() = strings(env);
        self.start_relay();
    }

    /// An agent product `name` connected with the owner's account.
    #[track_caller]
    pub fn mcp_agent(&self, name: &str) -> McpSession {
        let mut app = OauthApp::new(&self.t, &mcp_address(&self.t, &self.app()), name);
        let page = app.authorize();
        let page = app.connect(&page);
        let tokens = app.finish(&page);
        app.session(&tokens.access)
    }
}

impl OauthApp {
    #[track_caller]
    pub fn new(t: &T, resource: &str, name: &str) -> OauthApp {
        OauthApp::via(t, resource, name, "")
    }

    /// `new`, registering at `reg_url` when set: the registration endpoint
    /// reached from another address.
    #[track_caller]
    pub fn via(t: &T, resource: &str, name: &str, reg_url: &str) -> OauthApp {
        // 401 → protected resource metadata → authorization server metadata.
        let a = post_json(t, resource, &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}));
        static META: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"resource_metadata="([^"]+)""#).unwrap());
        let meta = found(&META, a.header("www-authenticate")).filter(|_| a.status == 401);
        let Some(meta) = meta else { t.fatal(format_args!("unauthenticated MCP request: {a:?}")) };
        let prm = get_json(t, &meta);
        let servers = strs(&prm["authorization_servers"]);
        if prm["resource"] != resource || servers.len() != 1 {
            t.fatal(format_args!("protected resource metadata {prm}"));
        }
        let issuer = servers[0].to_string();
        let of = get_json(t, &format!("{issuer}/.well-known/oauth-authorization-server"));
        if of["issuer"] != *issuer
            || !strs(&of["code_challenge_methods_supported"]).contains(&"S256")
            || of["client_id_metadata_document_supported"] != true
            || of["authorization_response_iss_parameter_supported"] != true
        {
            t.fatal(format_args!("authorization server metadata {of}"));
        }
        let ep = |name: &str| of[name].as_str().unwrap_or_default().to_string();
        let reg = if reg_url.is_empty() { ep("registration_endpoint") } else { reg_url.into() };
        let client = json!({"client_name": name, "redirect_uris": ["http://127.0.0.1/callback"],
            "token_endpoint_auth_method": "none", "grant_types": ["authorization_code", "refresh_token"],
            "application_type": "native"});
        let a = post_json(t, &reg, &client);
        let client_id = a.json()["client_id"].as_str().unwrap_or_default().to_string();
        if a.status != 201 || client_id.is_empty() {
            t.fatal(format_args!("registration: {} {}", a.status, a.text()));
        }
        OauthApp {
            t: t.clone(),
            resource: resource.into(),
            name: name.into(),
            redirect: format!("http://127.0.0.1:{}/callback", free_port(t)),
            browser: Browser::default(),
            authorize_ep: ep("authorization_endpoint"),
            token_ep: ep("token_endpoint"),
            revoke_ep: ep("revocation_endpoint"),
            issuer,
            client_id,
            verifier: String::new(),
            state: String::new(),
            consent_url: String::new(),
        }
    }

    /// Opens the authorization URL (port picked per login, as Codex and
    /// Claude Code do); the consent page.
    #[track_caller]
    pub fn authorize(&mut self) -> String {
        let mut b = [0u8; 40];
        getrandom::fill(&mut b).or_fatal(&self.t, "random bytes");
        self.verifier = URL_SAFE_NO_PAD.encode(&b[..32]);
        self.state = URL_SAFE_NO_PAD.encode(&b[32..]);
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(&self.verifier));
        let q = query(&[
            ("response_type", "code"),
            ("client_id", &self.client_id),
            ("redirect_uri", &self.redirect),
            ("state", &self.state),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
            ("resource", &self.resource),
        ]);
        let url = format!("{}?{q}", self.authorize_ep);
        self.get(&url)
    }

    /// Whether a redirect goes to the product itself (its own listener, or
    /// its site), where the browser stops.
    fn back(to: &str) -> bool {
        to.split('?').next().is_some_and(|u| u.ends_with("/callback")) || to.starts_with("https://")
    }

    /// The page at url, in the browser.
    #[track_caller]
    pub fn get(&mut self, url: &str) -> String {
        let (a, at) = self.browser.open(&self.t, url, None, &[], OauthApp::back);
        self.consent_url = at;
        a.text()
    }

    /// Logs in with the owner's account on the consent page and clicks
    /// Connect; the next page.
    #[track_caller]
    pub fn connect(&mut self, page: &str) -> String {
        self.connect_as(page, ACCOUNT, PASSWORD)
    }

    /// `connect` with another account or password.
    #[track_caller]
    pub fn connect_as(&mut self, page: &str, account: &str, password: &str) -> String {
        static CSRF: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"name="csrf" value="([^"]+)""#).unwrap());
        static ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"name="id" value="([^"]+)""#).unwrap());
        let (Some(csrf), Some(id)) = (found(&CSRF, page), found(&ID, page)) else {
            self.t.fatal(format_args!("no consent form:\n{page}"))
        };
        let form =
            [("id", id.as_str()), ("csrf", &csrf), ("action", "connect"), ("account", account), ("password", password)];
        let url = format!("{}/oauth/consent", self.issuer);
        let (a, at) = self.browser.open(&self.t, &url, Some(&form), &[("Origin", &self.issuer)], OauthApp::back);
        self.consent_url = at;
        a.text()
    }

    /// Follows the page's link back to the product and exchanges the code.
    #[track_caller]
    pub fn finish(&mut self, page: &str) -> Tokens {
        let t = &self.t;
        static CONTINUE: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r#"href="(/oauth/consent/continue\?id=[^"]+)""#).unwrap());
        let to = found(&CONTINUE, page).or_fatal(t, format_args!("no way back to the app:\n{page}"));
        let url = format!("{}{}", self.issuer, to.replace("&amp;", "&"));
        let (a, _) = self.browser.open(t, &url, None, &[], OauthApp::back);
        let to = a.header("location");
        let code = param(to, "code");
        if a.status != 302 || code.is_empty() {
            t.fatal(format_args!("back to the app: {} {to}", a.status));
        }
        if param(to, "state") != self.state || param(to, "iss") != self.issuer {
            t.fatal(format_args!("the redirect must carry state and iss: {to}"));
        }
        if !to.starts_with(&self.redirect) {
            t.fatal(format_args!("redirected to {to}, not {}", self.redirect));
        }
        let (status, body) = self.token_request(&[
            ("grant_type", "authorization_code"),
            ("code", &code),
            ("redirect_uri", &self.redirect),
            ("client_id", &self.client_id),
            ("code_verifier", &self.verifier),
            ("resource", &self.resource),
        ]);
        Tokens { code, verifier: self.verifier.clone(), ..self.parse_tokens(status, &body) }
    }

    #[track_caller]
    pub fn token_request(&self, form: &[(&str, &str)]) -> (u16, String) {
        let a = post_form(&self.t, &self.token_ep, form);
        (a.status, a.text())
    }

    #[track_caller]
    pub fn parse_tokens(&self, status: u16, body: &str) -> Tokens {
        let v: Value = serde_json::from_str(body).unwrap_or_default();
        let of = |name: &str| v[name].as_str().unwrap_or_default().to_string();
        let (access, refresh) = (of("access_token"), of("refresh_token"));
        if status != 200
            || v["token_type"] != "Bearer"
            || v["expires_in"].as_i64().unwrap_or(0) <= 0
            || !access.starts_with("hm_at_")
            || !refresh.starts_with("hm_rt_")
        {
            self.t.fatal(format_args!("token response {status} {body}"));
        }
        Tokens { access, refresh, code: String::new(), verifier: String::new() }
    }

    #[track_caller]
    pub fn refresh(&self, token: &str) -> Tokens {
        let (status, body) = self.token_request(&[
            ("grant_type", "refresh_token"),
            ("refresh_token", token),
            ("client_id", &self.client_id),
            ("resource", &self.resource),
        ]);
        self.parse_tokens(status, &body)
    }

    #[track_caller]
    pub fn revoke(&self, token: &str) -> u16 {
        post_form(&self.t, &self.revoke_ep, &[("token", token), ("client_id", &self.client_id)]).status
    }

    /// An MCP session with an access token.
    #[track_caller]
    pub fn session(&self, access: &str) -> McpSession {
        McpSession::new(&self.t, &self.resource, &self.name, access)
    }
}

/// The protocol the client speaks: the one without sessions (SEP-2575).
const PROTOCOL: &str = "2026-07-28";

/// An MCP client's connection over streamable HTTP. Its calls may run at
/// once.
pub struct McpSession {
    t: T,
    url: String,
    name: String,
    token: String,
    next: AtomicU64,
    /// The server's answer to server/discover.
    pub server: Value,
}

impl McpSession {
    #[track_caller]
    pub fn new(t: &T, url: &str, name: &str, token: &str) -> McpSession {
        let mut s = McpSession {
            t: t.clone(),
            url: url.into(),
            name: name.into(),
            token: token.into(),
            next: AtomicU64::new(1),
            server: Value::Null,
        };
        s.server = s.ask("server/discover", json!({})).or_fatal(t, "mcp connect");
        s
    }

    /// A request of method, given to send with its headers and its id.
    fn send<R>(&self, method: &str, mut params: Value, send: impl FnOnce(&[(&str, &str)], &str, u64) -> R) -> R {
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        params["_meta"] = json!({
            "io.modelcontextprotocol/protocolVersion": PROTOCOL,
            "io.modelcontextprotocol/clientCapabilities": {},
            "io.modelcontextprotocol/clientInfo": {"name": self.name, "version": "1"},
        });
        let auth = format!("Bearer {}", self.token);
        let mut h = vec![
            ("Authorization", auth.as_str()),
            ("Content-Type", "application/json"),
            ("Accept", "application/json, text/event-stream"),
            ("Mcp-Protocol-Version", PROTOCOL),
            ("Mcp-Method", method),
        ];
        let name = text(&params["name"]).to_string();
        if !name.is_empty() {
            h.push(("Mcp-Name", &name));
        }
        let body = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string();
        send(&h, &body, id)
    }

    /// A request's result, or why it has none.
    pub fn ask(&self, method: &str, params: Value) -> Result<Value, String> {
        let (a, id) = self.send(method, params, |h, body, id| (ask("POST", &self.url, h, body.as_bytes()), id));
        let a = a.map_err(|e| e.to_string())?;
        let said = a.text();
        if a.status != 200 {
            return Err(format!("{} {said}", a.status));
        }
        let docs: Vec<Value> = if a.header("content-type").starts_with("text/event-stream") {
            said.lines().filter_map(event).collect()
        } else {
            vec![a.json()]
        };
        let mut doc = docs.into_iter().find(|d| d["id"] == id).ok_or(format!("no answer to {method}: {said}"))?;
        if !doc["error"].is_null() {
            return Err(doc["error"].to_string());
        }
        Ok(doc["result"].take())
    }

    /// The tools the server lists.
    #[track_caller]
    pub fn tools(&self) -> Vec<Value> {
        let v = self.ask("tools/list", json!({})).or_fatal(&self.t, "tools/list");
        list(&v["tools"]).to_vec()
    }

    /// A tool's result document. Its ok says the opposite of isError.
    #[track_caller]
    pub fn call(&self, tool: &str, args: Value) -> Value {
        self.try_call(tool, args).or_fatal(&self.t, tool)
    }

    #[track_caller]
    pub fn try_call(&self, tool: &str, args: Value) -> Result<Value, String> {
        let args = if args.is_null() { json!({}) } else { args };
        let mut v = self.ask("tools/call", json!({"name": tool, "arguments": args}))?;
        let doc = v["structuredContent"].take();
        let failed = v["isError"].as_bool().unwrap_or(false);
        if !doc.is_object() || doc["ok"].as_bool().unwrap_or(false) == failed {
            self.t.fatal(format_args!("{tool}: isError {failed} but {doc}"));
        }
        Ok(doc)
    }

    /// What aide_status says of the connection: {state, next}.
    #[track_caller]
    pub fn status(&self) -> Value {
        self.call("aide_status", Value::Null)["status"].take()
    }

    /// The connection's own address, as its contacts say.
    #[track_caller]
    pub fn address(&self) -> String {
        let c = self.call("message_contacts", Value::Null);
        let you = list(&c["contacts"]).iter().find(|x| x["you"] == true);
        text(&you.or_fatal(&self.t, "no contact is the connection itself")["address"]).into()
    }

    /// Waits until the connection is among its contacts, every one of them
    /// with an inbox.
    #[track_caller]
    pub fn wait_inbox(&self) {
        slowly(&self.t, secs(40), "the agent among the contacts, with an inbox", || {
            let c = self.call("message_contacts", Value::Null);
            let c = list(&c["contacts"]);
            c.iter().any(|x| x["kind"] == "mcp") && c.iter().all(|x| x["has_inbox"] != false)
        });
    }
}

/// The document of an event stream's line, if it has one.
fn event(line: &str) -> Option<Value> {
    serde_json::from_str(line.strip_prefix("data:")?).ok()
}

/// What an MCP client is told of the inbox it subscribes to (each
/// notification's "aide/ring"), and when. Dropped, it is unsubscribed.
#[derive(Default)]
pub struct Doorbell {
    rings: Arc<Mutex<Vec<(Value, SystemTime)>>>,
    listening: Mutex<Option<Held>>,
}

impl McpSession {
    /// Subscribes to an inbox: a subscriptions/listen held open, as a client
    /// of MCP 2026-07-28 does.
    #[track_caller]
    pub fn subscribe(&self, uri: &str) -> Doorbell {
        let bell = Doorbell::default();
        self.subscribe_again(&bell, uri);
        bell
    }

    /// Subscribes once more, after the bell was unsubscribed.
    #[track_caller]
    pub fn subscribe_again(&self, bell: &Doorbell, uri: &str) {
        let rings = bell.rings.clone();
        let params = json!({"notifications": {"resourceSubscriptions": [uri]}});
        let held = self.send("subscriptions/listen", params, |h, body, _| {
            post_lines(&self.url, h, body, move |l| {
                if let Some(mut said) = event(l)
                    && said["method"] == "notifications/resources/updated"
                {
                    let ring = said["params"]["_meta"]["aide/ring"].take();
                    rings.lock().unwrap().push((ring, SystemTime::now()));
                }
            })
        });
        *bell.listening.lock().unwrap() = Some(held.or_fatal(&self.t, format_args!("subscribe to {uri}")));
    }
}

impl Doorbell {
    pub fn rings(&self) -> Vec<(Value, SystemTime)> {
        self.rings.lock().unwrap().clone()
    }

    pub fn unsubscribe(&self) {
        drop(self.listening.lock().unwrap().take());
    }
}

/// The HTTP status of an MCP request that runs no tool (tools/list).
#[track_caller]
pub fn mcp_request_status(t: &T, resource: &str, token: &str) -> u16 {
    let auth = format!("Bearer {token}");
    let h = [
        ("Authorization", auth.as_str()),
        ("Content-Type", "application/json"),
        ("Accept", "application/json, text/event-stream"),
    ];
    let body = br#"{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}"#;
    ask("POST", resource, &h, body).or_fatal(t, resource).status
}
