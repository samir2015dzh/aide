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
    if method == "POST" {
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
        for h in HEADERS {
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
    let mut go = Side { base: info["url"].as_str().unwrap().into(), names: vec![], answers: vec![] };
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
    let mut rust = Side { base, names: vec![], answers: vec![] };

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
    })
    .unwrap();
    server.set_gateway(g.clone());
    let code = server.setup_code().unwrap();
    assert!(Command::new(&bin).args(["setup", &base, &code]).status().await.unwrap().success());
    let mut s = Side { base, names: vec![], answers: vec![] };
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
