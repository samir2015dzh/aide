//! The MCP gateway over HTTP, whose every answer is the one Go's gave: OAuth
//! from metadata and client registration through the consent page to codes,
//! tokens, refresh and revocation, with the connections made and the grants
//! signed (golden/mcp-oauth.jsonl); then, with a machine on the relay, the
//! MCP endpoint's tools, uploads, doorbells, listens and malformed bodies,
//! and the inbound webhooks, with the events they sealed to the machine
//! (golden/mcp.jsonl). Random values are named alike, times left out.

mod common;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use aide_fakes::golden::Golden;
use aide_identity::pb::{AddProject, AdminCommand, Grant, Signed, Workspace, admin_command};
use aide_machine::Machine;
use aide_proto::aide::relay::v1::{JoinKind, ListClientsRequest, SetUpRequest};
use base64::Engine;
use buffa::Message;
use common::{Peer, Relay, joiner};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const KEY: &str = "k3y";
const ACCOUNT: &str = "owner@example.com";
const PASSWORD: &str = "correct horse battery staple";
const REDIRECT: &str = "http://127.0.0.1:4321/callback";

/// An answer, as the tests compare it.
struct Answer {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl Answer {
    fn header(&self, name: &str) -> &str {
        self.headers.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str()).unwrap_or("")
    }
}

/// Sends one HTTP/1.1 request on a connection of its own.
async fn send(base: &str, method: &str, path: &str, headers: &[(&str, &str)], body: &str) -> TcpStream {
    let host = base.trim_start_matches("http://");
    let mut s = TcpStream::connect(host).await.unwrap();
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n");
    for (k, v) in headers {
        req += &format!("{k}: {v}\r\n");
    }
    if method == "POST" || method == "PUT" {
        req += &format!("Content-Length: {}\r\n", body.len());
    }
    req += "\r\n";
    req += body;
    // A server may answer before it read a body it refuses, and reset the
    // connection once it answered: what it answered counts.
    if let Err(e) = s.write_all(req.as_bytes()).await {
        assert!(matches!(e.kind(), std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::BrokenPipe), "{e}");
    }
    s
}

/// One HTTP/1.1 request on a connection of its own.
async fn request(base: &str, method: &str, path: &str, headers: &[(&str, &str)], body: &str) -> Answer {
    let mut s = send(base, method, path, headers, body).await;
    let mut raw = Vec::new();
    if let Err(e) = s.read_to_end(&mut raw).await {
        assert!(e.kind() == std::io::ErrorKind::ConnectionReset && !raw.is_empty(), "{e}");
    }
    parse_answer(&raw)
}

/// A request whose answer stays open (a listen): what it says up to its
/// first event, and the connection, still open.
async fn request_held(base: &str, path: &str, headers: &[(&str, &str)], body: &str) -> (Answer, TcpStream) {
    let mut s = send(base, "POST", path, headers, body).await;
    let mut raw = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let n =
            tokio::time::timeout(Duration::from_secs(10), s.read(&mut buf)).await.expect("the first event").unwrap();
        assert!(n > 0, "the answer ended: {}", String::from_utf8_lossy(&raw));
        raw.extend_from_slice(&buf[..n]);
        if let Some(i) = raw.windows(4).position(|w| w == b"\r\n\r\n")
            && raw[i + 4..].windows(3).any(|w| w == b"\n\n\r")
        {
            break;
        }
    }
    (parse_answer(&raw), s)
}

fn parse_answer(raw: &[u8]) -> Answer {
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n").expect("a response head");
    let head = String::from_utf8(raw[..split].to_vec()).unwrap();
    let mut rest = raw[split + 4..].to_vec();
    let mut lines = head.split("\r\n");
    let status: u16 = lines.next().unwrap().split(' ').nth(1).unwrap().parse().unwrap();
    let mut hs: Vec<(String, String)> = lines
        .map(|l| {
            let (k, v) = l.split_once(':').unwrap();
            (k.to_ascii_lowercase(), v.trim().to_string())
        })
        .collect();
    if hs.iter().any(|(k, v)| k == "transfer-encoding" && v == "chunked") {
        let mut out = Vec::new();
        let mut i = 0;
        while i < rest.len() {
            let nl = rest[i..].windows(2).position(|w| w == b"\r\n").unwrap() + i;
            let n = usize::from_str_radix(std::str::from_utf8(&rest[i..nl]).unwrap().trim(), 16).unwrap();
            if n == 0 {
                break;
            }
            out.extend_from_slice(&rest[nl + 2..nl + 2 + n]);
            i = nl + 2 + n + 2;
        }
        rest = out;
    }
    hs.sort();
    Answer { status, headers: hs, body: String::from_utf8(rest).unwrap() }
}

/// What was asked of the relay, and the random values it gave, named.
struct Side {
    base: String,
    /// The headers compared.
    headers: &'static [&'static str],
    names: Vec<(String, String)>,
    answers: Vec<(String, String)>,
}

/// The headers compared.
const HEADERS: &[&str] = &[
    "allow",
    "cache-control",
    "content-security-policy",
    "content-type",
    "location",
    "pragma",
    "referrer-policy",
    "set-cookie",
    "x-content-type-options",
    "x-frame-options",
];

/// The headers compared of the hooks' answers.
const HOOK_HEADERS: &[&str] =
    &["allow", "cache-control", "content-type", "retry-after", "www-authenticate", "x-content-type-options"];

/// The headers compared of the MCP endpoint's answers.
const MCP_HEADERS: &[&str] = &[
    "allow",
    "cache-control",
    "connection",
    "content-length",
    "content-type",
    "www-authenticate",
    "x-content-type-options",
];

fn query_of<'a>(url: &'a str, key: &str) -> &'a str {
    let q = url.split_once('?').map(|(_, q)| q).unwrap_or("");
    q.split('&').find_map(|kv| kv.strip_prefix(&format!("{key}="))).unwrap_or("")
}

fn challenge(verifier: &str) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

impl Side {
    fn new(base: &str, headers: &'static [&'static str]) -> Side {
        Side { base: base.into(), headers, names: vec![], answers: vec![] }
    }

    fn name(&mut self, value: &str, as_: &str) {
        if !value.is_empty() {
            self.names.push((value.to_string(), format!("<{as_}>")));
        }
    }

    fn normalise(&self, s: &str) -> String {
        let mut s = s.replace(&self.base, "<base>").replace(&enc(&self.base), "<base>");
        let host = self.base.trim_start_matches("http://");
        s = s.replace(host, "<host>");
        let mut names = self.names.clone();
        names.sort_by_key(|(v, _)| std::cmp::Reverse(v.len()));
        for (v, n) in names {
            s = s.replace(&v, &n);
        }
        s
    }

    async fn ask(&mut self, label: &str, method: &str, path: &str, headers: &[(&str, &str)], body: &str) -> Answer {
        let a = request(&self.base, method, path, headers, body).await;
        self.record(label, &a);
        a
    }

    /// A listen, held open: its answer up to its first event is recorded.
    async fn ask_held(&mut self, label: &str, path: &str, headers: &[(&str, &str)], body: &str) -> TcpStream {
        let (a, conn) = request_held(&self.base, path, headers, body).await;
        self.record(label, &a);
        conn
    }

    fn record(&mut self, label: &str, a: &Answer) {
        let mut text = format!("{}\n", a.status);
        for h in self.headers {
            for (k, v) in &a.headers {
                if k == h {
                    text += &format!("{k}: {v}\n");
                }
            }
        }
        text += "\n";
        // A registration's time is its own.
        text +=
            &regex::Regex::new(r#""client_id_issued_at":\d+"#).unwrap().replace(&a.body, "\"client_id_issued_at\":0");
        self.answers.push((label.to_string(), text));
    }

    /// Every answer, and `more`, must be as Go's were.
    #[track_caller]
    fn as_go(&self, golden: &str, more: &[String], settle: impl Fn(&str, String) -> String) {
        let mut g = Golden::open(golden);
        for (label, text) in &self.answers {
            g.check(&label.as_str().into(), &settle(label, self.normalise(text)).into());
        }
        for (i, text) in more.iter().enumerate() {
            g.check(&i.into(), &text.as_str().into());
        }
        g.done();
    }
}

