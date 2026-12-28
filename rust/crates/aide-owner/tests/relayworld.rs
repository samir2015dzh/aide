//! aide-owner on a real relay: setting a relay up and logging in, the
//! device admitted as the owner, its status, signing out and in, leaving
//! once removed (the Go relay, seen from a Go device), and what the relay
//! keeps of its push registration, information boundary and contact cards,
//! read back as Go reads them; and the same steps on the Rust relay. Also
//! Go's setup_test (a blocked relay fails before the password goes
//! anywhere).

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use aide_owner::{Config, Device};
use aide_proto::aide::local::v1::{LogInRequest, RegisterPushRequest, SetupRequest, SignInRequest};
use connectrpc::ErrorCode;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

const ACCOUNT: &str = "owner";
const PASSWORD: &str = "correct horse battery";

fn quiet(dir: &Path) -> Config {
    let mut cfg = Config::new(dir);
    cfg.log = Arc::new(|_, _, _| {});
    cfg
}

fn helper() -> &'static Path {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| {
        let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let bin = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("aide-owner-goworld");
        let st = Command::new("go")
            .current_dir(&repo)
            .args(["build", "-o"])
            .arg(&bin)
            .arg("./rust/crates/aide-owner/tests/testdata/goworld")
            .status()
            .expect("go build");
        assert!(st.success(), "go build of goworld failed");
        bin
    })
}

/// The Go relay and the Go device (testdata/goworld).
struct GoWorld {
    child: Child,
    stdin: Option<ChildStdin>,
    out: BufReader<ChildStdout>,
    url: String,
    code: String,
}

impl GoWorld {
    fn start() -> GoWorld {
        let mut child = Command::new(helper()).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().expect("goworld");
        let stdin = child.stdin.take();
        let mut out = BufReader::new(child.stdout.take().unwrap());
        let mut line = String::new();
        out.read_line(&mut line).unwrap();
        let v: Value = serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: {line:?}"));
        GoWorld { child, stdin, out, url: v["url"].as_str().unwrap().into(), code: v["code"].as_str().unwrap().into() }
    }

    /// Asks off the async threads (the helper's answers can wait on the
    /// Rust owner, which runs on them).
    async fn ask(&mut self, c: Value) -> Value {
        tokio::task::block_in_place(|| {
            writeln!(self.stdin.as_mut().unwrap(), "{c}").unwrap();
            let mut line = String::new();
            self.out.read_line(&mut line).unwrap();
            serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: {line:?}"))
        })
    }

    async fn online(&mut self) -> bool {
        self.ask(json!({"op": "online"})).await["online"].as_bool().unwrap()
    }
}

impl Drop for GoWorld {
    fn drop(&mut self) {
        drop(self.stdin.take());
        let _ = self.child.wait();
    }
}

