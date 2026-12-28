//! The MCP gateway's authorization server against the Go one: the same
//! requests, from metadata and client registration through the consent page
//! to codes, tokens, refresh and revocation, asked of the Go relay with its
//! gateway (testdata/gomcpgw) and of this relay with aide-mcpgw, and every
//! answer compared: status, headers, body (random values named alike).
//! Then the connections each made, and the grants their relays signed.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;

use aide_identity::pb::{Grant, Signed};
use aide_relay::{Config, Server};
use base64::Engine;
use buffa::Message;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::process::Command;

const KEY: &str = "k3y";
const ACCOUNT: &str = "owner@example.com";
const PASSWORD: &str = "correct horse battery staple";
const REDIRECT: &str = "http://127.0.0.1:4321/callback";

fn go_mcpgw() -> PathBuf {
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let out = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("gomcpgw");
    let st = std::process::Command::new("go")
        .current_dir(&repo)
        .args(["build", "-o"])
        .arg(&out)
        .arg("./rust/crates/aide-relay/tests/testdata/gomcpgw")
        .status()
        .expect("go is needed for the MCP gateway tests");
    assert!(st.success(), "go build gomcpgw");
    out
}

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

/// One HTTP/1.1 request on a connection of its own.
async fn request(base: &str, method: &str, path: &str, headers: &[(&str, &str)], body: &str) -> Answer {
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
    s.write_all(req.as_bytes()).await.unwrap();
    let mut raw = Vec::new();
    s.read_to_end(&mut raw).await.unwrap();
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
        loop {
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

/// One relay under test, and the random values it gave, named.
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
        // A registration's time is its own.
        let mut body = a.body.clone();
        if let Ok(mut v) = serde_json::from_str::<serde_json::Value>(&body)
            && let Some(o) = v.as_object_mut()
            && o.contains_key("client_id_issued_at")
        {
            o.insert("client_id_issued_at".into(), 0.into());
            body = serde_json::to_string(&v).unwrap();
        }
        let mut text = format!("{}\n", a.status);
        for h in self.headers {
            for (k, v) in &a.headers {
                if k == h {
                    text += &format!("{k}: {v}\n");
                }
            }
        }
        text += "\n";
        text += &body;
        self.answers.push((label.to_string(), text));
        a
    }

    fn renamed(&self) -> Vec<(String, String)> {
        self.answers.iter().map(|(l, t)| (l.clone(), self.normalise(t))).collect()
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

/// What is asked of each relay.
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

/// What each relay stored of its connections, and the grants it signed.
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

#[tokio::test(flavor = "multi_thread")]
async fn the_authorization_server_answers_as_go() {
    let bin = tokio::task::spawn_blocking(go_mcpgw).await.unwrap();

    // The Go relay and its gateway.
    let mut child = Command::new(&bin)
        .args(["serve", KEY])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).await.unwrap();
    let info: serde_json::Value = serde_json::from_str(&line).unwrap();
    let mut go = Side { base: info["url"].as_str().unwrap().into(), headers: HEADERS, names: vec![], answers: vec![] };
    let go_dir = PathBuf::from(info["dir"].as_str().unwrap());

    // This relay and its gateway.
    let dir = tempfile::tempdir().unwrap();
    let server: Arc<Server> =
        Server::open(Config { data_dir: dir.path().to_path_buf(), ..Default::default() }).unwrap();
    let ln = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", ln.local_addr().unwrap());
    tokio::spawn(server.clone().serve(ln));
    server.start_gateway(&format!("{base}/mcp/{KEY}"), vec![]).unwrap();
    let code = server.setup_code().unwrap();
    let st = Command::new(&bin).args(["setup", &base, &code]).status().await.unwrap();
    assert!(st.success(), "set the Rust relay up");
    let mut rust = Side { base, headers: HEADERS, names: vec![], answers: vec![] };

    script(&mut go).await;
    script(&mut rust).await;

    let (g, r) = (go.renamed(), rust.renamed());
    assert_eq!(g.len(), r.len());
    let mut wrong = Vec::new();
    for ((label, gt), (_, rt)) in g.iter().zip(&r) {
        if gt != rt {
            wrong.push(format!("── {label}\n-- Go:\n{gt}\n-- Rust:\n{rt}\n"));
        }
    }
    assert!(wrong.is_empty(), "{} of {} answers differ:\n{}", wrong.len(), g.len(), wrong.join("\n"));

    let (gc, rc) = (connections(&go_dir, &go), connections(dir.path(), &rust));
    assert_eq!(gc, rc, "the connections and their grants");
    assert_eq!(gc.len(), 3);
    drop(child.stdin.take());
    let _ = child.wait().await;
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
    let bin = tokio::task::spawn_blocking(go_mcpgw).await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let server: Arc<Server> =
        Server::open(Config { data_dir: dir.path().to_path_buf(), ..Default::default() }).unwrap();
    let ln = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", ln.local_addr().unwrap());
    tokio::spawn(server.clone().serve(ln));
    let skew = Arc::new(AtomicI64::new(0));
    let clock = skew.clone();
    let g = aide_mcpgw::Gateway::new(aide_mcpgw::Config {
        issuer: base.clone(),
        resource_url: format!("{base}/mcp/{KEY}"),
        relay: server.for_gateway(),
        store: aide_mcpgw::Store::open(&dir.path().join("mcp.db")).unwrap(),
        vault: aide_mcpgw::Vault::key_file(&dir.path().join("mcp-vault.key"), true).unwrap(),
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
    })
    .unwrap();
    server.set_gateway(g.clone());
    let code = server.setup_code().unwrap();
    assert!(Command::new(&bin).args(["setup", &base, &code]).status().await.unwrap().success());
    let mut s = Side { base, headers: HEADERS, names: vec![], answers: vec![] };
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
        let st = aide_mcpgw::Store::open(&dir.path().join("mcp.db")).unwrap();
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
    let st = aide_mcpgw::Store::open(&dir.path().join("mcp.db")).unwrap();
    let all = st.list_connections(&aide_mcpgw::ConnectionFilter::default()).unwrap();
    assert_eq!(all.iter().filter(|c| c.end_reason == "its tokens expired").count(), 9);
}

// ---------------------------------------------------------------------------
// The MCP endpoint (R1c-3): the protocol as the MCP go-sdk speaks it, and
// the tools, run against a Go machine logged in to each relay.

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

/// What is asked of each MCP endpoint.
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

/// Starts a Go machine logged in to the relay at base: the process, and
/// what it printed.
async fn machine(bin: &Path, base: &str) -> (tokio::process::Child, serde_json::Value) {
    let mut child = Command::new(bin)
        .args(["machine", base])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).await.unwrap();
    (child, serde_json::from_str(&line).unwrap_or_else(|_| panic!("the machine: {line:?}")))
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
fn settle(text: &str, machine: &serde_json::Value) -> String {
    let mut t = text.to_string();
    if let Some(dir) = machine["dir"].as_str() {
        t = t.replace(dir, "<machine dir>");
    }
    if let Some(id) = machine["machineId"].as_str() {
        t = t.replace(id, "<machine>");
    }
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
    t
}

#[tokio::test(flavor = "multi_thread")]
async fn the_mcp_server_answers_as_go() {
    let bin = tokio::task::spawn_blocking(go_mcpgw).await.unwrap();
    let mut child = Command::new(&bin)
        .args(["serve", KEY])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).await.unwrap();
    let info: serde_json::Value = serde_json::from_str(&line).unwrap();
    let mut go =
        Side { base: info["url"].as_str().unwrap().into(), headers: MCP_HEADERS, names: vec![], answers: vec![] };

    let dir = tempfile::tempdir().unwrap();
    let server: Arc<Server> =
        Server::open(Config { data_dir: dir.path().to_path_buf(), ..Default::default() }).unwrap();
    let ln = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", ln.local_addr().unwrap());
    tokio::spawn(server.clone().serve(ln));
    server.start_gateway(&format!("{base}/mcp/{KEY}"), vec![]).unwrap();
    let code = server.setup_code().unwrap();
    let st = Command::new(&bin).args(["setup", &base, &code]).status().await.unwrap();
    assert!(st.success(), "set the Rust relay up");
    let mut rust = Side { base, headers: MCP_HEADERS, names: vec![], answers: vec![] };

    let (mut gm, gmi) = machine(&bin, &go.base).await;
    let (mut rm, rmi) = machine(&bin, &rust.base).await;
    let go_at = access_token(&mut go).await;
    let rust_at = access_token(&mut rust).await;
    go.answers.clear();
    rust.answers.clear();

    mcp_script(&mut go, &go_at).await;
    mcp_script(&mut rust, &rust_at).await;

    let g: Vec<(String, String)> = go.renamed().into_iter().map(|(l, t)| (l, settle(&t, &gmi))).collect();
    let r: Vec<(String, String)> = rust.renamed().into_iter().map(|(l, t)| (l, settle(&t, &rmi))).collect();
    if std::env::var_os("MCP_DUMP").is_some() {
        for (l, t) in &g {
            eprintln!("── {l}\n{t}\n");
        }
    }
    assert_eq!(g.len(), r.len());
    let mut wrong = Vec::new();
    for ((label, gt), (_, rt)) in g.iter().zip(&r) {
        if gt != rt {
            wrong.push(format!("── {label}\n-- Go:\n{gt}\n-- Rust:\n{rt}\n"));
        }
    }
    assert!(wrong.is_empty(), "{} of {} answers differ:\n{}", wrong.len(), g.len(), wrong.join("\n"));
    for m in [&mut gm, &mut rm, &mut child] {
        drop(m.stdin.take());
        let _ = m.wait().await;
    }
}