/// Authorizes client at the gateway and connects it on the consent page:
/// the code the app gets, and the authorization's id.
async fn connect(s: &mut Side, tag: &str, client: &str, verifier: &str) -> String {
    let ch = challenge(verifier);
    let path = format!(
        "/oauth/authorize?response_type=code&client_id={client}&redirect_uri={}&code_challenge={ch}&code_challenge_method=S256&state=st-{}&resource={}/mcp/{KEY}",
        enc(REDIRECT),
        enc(tag),
        enc(&s.base)
    );
    let a = s.ask(&format!("{tag}: authorize"), "GET", &path, &[], "").await;
    let id = query_of(a.header("location"), "id").to_string();
    s.name(&id, &format!("authz-{tag}"));
    let cookie = format!("aide_mcp_authz={id}");
    let page = s
        .ask(&format!("{tag}: consent page"), "GET", &format!("/oauth/consent?id={id}"), &[("Cookie", &cookie)], "")
        .await;
    let csrf =
        page.body.split("name=\"csrf\" value=\"").nth(1).and_then(|r| r.split('"').next()).unwrap_or("").to_string();
    s.name(&csrf, &format!("csrf-{tag}"));
    let form = format!("id={id}&csrf={csrf}&action=connect&account={}&password={}", enc(ACCOUNT), enc(PASSWORD));
    s.ask(
        &format!("{tag}: connect"),
        "POST",
        "/oauth/consent",
        &[("Cookie", &cookie), ("Content-Type", "application/x-www-form-urlencoded"), ("User-Agent", "test agent/1.0")],
        &form,
    )
    .await;
    s.ask(&format!("{tag}: connected page"), "GET", &format!("/oauth/consent?id={id}"), &[("Cookie", &cookie)], "")
        .await;
    let a = s
        .ask(
            &format!("{tag}: continue"),
            "GET",
            &format!("/oauth/consent/continue?id={id}"),
            &[("Cookie", &cookie)],
            "",
        )
        .await;
    let code = query_of(a.header("location"), "code").to_string();
    s.name(&code, &format!("code-{tag}"));
    code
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

async fn tokens(s: &mut Side, label: &str, form: &str) -> (String, String) {
    let a = s.ask(label, "POST", "/oauth/token", &[("Content-Type", "application/x-www-form-urlencoded")], form).await;
    let v: serde_json::Value = serde_json::from_str(&a.body).unwrap_or_default();
    let (at, rt) =
        (v["access_token"].as_str().unwrap_or("").to_string(), v["refresh_token"].as_str().unwrap_or("").to_string());
    s.name(&at, &format!("at {label}"));
    s.name(&rt, &format!("rt {label}"));
    (at, rt)
}

/// What is asked of the authorization server.
async fn script(s: &mut Side) {
    s.ask("as metadata", "GET", "/.well-known/oauth-authorization-server", &[], "").await;
    s.ask("prm", "GET", &format!("/.well-known/oauth-protected-resource/mcp/{KEY}"), &[], "").await;
    s.ask("prm without the key", "GET", "/.well-known/oauth-protected-resource", &[], "").await;
    s.ask("her client", "GET", "/oauth/client.json", &[], "").await;
    s.ask("authorize by POST", "POST", "/oauth/authorize", &[], "").await;

    // Registration.
    let json = [("Content-Type", "application/json")];
    for (label, body) in [
        ("register: not JSON", "not json"),
        (
            "register: a secret",
            r#"{"redirect_uris":["https://a.example/cb"],"token_endpoint_auth_method":"client_secret_basic"}"#,
        ),
        ("register: no redirect", r#"{"client_name":"x"}"#),
        ("register: plain http", r#"{"redirect_uris":["http://example.com/cb"]}"#),
        ("register: implicit", r#"{"redirect_uris":["https://a.example/cb"],"grant_types":["implicit"]}"#),
    ] {
        s.ask(label, "POST", "/oauth/register", &json, body).await;
    }
    let a = s
        .ask(
            "register",
            "POST",
            "/oauth/register",
            &json,
            r#"{"client_name":"  Test +  App <1> \u0026 'x' ","client_uri":"https://app.example","redirect_uris":["http://127.0.0.1/callback","https://app.example/cb?x=1"]} trailing"#,
        )
        .await;
    let v: serde_json::Value = serde_json::from_str(&a.body).unwrap();
    let client = v["client_id"].as_str().unwrap().to_string();
    s.name(&client, "client");

    // Authorization requests.
    let ch = challenge(&"v".repeat(50));
    let res = format!("{}/mcp/{KEY}", s.base);
    let redirect = enc(REDIRECT);
    let cases = [
        ("authorize: nothing", "/oauth/authorize".to_string()),
        ("authorize: unknown client", format!("/oauth/authorize?client_id=dcr_nope&redirect_uri={redirect}")),
        (
            "authorize: another redirect",
            format!("/oauth/authorize?client_id={client}&redirect_uri={}", enc("https://evil.example/cb")),
        ),
        (
            "authorize: document, no resource",
            format!("/oauth/authorize?client_id={}&redirect_uri={redirect}", enc("https://127.0.0.1/c.json")),
        ),
        (
            "authorize: document on this computer",
            format!(
                "/oauth/authorize?client_id={}&redirect_uri={redirect}&resource={}",
                enc("https://127.0.0.1/c.json"),
                enc(&res)
            ),
        ),
        (
            "authorize: a bad document URL",
            format!(
                "/oauth/authorize?client_id={}&redirect_uri={redirect}&resource={}",
                enc("https://a.example:8443/c.json"),
                enc(&res)
            ),
        ),
        (
            "authorize: token",
            format!("/oauth/authorize?client_id={client}&redirect_uri={redirect}&response_type=token&state=s1"),
        ),
        (
            "authorize: no PKCE",
            format!("/oauth/authorize?client_id={client}&redirect_uri={redirect}&response_type=code"),
        ),
        (
            "authorize: a short challenge",
            format!(
                "/oauth/authorize?client_id={client}&redirect_uri={redirect}&response_type=code&code_challenge_method=S256&code_challenge=abc"
            ),
        ),
        (
            "authorize: no resource",
            format!(
                "/oauth/authorize?client_id={client}&redirect_uri={redirect}&response_type=code&code_challenge_method=S256&code_challenge={ch}&state=a%20b%26c"
            ),
        ),
        (
            "authorize: another resource",
            format!(
                "/oauth/authorize?client_id={client}&redirect_uri={}&response_type=code&code_challenge_method=S256&code_challenge={ch}&resource={}",
                enc("https://app.example/cb?x=1"),
                enc(&format!("{}/mcp/nope", s.base))
            ),
        ),
    ];
    for (label, path) in cases {
        s.ask(label, "GET", &path, &[], "").await;
    }
    s.ask("authorize: nothing, in Chinese", "GET", "/oauth/authorize", &[("Accept-Language", "zh-CN,zh;q=0.9")], "")
        .await;

    // The consent page.
    let path = format!(
        "/oauth/authorize?response_type=code&client_id={client}&redirect_uri={redirect}&code_challenge={ch}&code_challenge_method=S256&state={}&resource={}",
        enc("s t&1"),
        enc(&res)
    );
    let a = s.ask("1: authorize", "GET", &path, &[], "").await;
    let id = query_of(a.header("location"), "id").to_string();
    s.name(&id, "authz-1");
    let cookie = format!("aide_mcp_authz={id}");
    let ck: [(&str, &str); 1] = [("Cookie", &cookie)];
    s.ask("1: consent without an id", "GET", "/oauth/consent", &ck, "").await;
    s.ask("1: consent in another browser", "GET", &format!("/oauth/consent?id={id}"), &[], "").await;
    let page = s.ask("1: consent", "GET", &format!("/oauth/consent?id={id}"), &ck, "").await;
    s.ask(
        "1: consent in Chinese",
        "GET",
        &format!("/oauth/consent?id={id}"),
        &[("Cookie", &cookie), ("Accept-Language", "zh-CN,zh;q=0.9")],
        "",
    )
    .await;
    let csrf = page.body.split("name=\"csrf\" value=\"").nth(1).and_then(|r| r.split('"').next()).unwrap().to_string();
    s.name(&csrf, "csrf-1");
    let form_h = [("Cookie", cookie.as_str()), ("Content-Type", "application/x-www-form-urlencoded")];
    s.ask(
        "1: connect from another site",
        "POST",
        "/oauth/consent",
        &[
            ("Cookie", &cookie),
            ("Origin", "https://evil.example"),
            ("Content-Type", "application/x-www-form-urlencoded"),
        ],
        "",
    )
    .await;
    s.ask(
        "1: connect, a bad CSRF token",
        "POST",
        "/oauth/consent",
        &form_h,
        &format!("id={id}&csrf=nope&action=connect"),
    )
    .await;
    s.ask(
        "1: connect, a wrong password",
        "POST",
        "/oauth/consent",
        &form_h,
        &format!("id={id}&csrf={csrf}&action=connect&account={}&password=wrong", enc("someone <x>")),
    )
    .await;
    s.ask(
        "1: connect, a bad form",
        "POST",
        "/oauth/consent",
        &form_h,
        &format!("id={id}&csrf={csrf}&action=connect&account=%zz"),
    )
    .await;
    s.ask(
        "1: connect",
        "POST",
        "/oauth/consent",
        &[
            ("Cookie", &cookie),
            ("Content-Type", "application/x-www-form-urlencoded"),
            ("User-Agent", "  test   agent "),
        ],
        &format!("id={id}&csrf={csrf}&action=connect&account={}&password={}", enc(ACCOUNT), enc(PASSWORD)),
    )
    .await;
    s.ask("1: connected", "GET", &format!("/oauth/consent?id={id}"), &ck, "").await;
    let a = s.ask("1: continue", "GET", &format!("/oauth/consent/continue?id={id}"), &ck, "").await;
    let code = query_of(a.header("location"), "code").to_string();
    s.name(&code, "code-1");
    s.ask("1: continue again", "GET", &format!("/oauth/consent/continue?id={id}"), &ck, "").await;
    s.ask("1: consent once it gave its code", "GET", &format!("/oauth/consent?id={id}"), &ck, "").await;

    // Tokens.
    let form = [("Content-Type", "application/x-www-form-urlencoded")];
    s.ask("token by GET", "GET", "/oauth/token", &[], "").await;
    s.ask("token: not a form", "POST", "/oauth/token", &[], "grant_type=authorization_code").await;
    s.ask("token: a bad form", "POST", "/oauth/token", &form, "grant_type=%zz").await;
    s.ask("token: a secret", "POST", "/oauth/token", &form, "grant_type=authorization_code&client_secret=x").await;
    s.ask("token: implicit", "POST", "/oauth/token", &form, "grant_type=implicit").await;
    s.ask("token: an unknown code", "POST", "/oauth/token", &form, "grant_type=authorization_code&code=nope").await;
    let verifier = "v".repeat(50);
    let exchange = format!(
        "grant_type=authorization_code&code={code}&client_id={client}&redirect_uri={redirect}&code_verifier={verifier}&resource={}",
        enc(&res)
    );
    let (_at1, rt1) = tokens(s, "1: exchange", &exchange).await;
    s.ask(
        "1: refresh as another client",
        "POST",
        "/oauth/token",
        &form,
        &format!("grant_type=refresh_token&refresh_token={rt1}&client_id=dcr_other"),
    )
    .await;
    s.ask(
        "1: refresh for another resource",
        "POST",
        "/oauth/token",
        &form,
        &format!(
            "grant_type=refresh_token&refresh_token={rt1}&client_id={client}&resource=https%3A%2F%2Fx.example%2Fmcp"
        ),
    )
    .await;
    let (_, rt2) =
        tokens(s, "1: refresh", &format!("grant_type=refresh_token&refresh_token={rt1}&client_id={client}")).await;
    let (_, rt3) = tokens(
        s,
        "1: refresh again (a retry)",
        &format!("grant_type=refresh_token&refresh_token={rt1}&client_id={client}"),
    )
    .await;
    tokens(s, "1: refresh the lost one", &format!("grant_type=refresh_token&refresh_token={rt2}&client_id={client}"))
        .await;
    tokens(s, "1: the code again", &exchange).await;
    tokens(
        s,
        "1: refresh after the code came again",
        &format!("grant_type=refresh_token&refresh_token={rt3}&client_id={client}"),
    )
    .await;

    // A second connection of the app takes the first one's place; a wrong
    // verifier; the app disconnects; and one cancelled.
    let v2 = "w".repeat(60);
    let code2 = connect(s, "2", &client, &v2).await;
    let (_, rt_b) = tokens(
        s,
        "2: exchange",
        &format!(
            "grant_type=authorization_code&code={code2}&client_id={client}&redirect_uri={redirect}&code_verifier={v2}"
        ),
    )
    .await;
    let code3 = connect(s, "3", &client, &v2).await;
    tokens(
        s,
        "3: a wrong verifier",
        &format!("grant_type=authorization_code&code={code3}&client_id={client}&redirect_uri={redirect}&code_verifier={verifier}"),
    )
    .await;
    s.ask("2: revoke as another client", "POST", "/oauth/revoke", &form, &format!("token={rt_b}&client_id=dcr_other"))
        .await;
    s.ask("2: revoke", "POST", "/oauth/revoke", &form, &format!("token={rt_b}&client_id={client}")).await;
    s.ask("revoke: nothing", "POST", "/oauth/revoke", &form, "").await;
    tokens(s, "2: refresh once revoked", &format!("grant_type=refresh_token&refresh_token={rt_b}&client_id={client}"))
        .await;

    let path = format!(
        "/oauth/authorize?response_type=code&client_id={client}&redirect_uri={redirect}&code_challenge={ch}&code_challenge_method=S256&state=st-4&resource={}",
        enc(&res)
    );
    let a = s.ask("4: authorize", "GET", &path, &[], "").await;
    let id4 = query_of(a.header("location"), "id").to_string();
    s.name(&id4, "authz-4");
    let cookie4 = format!("aide_mcp_authz={id4}");
    let page = s.ask("4: consent", "GET", &format!("/oauth/consent?id={id4}"), &[("Cookie", &cookie4)], "").await;
    let csrf4 = page.body.split("name=\"csrf\" value=\"").nth(1).and_then(|r| r.split('"').next()).unwrap().to_string();
    s.name(&csrf4, "csrf-4");
    s.ask(
        "4: cancel",
        "POST",
        "/oauth/consent",
        &[("Cookie", &cookie4), ("Content-Type", "application/x-www-form-urlencoded"), ("Origin", "null")],
        &format!("id={id4}&csrf={csrf4}&action=cancel"),
    )
    .await;
    s.ask("4: consent once cancelled", "GET", &format!("/oauth/consent?id={id4}"), &[("Cookie", &cookie4)], "").await;

    // Registrations from one address, until they are refused.
    for i in 0..4 {
        let a = s
            .ask(
                &format!("register again {i}"),
                "POST",
                "/oauth/register",
                &json,
                r#"{"redirect_uris":["https://a.example/cb"]}"#,
            )
            .await;
        let v: serde_json::Value = serde_json::from_str(&a.body).unwrap_or_default();
        if let Some(id) = v["client_id"].as_str() {
            s.name(id, &format!("client-{i}"));
        }
    }
}

/// What the relay stored of its connections, and the grants it signed.
fn connections(dir: &Path, s: &Side) -> Vec<String> {
    let store = aide_mcpgw::Store::open(&dir.join("mcp.db")).unwrap();
    let mut conns = store.list_connections(&aide_mcpgw::ConnectionFilter::default()).unwrap();
    conns.sort_by_key(|c| c.created_at);
    conns
        .iter()
        .map(|c| {
            let sg = Signed::decode_from_slice(c.grant.as_deref().unwrap_or_default()).unwrap();
            let g: Grant = aide_identity::unverified(&sg).unwrap();
            let line = format!(
                "{} {} {:?} account={} hint={:?} ua={:?} key={} chain={} label={:?} custodian={} visibility={:?} replaces={} version={}",
                c.client_name,
                c.state,
                c.end_reason,
                c.account_id,
                c.account_hint,
                c.consent_ua,
                c.sealed_key.is_some(),
                c.root_chain.as_ref().is_some_and(|r| !r.is_empty()),
                g.client_label,
                g.custodian,
                g.task_visibility,
                g.replaces_client_ids.len(),
                g.version,
            );
            s.normalise(&line)
        })
        .collect()
}

/// A relay set up by its owner.
async fn relay() -> Relay {
    relay_and_pc().await.0
}

/// The same, and the owner's device.
async fn relay_and_pc() -> (Relay, Peer) {
    let r = Relay::new().await;
    let (key, j) = joiner(JoinKind::JOIN_KIND_DEVICE, "pc");
    let req = SetUpRequest {
        setup_code: r.server.setup_code().unwrap(),
        account: ACCOUNT.into(),
        password: PASSWORD.into(),
        joiner: j.clone().into(),
        ..Default::default()
    };
    let pc = Peer::new(&r.url, key, &j, r.public().set_up(req).await.unwrap().into_owned());
    (r, pc)
}

#[tokio::test(flavor = "multi_thread")]
async fn the_authorization_server_answers_as_go() {
    let r = relay().await;
    r.server.start_gateway(&format!("{}/mcp/{KEY}", r.url), vec![]).unwrap();
    let mut s = Side::new(&r.url, HEADERS);
    script(&mut s).await;
    let made = connections(r.dir.path(), &s);
    assert_eq!(made.len(), 3);
    s.as_go(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/golden/mcp-oauth.jsonl"), &made, |_, t| t);
}

/// Registers a client from the test's address.
async fn register(s: &mut Side, label: &str) -> String {
    let a = s
        .ask(
            label,
            "POST",
            "/oauth/register",
            &[("Content-Type", "application/json")],
            &format!(r#"{{"client_name":"{label}","redirect_uris":["{REDIRECT}"]}}"#),
        )
        .await;
    let v: serde_json::Value = serde_json::from_str(&a.body).unwrap();
    v["client_id"].as_str().unwrap_or_else(|| panic!("{label}: {}", a.body)).to_string()
}

/// What only time shows: codes and refresh retries expire, an owner
/// connects at most 10 apps, and the sweep ends the connections no token
/// works for. This relay alone, its gateway's clock moved by the test.
#[tokio::test(flavor = "multi_thread")]
async fn the_authorization_server_keeps_its_limits() {
    use std::sync::atomic::{AtomicI64, Ordering};
    let r = relay().await;
    let (server, dir, base) = (&r.server, r.dir.path(), r.url.clone());
    let skew = Arc::new(AtomicI64::new(0));
    let clock = skew.clone();
    let g = aide_mcpgw::Gateway::new(aide_mcpgw::Config {
        issuer: base.clone(),
        resource_url: format!("{base}/mcp/{KEY}"),
        relay: server.for_gateway(),
        store: aide_mcpgw::Store::open(&dir.join("mcp.db")).unwrap(),
        vault: aide_mcpgw::Vault::key_file(&dir.join("mcp-vault.key"), true).unwrap(),
        verified_clients: None,
        log: Arc::new(|_: &str, _: &str, _: &[(&str, String)]| {}),
        trusted_proxies: vec![],
        csrf_key: vec![],
        now: Some(Arc::new(move || {
            let wall = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64;
            wall + clock.load(Ordering::SeqCst)
        })),
        webhooks: aide_mcpgw::fetch::Allowed::Doorbell,
        wake_page: String::new(),
        trace: vec![],
    })
    .unwrap();
    server.set_gateway(g.clone());
    let mut s = Side::new(&base, HEADERS);
    let later = |ms: i64| skew.fetch_add(ms, Ordering::SeqCst);
    let redirect = enc(REDIRECT);
    let v = "v".repeat(43);
    let exchange = |code: &str, client: &str| {
        format!(
            "grant_type=authorization_code&code={code}&client_id={client}&redirect_uri={redirect}&code_verifier={v}"
        )
    };
    let token = async |s: &mut Side, label: &str, form: &str| {
        let a =
            s.ask(label, "POST", "/oauth/token", &[("Content-Type", "application/x-www-form-urlencoded")], form).await;
        let v: serde_json::Value = serde_json::from_str(&a.body).unwrap();
        (
            v["refresh_token"].as_str().unwrap_or("").to_string(),
            v["error_description"].as_str().unwrap_or("").to_string(),
        )
    };

    // A code lives 10 minutes.
    let app = register(&mut s, "app").await;
    let code = connect(&mut s, "late", &app, &v).await;
    later(10 * 60 * 1000 + 1000);
    let (_, why) = token(&mut s, "late code", &exchange(&code, &app)).await;
    assert_eq!(why, "the code expired");

    // A refresh token used again within a minute is a retry; later, stolen.
    let code = connect(&mut s, "refresh", &app, &v).await;
    let (rt1, why) = token(&mut s, "exchange", &exchange(&code, &app)).await;
    assert_eq!(why, "");
    let refresh = |rt: &str| format!("grant_type=refresh_token&refresh_token={rt}&client_id={app}");
    let (rt2, _) = token(&mut s, "refresh", &refresh(&rt1)).await;
    assert!(!rt2.is_empty());
    later(61 * 1000);
    let (_, why) = token(&mut s, "refresh again", &refresh(&rt1)).await;
    assert_eq!(why, "the refresh token was already used");
    let (_, why) = token(&mut s, "refresh its successor", &refresh(&rt2)).await;
    assert_eq!(why, "unknown, expired or revoked refresh token", "the family is revoked");

    // Ten apps at most; the app's own earlier connections don't count.
    let code = connect(&mut s, "kept", &app, &v).await;
    let (kept, _) = token(&mut s, "kept exchange", &exchange(&code, &app)).await;
    let live = || {
        let st = aide_mcpgw::Store::open(&dir.join("mcp.db")).unwrap();
        st.list_connections(&aide_mcpgw::ConnectionFilter { states: vec!["active".into()], ..Default::default() })
            .unwrap()
    };
    assert_eq!(live().len(), 1);
    for i in 0..9 {
        if i == 5 {
            later(60 * 60 * 1000); // registrations: 10 an hour from one address
        }
        let other = register(&mut s, &format!("other {i}")).await;
        connect(&mut s, &format!("other {i}"), &other, &v).await;
    }
    assert_eq!(live().len(), 10);
    let one_more = register(&mut s, "one more").await;
    connect(&mut s, "one more", &one_more, &v).await;
    let refused = s.answers.iter().find(|(l, _)| l == "one more: connect").unwrap();
    assert!(refused.1.starts_with("409\n"), "{}", refused.1);
    assert!(refused.1.contains("You have connected as many apps as Aide allows"));
    let again = connect(&mut s, "app again", &app, &v).await;
    assert!(!again.is_empty(), "the app connecting again takes its own place");
    assert_eq!(live().len(), 10);

    // The sweep ends the connections whose code was never exchanged, and
    // keeps the one whose refresh token works.
    let (kept2, _) = token(&mut s, "app again exchange", &exchange(&again, &app)).await;
    assert!(!kept2.is_empty() && kept != kept2);
    later(10 * 60 * 1000 + 1000);
    g.sweep().await;
    let left = live();
    assert_eq!(left.len(), 1, "{left:?}");
    let st = aide_mcpgw::Store::open(&dir.join("mcp.db")).unwrap();
    let all = st.list_connections(&aide_mcpgw::ConnectionFilter::default()).unwrap();
    assert_eq!(all.iter().filter(|c| c.end_reason == "its tokens expired").count(), 9);
}

// ---------------------------------------------------------------------------
// The MCP endpoint (R1c-3): the protocol as the MCP go-sdk speaks it, and
// the tools, run against a machine logged in to the relay.

/// A JSON-RPC body POSTed to the MCP endpoint with the token.
async fn rpc(s: &mut Side, label: &str, token: &str, version: &str, extra: &[(&str, &str)], body: &str) -> Answer {
    let auth = format!("Bearer {token}");
    let mut h = vec![
        ("Authorization", auth.as_str()),
        ("Content-Type", "application/json"),
        ("Accept", "application/json, text/event-stream"),
    ];
    if !version.is_empty() {
        h.push(("Mcp-Protocol-Version", version));
    }
    h.extend_from_slice(extra);
    s.ask(label, "POST", &format!("/mcp/{KEY}"), &h, body).await
}

/// The document a tool answered (its text content), from the SSE event.
fn tool_doc(a: &Answer) -> serde_json::Value {
    let data = a.body.lines().find_map(|l| l.strip_prefix("data: ")).unwrap_or("{}");
    let v: serde_json::Value = serde_json::from_str(data).unwrap_or_default();
    let text = v["result"]["content"][0]["text"].as_str().unwrap_or("{}");
    serde_json::from_str(text).unwrap_or_default()
}

/// Calls a tool (old protocol, no version header).
async fn call(s: &mut Side, label: &str, token: &str, tool: &str, args: &str) -> serde_json::Value {
    let body =
        format!(r#"{{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{{"name":"{tool}","arguments":{args}}}}}"#);
    let a = rpc(s, label, token, "", &[], &body).await;
    tool_doc(&a)
}

/// The new protocol's _meta.
const META: &str = r#""_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}}"#;

/// What is asked of the MCP endpoint.
async fn mcp_script(s: &mut Side, at: &str) {
    let path = format!("/mcp/{KEY}");
    let ping = r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;
    let json = ("Content-Type", "application/json");
    let accept = ("Accept", "application/json, text/event-stream");
    let bearer = format!("Bearer {at}");
    let auth = ("Authorization", bearer.as_str());

    // The HTTP layer, in the SDK's order.
    s.ask("no token", "POST", &path, &[json, accept], ping).await;
    s.ask("bearer without a token", "POST", &path, &[json, accept, ("Authorization", "Bearer")], ping).await;
    s.ask("basic", "POST", &path, &[json, accept, ("Authorization", "Basic eDp5")], ping).await;
    s.ask("unknown token", "POST", &path, &[json, accept, ("Authorization", "Bearer nope")], ping).await;
    s.ask("GET", "GET", &path, &[auth], "").await;
    s.ask("DELETE", "DELETE", &path, &[auth], "").await;
    s.ask("GET, bad version", "GET", &path, &[auth, ("Mcp-Protocol-Version", "1999-01-01")], "").await;
    rpc(s, "bad version", at, "1999-01-01", &[], ping).await;
    s.ask("text/plain", "POST", &path, &[auth, accept, ("Content-Type", "text/plain")], ping).await;
    s.ask("no content type", "POST", &path, &[auth, accept], ping).await;
    s.ask(
        "json with charset",
        "POST",
        &path,
        &[auth, accept, ("Content-Type", "application/json; charset=utf-8")],
        ping,
    )
    .await;
    s.ask("accept json alone", "POST", &path, &[auth, json, ("Accept", "application/json")], ping).await;
    s.ask("accept */*", "POST", &path, &[auth, json, ("Accept", "*/*")], ping).await;
    s.ask("accept split", "POST", &path, &[auth, json, ("Accept", "application/*;q=0.9"), ("Accept", "text/*")], ping)
        .await;
    rpc(s, "cross-site", at, "", &[("Sec-Fetch-Site", "cross-site")], ping).await;
    rpc(s, "same-origin", at, "", &[("Sec-Fetch-Site", "same-origin")], ping).await;
    rpc(s, "foreign origin", at, "", &[("Origin", "https://evil.example")], ping).await;
    let origin = s.base.clone();
    rpc(s, "own origin", at, "", &[("Origin", &origin)], ping).await;
    rpc(s, "last event id", at, "", &[("Last-Event-ID", "1")], ping).await;
    rpc(s, "empty body", at, "", &[], "").await;
    rpc(s, "empty batch", at, "", &[], "[]").await;
    rpc(s, "malformed", at, "", &[], "{").await;
    rpc(s, "not an object", at, "", &[], "5").await;
    rpc(s, "trailing data", at, "", &[], &format!("{ping} x")).await;
    rpc(s, "batch with junk", at, "", &[], &format!("[{ping},5]")).await;
    rpc(s, "method a number", at, "", &[], r#"{"jsonrpc":"2.0","id":1,"method":5}"#).await;
    for (i, body) in [
        "null",
        "  ",
        "x",
        r#"{"jsonrpc":2,"id":1,"method":"ping"}"#,
        r#"{"Jsonrpc":"2.0","id":1,"method":"ping"}"#,
        r#"{"jsonrpc":"2.0","id":1,"method":"ping",}"#,
        r#"{"jsonrpc":"2.0","id":1 "method":"ping"}"#,
        r#"{"jsonrpc":"2.0","id":1,"method":"ping","error":5}"#,
        r#"{"jsonrpc":"2.0","id":1,"method":"ping","params":nul}"#,
        r#"{"jsonrpc":"2.0","id":1,"method":"p\x"}"#,
        r#"{"jsonrpc":"2.0","id":1e400,"method":"ping"}"#,
        r#"{"jsonrpc":"2.0","id":-0.5,"method":"ping"}"#,
        r#"{"jsonrpc":"2.0","id":1,"method":null}"#,
        r#"[{"jsonrpc":"2.0","id":1,"method":"ping"}] x"#,
    ]
    .into_iter()
    .enumerate()
    {
        rpc(s, &format!("odd body {i}"), at, "", &[], body).await;
    }
    rpc(
        s,
        "too big",
        at,
        "",
        &[],
        &format!(r#"{{"jsonrpc":"2.0","id":1,"method":"ping","params":{{"x":"{}"}}}}"#, "a".repeat(1 << 20)),
    )
    .await;
    s.ask("HEAD", "HEAD", &path, &[auth], "").await;
    rpc(s, "version 1.0", at, "", &[], r#"{"jsonrpc":"1.0","id":1,"method":"ping"}"#).await;
    rpc(s, "bool id", at, "", &[], r#"{"jsonrpc":"2.0","id":true,"method":"ping"}"#).await;
    rpc(s, "object id", at, "", &[], r#"{"jsonrpc":"2.0","id":{},"method":"ping"}"#).await;
    rpc(s, "no method, no id", at, "", &[], r#"{"jsonrpc":"2.0"}"#).await;
    rpc(s, "a response", at, "", &[], r#"{"jsonrpc":"2.0","id":1,"result":{}}"#).await;
    rpc(s, "float id", at, "", &[], r#"{"jsonrpc":"2.0","id":1.7,"method":"ping"}"#).await;
    rpc(s, "string id", at, "", &[], r#"{"jsonrpc":"2.0","id":"a<b","method":"ping"}"#).await;
    rpc(
        s,
        "batch",
        at,
        "",
        &[],
        r#"[{"jsonrpc":"2.0","id":1,"method":"ping"},{"jsonrpc":"2.0","id":2,"method":"resources/list"}]"#,
    )
    .await;
    rpc(s, "batch, 2025-06-18", at, "2025-06-18", &[], &format!("[{ping}]")).await;
    rpc(s, "unknown method", at, "", &[], r#"{"jsonrpc":"2.0","id":1,"method":"foo/bar"}"#).await;
    rpc(s, "unknown method, new", at, "2026-07-28", &[], r#"{"jsonrpc":"2.0","id":1,"method":"foo/bar"}"#).await;
    rpc(s, "notification", at, "", &[], r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#).await;
    rpc(s, "notification with id", at, "", &[], r#"{"jsonrpc":"2.0","id":1,"method":"notifications/initialized"}"#)
        .await;
    rpc(s, "call without id", at, "", &[], r#"{"jsonrpc":"2.0","method":"tools/list"}"#).await;
    rpc(s, "call without params", at, "", &[], r#"{"jsonrpc":"2.0","id":1,"method":"tools/call"}"#).await;
    rpc(s, "call, null params", at, "", &[], r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":null}"#).await;

    // The methods.
    let init = |v: &str| {
        format!(
            r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocolVersion":"{v}","capabilities":{{}},"clientInfo":{{"name":"t","version":"1"}}}}}}"#
        )
    };
    rpc(s, "initialize 2025-06-18", at, "", &[], &init("2025-06-18")).await;
    rpc(s, "initialize 2026-07-28", at, "", &[], &init("2026-07-28")).await;
    rpc(s, "initialize x", at, "2025-11-25", &[], &init("x")).await;
    rpc(s, "initialize, null params", at, "", &[], r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":null}"#)
        .await;
    rpc(
        s,
        "initialize, bad version",
        at,
        "",
        &[],
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":5}}"#,
    )
    .await;
    rpc(
        s,
        "list before initialize",
        at,
        "",
        &[],
        &format!(r#"[{{"jsonrpc":"2.0","id":2,"method":"tools/list"}},{}]"#, init("2025-03-26")),
    )
    .await;
    rpc(
        s,
        "initialize twice",
        at,
        "",
        &[],
        &format!("[{},{}]", init("2025-03-26"), init("2025-03-26").replace("\"id\":1", "\"id\":2")),
    )
    .await;
    rpc(s, "tools/list", at, "", &[], r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#).await;
    rpc(s, "tools/list, bad params", at, "", &[], r#"{"jsonrpc":"2.0","id":1,"method":"tools/list","params":[1]}"#)
        .await;
    rpc(
        s,
        "tools/list, cursor",
        at,
        "",
        &[],
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{"cursor":"abc"}}"#,
    )
    .await;
    rpc(s, "ping", at, "", &[], ping).await;
    rpc(s, "ping, bad params", at, "", &[], r#"{"jsonrpc":"2.0","id":1,"method":"ping","params":"x"}"#).await;
    rpc(s, "resources/list", at, "", &[], r#"{"jsonrpc":"2.0","id":1,"method":"resources/list"}"#).await;
    rpc(s, "templates", at, "", &[], r#"{"jsonrpc":"2.0","id":1,"method":"resources/templates/list"}"#).await;
    rpc(s, "prompts/list", at, "", &[], r#"{"jsonrpc":"2.0","id":1,"method":"prompts/list"}"#).await;
    rpc(s, "prompts/get", at, "", &[], r#"{"jsonrpc":"2.0","id":1,"method":"prompts/get","params":{"name":"x"}}"#)
        .await;
    rpc(s, "complete, no ref", at, "", &[], r#"{"jsonrpc":"2.0","id":1,"method":"completion/complete","params":{}}"#)
        .await;
    rpc(
        s,
        "complete",
        at,
        "",
        &[],
        r#"{"jsonrpc":"2.0","id":1,"method":"completion/complete","params":{"ref":{"type":"ref/prompt","name":"x"},"argument":{"name":"a","value":"b"}}}"#,
    )
    .await;
    rpc(
        s,
        "setLevel",
        at,
        "",
        &[],
        r#"{"jsonrpc":"2.0","id":1,"method":"logging/setLevel","params":{"level":"debug"}}"#,
    )
    .await;
    rpc(s, "discover, old", at, "", &[], r#"{"jsonrpc":"2.0","id":1,"method":"server/discover"}"#).await;
    rpc(
        s,
        "listen, no notifications",
        at,
        "",
        &[],
        r#"{"jsonrpc":"2.0","id":1,"method":"subscriptions/listen","params":{}}"#,
    )
    .await;

    // The tools.
    rpc(s, "unknown tool", at, "", &[], r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"nope"}}"#)
        .await;
    rpc(s, "tool, no name", at, "", &[], r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{}}"#).await;
    let status = call(s, "aide_status", at, "aide_status", "{}").await;
    let inbox = status["messages"]["push"]["uri"].as_str().unwrap_or("").to_string();
    let client = inbox.trim_start_matches("aide://inbox/").to_string();
    s.name(&client, "client");
    call(s, "aide_status as Bob", at, "aide_status", r#"{"as":"Bob"}"#).await;
    call(s, "aide_status as !!", at, "aide_status", r#"{"as":"!!"}"#).await;
    call(s, "aide_status, args a list", at, "aide_status", "[1]").await;

    // Doorbells: an agent asks for one with a link its owner opens
    // (R1c-4); the link's page.
    let wake = call(s, "message_wake", at, "message_wake", "{}").await;
    let link = wake["wake"]["link"].as_str().unwrap_or("").to_string();
    let code = link.rsplit('=').next().unwrap_or("").to_string();
    call(s, "message_wake as Tech Demos", at, "message_wake", r#"{"as":"Tech Demos"}"#).await;
    call(s, "message_wake as !!", at, "message_wake", r#"{"as":"!!"}"#).await;
    let url = r#"{"url":"https://example.com/hook","authorization":"Bearer k"}"#;
    call(s, "message_wake, a url", at, "message_wake", url).await;
    call(s, "message_wake, an http url", at, "message_wake", r#"{"url":"http://example.com/hook"}"#).await;
    call(s, "message_wake, a bad url", at, "message_wake", r#"{"url":"not a url"}"#).await;
    let secret = r#"{"url":"https://example.com/h","signing_secret":"whsec_c2VjcmV0c2VjcmV0c2VjcmV0c2VjcmV0"}"#;
    call(s, "message_wake, a secret", at, "message_wake", secret).await;
    call(s, "message_wake, a bad secret", at, "message_wake", r#"{"signing_secret":"whsec_!!"}"#).await;
    call(s, "message_wake, as a number", at, "message_wake", r#"{"as":5}"#).await;
    call(s, "message_wake, args a list", at, "message_wake", "[1]").await;
    call(s, "aide_status, a doorbell asked for", at, "aide_status", "{}").await;
    let mcp_headers = s.headers;
    s.headers = HEADERS;
    s.ask("wake page", "GET", &format!("/wake/{code}"), &[], "").await;
    s.ask("wake page, HEAD", "HEAD", &format!("/wake/{code}"), &[], "").await;
    s.ask("wake page, POST", "POST", &format!("/wake/{code}"), &[], "").await;
    s.ask("wake page, a bad code", "GET", "/wake/nope", &[], "").await;
    s.ask("wake page, deeper", "GET", &format!("/wake/{code}/x"), &[], "").await;
    s.headers = mcp_headers;

    let read =
        |uri: &str| format!(r#"{{"jsonrpc":"2.0","id":1,"method":"resources/read","params":{{"uri":"{uri}"}}}}"#);
    rpc(s, "read own inbox", at, "", &[], &read(&inbox)).await;
    rpc(s, "read own inbox as bob", at, "", &[], &read(&format!("{inbox}?as=bob"))).await;
    rpc(s, "read another inbox", at, "", &[], &read("aide://inbox/c_other")).await;
    rpc(s, "read no inbox", at, "", &[], &read("aide://elsewhere")).await;
    let sub = format!(r#"{{"jsonrpc":"2.0","id":1,"method":"resources/subscribe","params":{{"uri":"{inbox}"}}}}"#);
    rpc(s, "subscribe, old", at, "", &[], &sub).await;
    rpc(s, "unsubscribe", at, "", &[], &sub.replace("resources/subscribe", "resources/unsubscribe")).await;

    let machines = call(s, "machine_list", at, "machine_list", "{}").await;
    let machine = machines["machines"][0]["id"].as_str().unwrap_or("").to_string();
    call(s, "project_list", at, "project_list", &format!(r#"{{"machine":"{machine}"}}"#)).await;
    let started = call(
        s,
        "session_start",
        at,
        "session_start",
        &format!(r#"{{"machine":"{machine}","project":"demo","prompt":"say hello"}}"#),
    )
    .await;
    let session = started["session"]["session_id"].as_str().unwrap_or("").to_string();
    assert!(!session.is_empty(), "session_start: {started}");
    call(s, "session_get", at, "session_get", &format!(r#"{{"machine":"{machine}","session":"{session}"}}"#)).await;
    settled(s, at, &machine).await;
    call(s, "session_list", at, "session_list", &format!(r#"{{"machine":"{machine}"}}"#)).await;
    call(s, "session_start, no project", at, "session_start", &format!(r#"{{"machine":"{machine}","prompt":"x"}}"#))
        .await;
    call(s, "session_start, bad flag", at, "session_start", r#"{"machine":5}"#).await;
    call(s, "message_list", at, "message_list", "{}").await;

    // Uploads.
    call(s, "upload, no name", at, "file_upload", "{}").await;
    let up = call(s, "upload", at, "file_upload", r#"{"name":"dir/notes.txt"}"#).await;
    let file = up["upload"]["file"].as_str().unwrap_or("").to_string();
    s.name(&file, "upload");
    let attach =
        |f: &str| format!(r#"{{"machine":"{machine}","project":"demo","prompt":"say got it","attach":["{f}"]}}"#);
    call(s, "attach before the PUT", at, "session_start", &attach(&file)).await;
    let up_path = format!("/mcp/upload/{file}");
    s.ask("upload by POST", "POST", &up_path, &[], "x").await;
    s.ask("upload", "PUT", &up_path, &[], "hello, file\n").await;
    s.ask("upload again", "PUT", &up_path, &[], "again").await;
    s.ask("upload nowhere", "PUT", "/mcp/upload/up_nope", &[], "x").await;
    call(s, "attach unknown", at, "session_start", &attach("up_nope")).await;
    call(s, "attach", at, "session_start", &attach(&file)).await;
    call(s, "attach, sent already", at, "session_start", &attach(&file)).await;

    // The new protocol (SEP-2575), with its headers.
    let new_list = format!(r#"{{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{{{META}}}}}"#);
    rpc(s, "new: no Mcp-Method", at, "2026-07-28", &[], &new_list).await;
    rpc(s, "new: wrong Mcp-Method", at, "2026-07-28", &[("Mcp-Method", "ping")], &new_list).await;
    rpc(s, "new: tools/list", at, "2026-07-28", &[("Mcp-Method", "tools/list")], &new_list).await;
    rpc(
        s,
        "new: no meta",
        at,
        "2026-07-28",
        &[("Mcp-Method", "tools/list")],
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
    )
    .await;
    rpc(s, "new: meta, no header", at, "", &[], &new_list).await;
    rpc(s, "new: meta differs", at, "2025-11-25", &[], &new_list).await;
    rpc(
        s,
        "new: no capabilities",
        at,
        "2026-07-28",
        &[("Mcp-Method", "tools/list")],
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28"}}}"#,
    )
    .await;
    let discover = format!(r#"{{"jsonrpc":"2.0","id":1,"method":"server/discover","params":{{{META}}}}}"#);
    rpc(s, "new: discover", at, "2026-07-28", &[("Mcp-Method", "server/discover")], &discover).await;
    let new_init = format!(
        r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{{META},"protocolVersion":"2026-07-28"}}}}"#
    );
    rpc(s, "new: initialize", at, "2026-07-28", &[("Mcp-Method", "initialize")], &new_init).await;
    let new_call = format!(
        r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{{META},"name":"aide_status","arguments":{{}}}}}}"#
    );
    rpc(s, "new: call, no Mcp-Name", at, "2026-07-28", &[("Mcp-Method", "tools/call")], &new_call).await;
    rpc(
        s,
        "new: call, wrong Mcp-Name",
        at,
        "2026-07-28",
        &[("Mcp-Method", "tools/call"), ("Mcp-Name", "x")],
        &new_call,
    )
    .await;
    rpc(s, "new: call", at, "2026-07-28", &[("Mcp-Method", "tools/call"), ("Mcp-Name", "aide_status")], &new_call)
        .await;
    let new_read =
        format!(r#"{{"jsonrpc":"2.0","id":1,"method":"resources/read","params":{{{META},"uri":"{inbox}"}}}}"#);
    rpc(s, "new: read", at, "2026-07-28", &[("Mcp-Method", "resources/read"), ("Mcp-Name", &inbox)], &new_read).await;
    let new_unknown = format!(r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{{META},"name":"nope"}}}}"#);
    rpc(s, "new: unknown tool", at, "2026-07-28", &[("Mcp-Method", "tools/call"), ("Mcp-Name", "nope")], &new_unknown)
        .await;
    let future = new_list.replace("\"2026-07-28\"", "\"2099-01-01\"");
    rpc(s, "new: future version", at, "2099-01-01", &[("Mcp-Method", "tools/list")], &future).await;

    // Listens (R1c-6): those that end at once, then one held open.
    let listen = |n: &str| {
        format!(r#"{{"jsonrpc":"2.0","id":7,"method":"subscriptions/listen","params":{{{META},"notifications":{n}}}}}"#)
    };
    let lh: &[(&str, &str)] = &[("Mcp-Method", "subscriptions/listen")];
    rpc(s, "listen: nothing", at, "2026-07-28", lh, &listen("{}")).await;
    rpc(s, "listen: prompts", at, "2026-07-28", lh, &listen(r#"{"promptsListChanged":true}"#)).await;
    rpc(s, "listen: false", at, "2026-07-28", lh, &listen(r#"{"toolsListChanged":false,"resourceSubscriptions":[]}"#))
        .await;
    rpc(s, "listen: no notifications", at, "2026-07-28", lh, &listen("null")).await;
    rpc(s, "listen: a list", at, "2026-07-28", lh, &listen("[]")).await;
    rpc(s, "listen: a bad flag", at, "2026-07-28", lh, &listen(r#"{"toolsListChanged":1}"#)).await;
    rpc(s, "listen: a bad list", at, "2026-07-28", lh, &listen(r#"{"resourceSubscriptions":"x"}"#)).await;
    rpc(s, "listen: a bad uri", at, "2026-07-28", lh, &listen(r#"{"resourceSubscriptions":[1]}"#)).await;
    rpc(
        s,
        "listen: another inbox",
        at,
        "2026-07-28",
        lh,
        &listen(r#"{"resourceSubscriptions":["aide://inbox/c_other"]}"#),
    )
    .await;
    rpc(s, "listen: no inbox", at, "2026-07-28", lh, &listen(r#"{"resourceSubscriptions":["aide://x"]}"#)).await;
    let mine_then_bad = format!(r#"{{"resourceSubscriptions":["{inbox}","aide://inbox/c_other"]}}"#);
    rpc(s, "listen: mine, then another", at, "2026-07-28", lh, &listen(&mine_then_bad)).await;
    call(s, "aide_status, after a refused listen", at, "aide_status", "{}").await;
    let old = format!(
        r#"{{"jsonrpc":"2.0","id":7,"method":"subscriptions/listen","params":{{"notifications":{{"resourceSubscriptions":["{inbox}"]}}}}}}"#
    );
    rpc(s, "listen: old protocol", at, "", &[], &old).await;
    let auth = format!("Bearer {at}");
    let held_headers = [
        ("Authorization", auth.as_str()),
        ("Content-Type", "application/json"),
        ("Accept", "application/json, text/event-stream"),
        ("Mcp-Protocol-Version", "2026-07-28"),
        ("Mcp-Method", "subscriptions/listen"),
    ];
    let mine = format!(r#"{{"toolsListChanged":true,"resourceSubscriptions":["{inbox}","{inbox}?as=bob"]}}"#);
    let held = s.ask_held("listen: held", &format!("/mcp/{KEY}"), &held_headers, &listen(&mine)).await;
    call(s, "aide_status, listening", at, "aide_status", "{}").await;
    call(s, "aide_status as bob, listening", at, "aide_status", r#"{"as":"bob"}"#).await;
    drop(held);
    // The listen ends with its connection.
    let mut st = serde_json::Value::Null;
    for _ in 0..50 {
        st = tool_doc(
            &request(&s.base, "POST", &format!("/mcp/{KEY}"), &held_headers[..3], &call_body("aide_status", "{}"))
                .await,
        );
        if st["messages"]["push"]["subscribed"] == false {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(st["messages"]["push"]["subscribed"], false, "{st}");
    call(s, "aide_status, the listen gone", at, "aide_status", "{}").await;
}

/// A tools/call's body.
fn call_body(tool: &str, args: &str) -> String {
    format!(r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"{tool}","arguments":{args}}}}}"#)
}

/// HMAC-SHA256, as GitHub signs its deliveries.
fn hmac_sha256(key: &[u8], msg: &[u8]) -> String {
    let mut k = [0u8; 64];
    if key.len() > 64 {
        k[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let pad = |b: u8| k.iter().map(|x| x ^ b).collect::<Vec<u8>>();
    let inner = Sha256::digest([pad(0x36), msg.to_vec()].concat());
    let outer = Sha256::digest([pad(0x5c), inner.to_vec()].concat());
    outer.iter().map(|b| format!("{b:02x}")).collect()
}

const GENERIC_HOOK: &str = "hk_01genericgenericgeneric000";
const GITHUB_HOOK: &str = "hk_01githubgithubgithub000000";
const BUSY_HOOK: &str = "hk_01busybusybusybusybusybusy";
const HOOK_TOKEN: &str = "generic-token-1234";
const HOOK_SECRET: &str = "github-secret-5678";

/// A GitHub delivery, signed with the hook's secret.
async fn gh(s: &mut Side, path: &str, label: &str, event: &str, body: &str) -> Answer {
    let sig = format!("sha256={}", hmac_sha256(HOOK_SECRET.as_bytes(), body.as_bytes()));
    let mut h = vec![("Content-Type", "application/json"), ("X-Hub-Signature-256", sig.as_str())];
    if !event.is_empty() {
        h.push(("X-GitHub-Event", event));
    }
    h.push(("X-GitHub-Delivery", label));
    s.ask(label, "POST", path, &h, body).await
}

/// The machine's hooks, put in the gateway's store as RegisterHook keeps
/// them.
fn put_hooks(dir: &Path, owner: &str, machine: &str) {
    let store = aide_mcpgw::Store::open(&dir.join("mcp.db")).unwrap();
    let vault = aide_mcpgw::Vault::key_file(&dir.join("mcp-vault.key"), false).unwrap();
    let hook = |id: &str, kind: &str, token: &str| aide_mcpgw::Hook {
        id: id.into(),
        owner_id: owner.into(),
        machine_id: machine.into(),
        kind: kind.into(),
        name: "Deploys".into(),
        token_hash: Sha256::digest(token.as_bytes()).to_vec(),
        sealed_secret: (kind == "github")
            .then(|| vault.seal(token.as_bytes(), format!("aide-hook:{id}").as_bytes()).unwrap()),
        created_at: 1_700_000_000_000,
        updated_at: 1_700_000_000_000,
    };
    store.put_hook(&hook(GENERIC_HOOK, "generic", HOOK_TOKEN)).unwrap();
    store.put_hook(&hook(GITHUB_HOOK, "github", HOOK_SECRET)).unwrap();
    store.put_hook(&hook(BUSY_HOOK, "generic", HOOK_TOKEN)).unwrap();
}

/// What the hooks put in the machine's inbox, opened with its key: each
/// event as the chat gets it, in the order they came.
fn hook_events(relay_db: &Path, key: &[u8], machine: &str) -> Vec<String> {
    let db = rusqlite::Connection::open(relay_db).unwrap();
    let mut q = db
        .prepare("SELECT id, sealed FROM messages WHERE sender LIKE 'hook:%' AND sealed IS NOT NULL ORDER BY received_at, rowid")
        .unwrap();
    let rows: Vec<(String, Vec<u8>)> =
        q.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(Result::unwrap).collect();
    rows.into_iter()
        .map(|(id, sealed)| {
            let m: aide_proto::aide::inbox::v1::SignedMessage =
                aide_identity::open_message(key, machine, &id, &sealed).unwrap();
            let e = m.hook_event.as_option().unwrap();
            format!("{} {} {} {} test={}\n{}", e.hook_id, e.receipt_id == id, e.source, e.event, e.test, e.text)
        })
        .collect()
}

/// The owner of the gateway's one connection.
fn owner_of(dir: &Path) -> String {
    let store = aide_mcpgw::Store::open(&dir.join("mcp.db")).unwrap();
    store.list_connections(&aide_mcpgw::ConnectionFilter::default()).unwrap()[0].owner_id.clone()
}

/// Inbound webhooks (R1c-5): the endpoint's answers, with the machine away
/// (its messages wait).
async fn hook_script(s: &mut Side) {
    let mh = s.headers;
    s.headers = HOOK_HEADERS;
    let generic = format!("/hooks/{GENERIC_HOOK}");
    let github = format!("/hooks/{GITHUB_HOOK}");
    let auth = format!("Bearer {HOOK_TOKEN}");
    let json = |extra: &[(&'static str, &'static str)]| {
        let mut h = vec![("Content-Type", "application/json")];
        h.extend_from_slice(extra);
        h
    };
    s.ask("hook: not an id", "POST", "/hooks/nope", &[], "{}").await;
    s.ask("hook: no such hook", "POST", "/hooks/hk_00000000000000000000000000", &[], "{}").await;
    s.ask("hook: GET", "GET", &generic, &[], "").await;
    s.ask("hook: deeper", "POST", &format!("{generic}/x"), &[], "").await;
    s.ask("hook: no token", "POST", &generic, &json(&[]), r#"{"message":"hi"}"#).await;
    s.ask("hook: wrong token", "POST", &generic, &[("Authorization", "Bearer nope")], r#"{"message":"hi"}"#).await;
    s.ask("hook: bearer lowercase", "POST", &generic, &[("Authorization", "bearer generic-token-1234")], "x").await;
    let a = auth.as_str();
    let first = s
        .ask(
            "hook: json",
            "POST",
            &generic,
            &[("Authorization", a), ("Content-Type", "application/json"), ("Idempotency-Key", "deploy-1")],
            r#"{"title":" v1.4.2 已上线 ","message":"生产部署完成","url":"https://example.com/d/1","event":"deploy"}"#,
        )
        .await;
    s.ask(
        "hook: json again",
        "POST",
        &generic,
        &[("Authorization", a), ("Content-Type", "application/json"), ("Idempotency-Key", "deploy-1")],
        r#"{"message":"another"}"#,
    )
    .await;
    s.ask("hook: text", "POST", &generic, &[("Authorization", a), ("X-Event-Type", "  note  ")], "  just text \n")
        .await;
    s.ask("hook: text, padded token", "POST", &generic, &[("Authorization", "Bearer  generic-token-1234 ")], "t").await;
    s.ask("hook: empty", "POST", &generic, &[("Authorization", a)], "  ").await;
    s.ask("hook: json, no type", "POST", &generic, &[("Authorization", a)], r#" {"text":"from text"}"#).await;
    s.ask("hook: json, bad", "POST", &generic, &[("Authorization", a), ("Content-Type", "application/json")], "{")
        .await;
    s.ask("hook: json, nothing", "POST", &generic, &[("Authorization", a), ("Content-Type", "application/json")], "{}")
        .await;
    s.ask("hook: json, null", "POST", &generic, &[("Authorization", a), ("Content-Type", "application/json")], "null")
        .await;
    s.ask("hook: json, a list", "POST", &generic, &[("Authorization", a), ("Content-Type", "text/x+json")], "[1]")
        .await;
    s.ask(
        "hook: json, a number",
        "POST",
        &generic,
        &[("Authorization", a), ("Content-Type", "application/json")],
        r#"{"message":5}"#,
    )
    .await;
    s.ask(
        "hook: json, folded names",
        "POST",
        &generic,
        &[("Authorization", a), ("Content-Type", "application/json; charset=utf-8")],
        r#"{"MESSAGE":"one","Message":"two","URL":"ftp://x","Event":"","other":[1]}"#,
    )
    .await;
    s.ask(
        "hook: json, trailing",
        "POST",
        &generic,
        &[("Authorization", a), ("Content-Type", "application/json")],
        r#"{"message":"x"} 1"#,
    )
    .await;
    let big = "x".repeat(64 * 1024 + 1);
    s.ask("hook: too big", "POST", &generic, &[("Authorization", a)], &big).await;
    let receipt =
        serde_json::from_str::<serde_json::Value>(&first.body).unwrap()["receipt"].as_str().unwrap_or("").to_string();
    let rpath = format!("{generic}/receipts/{receipt}");
    s.ask("receipt: no token", "GET", &rpath, &[], "").await;
    s.ask("receipt", "GET", &rpath, &[("Authorization", a)], "").await;
    s.ask("receipt: HEAD", "HEAD", &rpath, &[("Authorization", a)], "").await;
    s.ask("receipt: POST", "POST", &rpath, &[("Authorization", a)], "").await;
    s.ask("receipt: none", "GET", &format!("{generic}/receipts/msg_x"), &[("Authorization", a)], "").await;
    s.ask(
        "receipt: another hook's",
        "GET",
        &format!("/hooks/{BUSY_HOOK}/receipts/{receipt}"),
        &[("Authorization", a)],
        "",
    )
    .await;

    // GitHub's.
    s.ask("github: unsigned", "POST", &github, &json(&[("X-GitHub-Event", "ping")]), "{}").await;
    s.ask("github: badly signed", "POST", &github, &json(&[("X-Hub-Signature-256", "sha256=00")]), "{}").await;
    s.ask("github: odd hex", "POST", &github, &json(&[("X-Hub-Signature-256", "sha256=0")]), "{}").await;
    gh(s, &github, "github: no event", "", "{}").await;
    gh(s, &github, "github: not json", "ping", "nope").await;
    gh(s, &github, "github: a list", "ping", "[]").await;
    gh(s, &github, "github: null", "ping", "null").await;
    gh(s, &github, "github: ping", "ping", r#"{"zen":"Keep it simple.","hook":{"type":"Repository","id":42,"events":["push","issues"]},"repository":{"full_name":"o/r"}}"#).await;
    gh(s, &github, "github: push", "push", r###"{"ref":"refs/heads/main","forced":true,"compare":"https://github.com/o/r/compare/a...b","pusher":{"name":"ann"},"sender":{"login":"ann-gh"},"repository":{"full_name":"o/r"},"commits":[{"id":"0123456789abcdef","message":"## **Fix** the thing\n\nbody"},{"id":"abc","message":"two"},{"id":"3"},{"id":"4"},{"id":"5"},{"id":"6"},{"id":"7"}]}"###).await;
    gh(s, &github, "github: merged", "pull_request", r#"{"action":"closed","pull_request":{"number":7,"merged":true,"title":"Add   the\nthing","html_url":"https://github.com/o/r/pull/7"},"sender":{"login":"bob"}}"#).await;
    gh(s, &github, "github: review", "pull_request_review", r#"{"action":"submitted","pull_request":{"number":7.0,"title":"T"},"review":{"state":"approved","body":"  lgtm  ","html_url":"https://x/r"},"sender":{"login":"cy"}}"#).await;
    gh(s, &github, "github: review comment", "pull_request_review_comment", r#"{"action":"created","pull_request":{"number":1e2},"comment":{"body":" nit ","html_url":"https://x/c"},"sender":{"login":"d"}}"#).await;
    gh(
        s,
        &github,
        "github: issue",
        "issues",
        r#"{"action":"opened","issue":{"number":3,"title":"Bug","html_url":"https://x/i"},"sender":{"login":"e"}}"#,
    )
    .await;
    gh(s, &github, "github: issue comment", "issue_comment", r#"{"action":"created","issue":{"number":3,"title":"Bug"},"comment":{"body":"me too","html_url":"https://x/ic"},"sender":{"login":"f"}}"#).await;
    gh(s, &github, "github: workflow", "workflow_run", r###"{"action":"completed","workflow_run":{"name":"ci","status":"completed","conclusion":"failure","head_branch":"main","display_title":"## Fix\nmore","html_url":"https://x/w"}}"###).await;
    gh(
        s,
        &github,
        "github: check run",
        "check_run",
        r#"{"action":"completed","check_run":{"status":"completed","html_url":"https://x/cr"}}"#,
    )
    .await;
    gh(s, &github, "github: release", "release", r#"{"action":"published","release":{"tag_name":"v1","name":"One","html_url":"https://x/rel"},"sender":{"login":"g"}}"#).await;
    gh(s, &github, "github: other", " star ", r#"{"action":"created","sender":{"login":"h"}}"#).await;
    gh(s, &github, "github: ping again", "ping", r#"{"zen":"Keep it simple.","hook":{"type":"Repository","id":42,"events":["push","issues"]},"repository":{"full_name":"o/r"}}"#).await;
    let big = format!(r#"{{"zen":"{}"}}"#, "z".repeat(2 << 20));
    let sig = format!("sha256={}", hmac_sha256(HOOK_SECRET.as_bytes(), big.as_bytes()));
    s.ask("github: too big", "POST", &github, &[("X-GitHub-Event", "ping"), ("X-Hub-Signature-256", &sig)], &big).await;
    let secret_auth = format!("Bearer {HOOK_SECRET}");
    s.ask("github: receipt, the token", "GET", &format!("{github}/receipts/msg_x"), &[("Authorization", a)], "").await;
    s.ask(
        "github: receipt, the secret",
        "GET",
        &format!("{github}/receipts/msg_x"),
        &[("Authorization", &secret_auth)],
        "",
    )
    .await;

    // At most 30 a minute a hook.
    let busy = format!("/hooks/{BUSY_HOOK}");
    for _ in 0..30 {
        request(&s.base, "POST", &busy, &[("Authorization", a)], "busy").await;
    }
    s.ask("hook: the 31st in a minute", "POST", &busy, &[("Authorization", a)], "busy").await;
    s.headers = mh;
}

/// Whether any receipt in v still waits for its recipient.
fn waits(v: &serde_json::Value) -> bool {
    match v {
        serde_json::Value::Object(o) => {
            o.get("recipients").and_then(|r| r.as_array()).is_some_and(|r| r.iter().any(|x| x["state"] == "waiting"))
                || o.values().any(waits)
        }
        serde_json::Value::Array(a) => a.iter().any(waits),
        _ => false,
    }
}

/// Waits (unrecorded) until the sessions' receipts settled: the machine
/// hands its notices to the post office as it can, after the turn.
async fn settled(s: &Side, at: &str, machine: &str) {
    let body = format!(
        r#"{{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{{"name":"session_list","arguments":{{"machine":"{machine}"}}}}}}"#
    );
    let auth = format!("Bearer {at}");
    let h = [
        ("Authorization", auth.as_str()),
        ("Content-Type", "application/json"),
        ("Accept", "application/json, text/event-stream"),
    ];
    for _ in 0..100 {
        let a = request(&s.base, "POST", &format!("/mcp/{KEY}"), &h, &body).await;
        let doc = tool_doc(&a);
        let sessions = doc["sessions"].as_array().cloned().unwrap_or_default();
        if !sessions.is_empty() && sessions.iter().all(|x| x["receipt"].is_object()) && !waits(&doc) {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    panic!("the sessions' receipts did not settle");
}

/// A machine logged in to the relay, in dir: a fake coding agent, projects
/// "demo" in place and "wt" in worktrees.
async fn machine(r: &Relay, dir: &Path) -> Arc<Machine> {
    let n = Machine::open(aide_machine::Config {
        data_dir: dir.join("m1"),
        providers: [("claude".to_string(), Arc::new(aide_provider::fake::Provider) as _)].into(),
        ..Default::default()
    })
    .unwrap();
    n.log_in(&r.url, ACCOUNT, PASSWORD, "m1", &mut std::io::sink()).await.unwrap();
    for (id, workspace) in [("demo", Workspace::WORKSPACE_IN_PLACE), ("wt", Workspace::WORKSPACE_WORKTREE)] {
        let path = dir.join(id);
        std::fs::create_dir(&path).unwrap();
        std::fs::write(path.join("README.md"), "x\n").unwrap();
        for args in
            ["init -q -b main", "add -A", "-c user.name=t -c user.email=t@t -c commit.gpgsign=false commit -q -m init"]
        {
            let st = std::process::Command::new("git").args(args.split(' ')).current_dir(&path).status().unwrap();
            assert!(st.success(), "git {args}");
        }
        let add = AddProject {
            project_id: id.into(),
            path: path.to_str().unwrap().into(),
            workspace: workspace.into(),
            ..Default::default()
        };
        let command = Some(admin_command::Command::AddProject(Box::new(add)));
        n.apply_local(AdminCommand { command, ..Default::default() }).await.unwrap();
    }
    n
}

/// Connects an app and gets its access token.
async fn access_token(s: &mut Side) -> String {
    let client = register(s, "app").await;
    s.name(&client, "app");
    let verifier = "v".repeat(43);
    let code = connect(s, "app", &client, &verifier).await;
    let form = format!(
        "grant_type=authorization_code&code={code}&redirect_uri={}&client_id={client}&code_verifier={verifier}&resource={}/mcp/{KEY}",
        enc(REDIRECT),
        enc(&s.base)
    );
    tokens(s, "app tokens", &form).await.0
}

/// Values that differ by nature: times, and the machine's own.
fn settle(label: &str, text: &str, dir: &Path, machine: &str) -> String {
    let mut t = text.replace(dir.to_str().unwrap(), "<machine dir>").replace(machine, "<machine>");
    for (re, to) in [
        (r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(\.\d+)?(Z|[+-]\d\d:\d\d)", "<time>"),
        // A session's id: its machine's, then a ULID.
        (r"s_[a-z0-9]{8}_[0-9a-z]{26}", "<session>"),
        (r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}", "<uuid>"),
        (r"o_[a-z0-9]{24}", "<owner>"),
        (r"msg_[0-9a-z]{26}", "<message>"),
        // A wake link's code.
        (r"\b[a-z2-7]{24}\b", "<wake code>"),
        // How long the relay took to answer.
        (r"· \d+ ms", "· <ms>"),
    ] {
        t = regex::Regex::new(re).unwrap().replace_all(&t, to).into_owned();
    }
    if ["session_start", "attach"].contains(&label) {
        // How far its turn is by then differs from run to run.
        for (re, to) in [
            (r#"\\?"receipt\\?": ?\{.*?\\?"turn\\?": ?\d+[\\n ]*\},(\\n +)?"#, ""),
            (
                r#"(\\?"(agent_session_id|last_event_seq|last_message|result|state|state_text|status|turns|input_tokens|output_tokens|summary)\\?": ?)(\\?"[^"]*"|\d+)"#,
                "$1_",
            ),
        ] {
            t = regex::Regex::new(re).unwrap().replace_all(&t, to).into_owned();
        }
    }
    t
}

#[tokio::test(flavor = "multi_thread")]
async fn the_mcp_server_answers_as_go() {
    let r = relay().await;
    r.server.start_gateway(&format!("{}/mcp/{KEY}", r.url), vec![]).unwrap();
    let mut s = Side::new(&r.url, MCP_HEADERS);
    let dir = tempfile::tempdir().unwrap();
    let m = machine(&r, dir.path()).await;
    let id = m.machine_id().to_string();
    let stop = tokio_util::sync::CancellationToken::new();
    let running = tokio::spawn({
        let (m, stop) = (m.clone(), stop.clone());
        async move { m.run(stop).await }
    });
    common::wait_for("connection of the machine", || m.connected()).await;
    let at = access_token(&mut s).await;
    s.answers.clear();
    mcp_script(&mut s, &at).await;

    // The machine goes; what hooks bring waits for it, sealed with its
    // inbox key.
    stop.cancel();
    running.await.unwrap().unwrap();
    let key = std::fs::read(dir.path().join("m1/keys/inbox.key")).unwrap();
    put_hooks(r.dir.path(), &owner_of(r.dir.path()), &id);
    hook_script(&mut s).await;
    let events = hook_events(&r.dir.path().join("relay.db"), &key, &id);
    assert!(events.len() > 20, "the events the hooks took: {}", events.len());
    s.as_go(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/golden/mcp.jsonl"), &events, |label, t| {
        settle(label, &t, dir.path(), &id)
    });
}

/// c's grant.
fn grant_of(c: &aide_mcpgw::Connection) -> Grant {
    aide_identity::unverified(&Signed::decode_from_slice(c.grant.as_deref().unwrap()).unwrap()).unwrap()
}

/// Asks until ok says so: a gateway names and links the connections of
/// before once it started, beside its other work.
async fn until(what: &str, mut ok: impl FnMut() -> bool) {
    for _ in 0..1000 {
        if ok() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("not {what} within 10 s");
}

/// A connection named as before 工单 #85, "Test (127.0.0.1)", is named by
/// its app alone once the gateway starts, in the gateway and on its grant,
/// signed again as the next version. One the owner renamed since keeps the
/// owner's name.
#[tokio::test(flavor = "multi_thread")]
async fn old_connection_names_are_renamed() {
    let (r, pc) = relay_and_pc().await;
    let url = format!("{}/mcp/{KEY}", r.url);
    r.server.start_gateway(&url, vec![]).unwrap();
    let mut s = Side::new(&r.url, HEADERS);
    let app = register(&mut s, "Test").await;
    connect(&mut s, "app", &app, &"v".repeat(43)).await;
    let db = aide_mcpgw::Store::open(&r.dir.path().join("mcp.db")).unwrap();
    let mut c = db.list_connections(&Default::default()).unwrap().remove(0);
    let relay = r.server.for_gateway();
    let dev = common::owner(&pc.dial().await).await;
    let listed = async || {
        let all = dev.list_clients(ListClientsRequest::default()).await.unwrap().into_owned().clients;
        assert_eq!(all.len(), 1);
        let g: Grant = aide_identity::unverified(all[0].grant.as_option().unwrap()).unwrap();
        (g.client_label, g.version)
    };
    for (now, after, version) in [("Test (127.0.0.1)", "Test", 3), ("My test", "My test", 4)] {
        let signed = relay.rename_grant(&c.grant_id, &grant_of(&c).client_label, now).unwrap().unwrap();
        c.grant = Some(signed.encode_to_vec());
        c.client_name = "Test (127.0.0.1)".into();
        db.put_connection(&c).unwrap();
        r.server.start_gateway(&url, vec![]).unwrap();
        until("renamed", || {
            c = db.get_connection(&c.id).unwrap().unwrap();
            c.client_name == "Test"
        })
        .await;
        let g = grant_of(&c);
        assert_eq!((g.client_label.as_str(), g.version, c.live()), (after, version, true));
        assert_eq!(listed().await, (after.to_string(), version));
    }
}

/// The same app connecting again is a new client, whose grant names the
/// clients of the app's earlier connections, oldest first, and not another
/// app's (工单 #234). A connection made before grants said so is told as the
/// gateway starts.
#[tokio::test(flavor = "multi_thread")]
async fn connecting_again_names_what_it_replaces() {
    let r = relay().await;
    let url = format!("{}/mcp/{KEY}", r.url);
    r.server.start_gateway(&url, vec![]).unwrap();
    let mut s = Side::new(&r.url, HEADERS);
    let v = "v".repeat(43);
    let app = register(&mut s, "app").await;
    let other = register(&mut s, "other").await;
    connect(&mut s, "first", &app, &v).await;
    connect(&mut s, "other", &other, &v).await;
    connect(&mut s, "second", &app, &v).await;
    connect(&mut s, "third", &app, &v).await;
    let db = aide_mcpgw::Store::open(&r.dir.path().join("mcp.db")).unwrap();
    let mut conns = db.list_connections(&Default::default()).unwrap();
    conns.retain(|c| c.client_id == app);
    conns.sort_by_key(|c| c.created_at);
    assert_eq!(conns.iter().map(|c| c.live()).collect::<Vec<_>>(), [false, false, true]);
    let grants: Vec<Grant> = conns.iter().map(grant_of).collect();
    let earlier = [grants[0].client_id.clone(), grants[1].client_id.clone()];
    assert!(grants[0].replaces_client_ids.is_empty());
    assert_eq!(grants[2].replaces_client_ids, earlier);

    let relay = r.server.for_gateway();
    let mut live = conns.remove(2);
    live.grant = Some(relay.set_grant_replaces(&live.grant_id, vec![]).unwrap().unwrap().encode_to_vec());
    db.put_connection(&live).unwrap();
    r.server.start_gateway(&url, vec![]).unwrap();
    until("linked", || {
        live = db.get_connection(&live.id).unwrap().unwrap();
        grant_of(&live).replaces_client_ids == earlier
    })
    .await;
    assert_eq!(grant_of(&live).version, grants[2].version + 2);
    let again = relay.set_grant_replaces(&live.grant_id, earlier.to_vec()).unwrap();
    assert!(again.is_none(), "signed again what it says already");
}