/// Waits up to 20 s for f to hold.
async fn eventually<F, Fut>(what: &str, mut f: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    for _ in 0..400 {
        if f().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("not within 20 s: {what}");
}

/// A Rust device running, in a temporary directory.
struct Running {
    dev: Arc<Device>,
    stop: CancellationToken,
    done: tokio::task::JoinHandle<()>,
    _dir: tempfile::TempDir,
}

impl Running {
    fn start() -> Running {
        let dir = tempfile::tempdir().unwrap();
        let dev = Device::open(quiet(dir.path())).unwrap();
        let stop = CancellationToken::new();
        let (d, s) = (dev.clone(), stop.clone());
        let done = tokio::spawn(async move { d.run(s).await });
        Running { dev, stop, done, _dir: dir }
    }

    async fn end(self) {
        self.stop.cancel();
        let _ = self.done.await;
        self.dev.close();
    }
}

fn setup_request(url: &str, code: &str) -> SetupRequest {
    SetupRequest {
        relay_url: url.into(),
        setup_code: code.into(),
        account: ACCOUNT.into(),
        password: PASSWORD.into(),
        label: "rust pc".into(),
        platform: "linux".into(),
        ..Default::default()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn owner_on_the_go_relay() {
    let mut w = GoWorld::start();
    let r = Running::start();
    let o = r.dev.owner();
    assert!(!o.initialized());
    assert!(!w.online().await, "nobody is the owner yet");

    // Set up: the relay's owner, admitted as the owner.
    let res = o.setup(&setup_request(&w.url, &w.code)).await.unwrap();
    assert!(res.owner_id.starts_with("o_"), "owner id {:?}", res.owner_id);
    assert!(o.initialized());
    eventually("the device connects as the owner", || {
        let o = o.clone();
        async move { o.status().relay_connected }
    })
    .await;
    assert!(w.online().await, "the relay sees its owner online");
    let st = o.status();
    assert!(st.initialized && !st.removed && !st.signed_out && !st.machine_only);
    assert_eq!(st.owner_id, res.owner_id);
    assert_eq!(st.relay_url, w.url);
    assert_eq!(st.account, ACCOUNT);
    assert!(!st.device_key_id.is_empty());
    assert!(st.state_limits.is_set());

    // Set up again: refused, as Go refuses it.
    let e = o.setup(&setup_request(&w.url, &w.code)).await.unwrap_err();
    assert_eq!(
        (e.code, e.message.as_deref()),
        (ErrorCode::AlreadyExists, Some("this device already belongs to an owner"))
    );

    // A Go device logs in; both are the owner's, the Rust one online.
    let got = w.ask(json!({"op": "login", "account": ACCOUNT, "password": PASSWORD})).await;
    assert_eq!(got["err"], "", "{got}");
    let got = w.ask(json!({"op": "devices"})).await;
    assert_eq!(got["err"], "", "{got}");
    let devs = got["devices"].as_array().unwrap();
    let mine = devs.iter().find(|d| d["keyId"] == st.device_key_id.as_str()).unwrap_or_else(|| panic!("{got}"));
    assert_eq!(mine["label"], "rust pc");
    assert_eq!(mine["online"], true);
    assert_eq!(mine["platform"], "linux");
    assert_eq!(devs.len(), 2, "{got}");

    // The login, as the relay keeps it.
    assert_eq!(o.get_login().await.unwrap().account, ACCOUNT);

    // Push registration: signed by this device, kept as Go checks it.
    let notice = vec![7u8; 32];
    o.register_push(&RegisterPushRequest {
        token: "abcd".into(),
        environment: "development".into(),
        notice_public_key: notice.clone(),
        kinds: vec!["question".into(), "turn_done".into()],
        ..Default::default()
    })
    .await
    .unwrap();
    let e = o
        .register_push(&RegisterPushRequest { token: "abcd".into(), notice_public_key: vec![1], ..Default::default() })
        .await
        .unwrap_err();
    assert_eq!((e.code, e.message.as_deref()), (ErrorCode::InvalidArgument, Some("a notice key is 32 bytes (X25519)")));
    let got = w.ask(json!({"op": "stored"})).await;
    assert!(got["err"].is_null(), "{got}");
    use base64::Engine;
    assert_eq!(
        got["push"],
        json!([{"token": "abcd", "kinds": ["question", "turn_done"], "service": "", "env": "development",
            "notice": base64::engine::general_purpose::STANDARD.encode(&notice)}])
    );

    // The information boundary, published on the next connection; and a
    // contact card for the CLI logged in through this device.
    std::fs::write(
        o.boundary_file(),
        r#"{"rules":[{"category":"health","patterns":["(?i)diagnos"],"recipient_kinds":["external"]}]}"#,
    )
    .unwrap();
    let cli = aide_identity::SoftwareKey::generate();
    let cli_pub = aide_identity::marshal_public_key(&aide_identity::Signer::public(&cli));
    let issued = o.issue_local_client(&cli_pub, "  my \t cli ").await.unwrap();
    assert!(issued.grant.is_set() && issued.root_chain.is_set());
    assert_eq!(issued.owner_id, res.owner_id);
    r.dev.reconnect();
    let cli_id = aide_identity::client_id(&cli_pub);
    let mut last = Value::Null;
    for _ in 0..400 {
        last = w.ask(json!({"op": "stored"})).await;
        if last["boundary"].is_object() && last["cards"].get(&cli_id).is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(
        last["boundary"],
        json!({"rules": [{"category": "health", "patterns": ["(?i)diagnos"], "recipient_kinds": ["external"]}]})
    );
    assert_eq!(last["cards"][&cli_id], json!({"name": "my cli", "kind": "cli"}));

    // Signed out: notifications stopped, not connected, until signed in.
    r.dev.sign_out().await.unwrap();
    let st = o.status();
    assert!(st.signed_out && st.initialized);
    eventually("signed out, the owner is offline", || {
        let o = o.clone();
        async move { !o.status().relay_connected }
    })
    .await;
    let got = w.ask(json!({"op": "stored"})).await;
    assert_eq!(got["push"], json!([]), "signing out stops the notifications: {got}");
    let e = r.dev.leave().await.unwrap_err();
    assert_eq!(
        (e.code, e.message.as_deref()),
        (
            ErrorCode::FailedPrecondition,
            Some("this device is still one of the owner's; remove it from another device first")
        )
    );
    r.dev.sign_in(&SignInRequest::default()).await.unwrap();
    assert!(!o.status().signed_out);
    eventually("signed in, connected again", || {
        let o = o.clone();
        async move { o.status().relay_connected }
    })
    .await;

    // Removed from the Go device: the relay refuses it, it says so, and
    // it may leave; then it can log in again, a new device.
    let got = w.ask(json!({"op": "remove", "keyId": st.device_key_id})).await;
    assert_eq!(got["err"], "", "{got}");
    eventually("removed", || {
        let o = o.clone();
        async move { o.status().removed }
    })
    .await;
    r.dev.leave().await.unwrap();
    let st = o.status();
    assert!(!st.initialized && !st.removed && st.owner_id.is_empty(), "{st:?}");
    let res2 = o
        .log_in(&LogInRequest {
            relay_url: w.url.clone(),
            account: ACCOUNT.into(),
            password: PASSWORD.into(),
            label: "rust pc again".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(res2.owner_id, res.owner_id);
    eventually("logged in again, connected", || {
        let o = o.clone();
        async move { o.status().relay_connected }
    })
    .await;
    let got = w.ask(json!({"op": "devices"})).await;
    let labels: Vec<_> =
        got["devices"].as_array().unwrap().iter().map(|d| d["label"].as_str().unwrap().to_string()).collect();
    assert!(labels.contains(&"rust pc again".to_string()) && !labels.contains(&"rust pc".to_string()), "{got}");
    r.end().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn owner_on_the_rust_relay() {
    let rdir = tempfile::tempdir().unwrap();
    let server = aide_relay::Server::open(aide_relay::Config {
        data_dir: rdir.path().to_path_buf(),
        setup_code_ttl: Duration::from_secs(600),
        ..Default::default()
    })
    .unwrap();
    let ln = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", ln.local_addr().unwrap());
    let serving = tokio::spawn(server.clone().serve(ln));
    let code = server.setup_code().unwrap();

    let r = Running::start();
    let o = r.dev.owner();
    // A wrong code: the relay's own words.
    let e = o.setup(&setup_request(&url, "WRONG-CODE")).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::PermissionDenied, "{e:?}");
    assert!(!o.initialized());

    let res = o.setup(&setup_request(&url, &code)).await.unwrap();
    eventually("connected as the owner", || {
        let o = o.clone();
        async move { o.status().relay_connected }
    })
    .await;
    let st = o.status();
    assert_eq!((st.owner_id.as_str(), st.account.as_str()), (res.owner_id.as_str(), ACCOUNT));
    assert_eq!(o.get_login().await.unwrap().account, ACCOUNT);
    o.register_push(&RegisterPushRequest {
        token: "t".into(),
        environment: "production".into(),
        notice_public_key: vec![1; 32],
        ..Default::default()
    })
    .await
    .unwrap();

    r.dev.sign_out().await.unwrap();
    eventually("signed out, offline", || {
        let o = o.clone();
        async move { !o.status().relay_connected }
    })
    .await;
    r.dev.sign_in(&SignInRequest::default()).await.unwrap();
    eventually("signed in, connected", || {
        let o = o.clone();
        async move { o.status().relay_connected }
    })
    .await;

    // Stopped and opened again: the same owner, connected again.
    let dir = r._dir.path().to_path_buf();
    r.stop.cancel();
    let _ = r.done.await;
    r.dev.close();
    let dev = Device::open(quiet(&dir)).unwrap();
    let o = dev.owner();
    assert_eq!(o.status().owner_id, res.owner_id);
    let stop = CancellationToken::new();
    let (d, s) = (dev.clone(), stop.clone());
    let done = tokio::spawn(async move { d.run(s).await });
    eventually("connected after a restart", || {
        let o = o.clone();
        async move { o.status().relay_connected }
    })
    .await;
    stop.cancel();
    let _ = done.await;
    dev.close();
    drop(r._dir);
    server.close().await;
    serving.abort();
}

/// Go's TestBlockedRelayFailsFirst: a network that blocks the relay (a
/// proxy answering 403, to every request or only to the WebSocket) fails
/// setting up and logging in before the password is sent anywhere, and
/// says so in the form the apps recognise.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn blocked_relay_fails_first() {
    for (name, passes, detail) in [
        ("everything blocked", "", "403 Forbidden"),
        ("WebSocket blocked", "/aide.relay.v1.RelayPublicService/GetInfo", "403"),
    ] {
        let ln = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let host = ln.local_addr().unwrap().to_string();
        let proxy = tokio::spawn(blocking_proxy(ln, passes));
        let dir = tempfile::tempdir().unwrap();
        let dev = Device::open(quiet(dir.path())).unwrap();
        let o = dev.owner();
        let url = format!("http://{host}");
        let errs = [
            o.setup(&SetupRequest {
                relay_url: url.clone(),
                setup_code: "ABCD".into(),
                account: "a".into(),
                password: "correct horse".into(),
                label: "pc".into(),
                ..Default::default()
            })
            .await
            .unwrap_err(),
            o.log_in(&LogInRequest {
                relay_url: url.clone(),
                account: "a".into(),
                password: "correct horse".into(),
                label: "pc".into(),
                ..Default::default()
            })
            .await
            .unwrap_err(),
        ];
        for e in errs {
            let msg = e.message.clone().unwrap_or_default();
            assert!(
                e.code == ErrorCode::Unavailable
                    && msg.starts_with(&format!("relay unreachable ({host}): "))
                    && msg.contains(detail),
                "{name}: got {e:?}, want relay unreachable ({host}): …{detail}"
            );
        }
        dev.close();
        proxy.abort();
    }
}

/// A proxy answering 403 with a page to everything but the path passes,
/// to which it answers an empty GetInfoResponse.
async fn blocking_proxy(ln: tokio::net::TcpListener, passes: &'static str) {
    use http_body_util::Full;
    use hyper::body::Bytes;
    loop {
        let Ok((conn, _)) = ln.accept().await else {
            return;
        };
        tokio::spawn(async move {
            let svc = hyper::service::service_fn(move |req: hyper::Request<hyper::body::Incoming>| async move {
                let res = if req.uri().path() == passes {
                    hyper::Response::builder().header("Content-Type", "application/proto").body(Full::new(Bytes::new()))
                } else {
                    hyper::Response::builder()
                        .status(403)
                        .header("Content-Type", "text/html")
                        .body(Full::new(Bytes::from_static(b"<html>Blocked by policy</html>")))
                };
                Ok::<_, std::convert::Infallible>(res.unwrap())
            });
            let _ = hyper::server::conn::http1::Builder::new()
                .serve_connection(hyper_util::rt::TokioIo::new(conn), svc)
                .with_upgrades()
                .await;
        });
    }
}
