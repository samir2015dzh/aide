//! aide-peer against the Go relay and a Go machine (testdata/world): it
//! dials as an agent with credentials the relay issued, reaches the relay's
//! control services and the machine through an end-to-end tunnel, and gets
//! the relay's refusals as Go's client does. As a machine, it takes the
//! tunnels a Go agent opens through the Go relay, end to end, and serves
//! HTTP/2 in them.

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aide_identity::pb::{Credentials, RootChain, Signed};
use aide_identity::{SoftwareKey, Trust};
use aide_peer::{Client, Connector, Dialer, Error, RelayConn};
use aide_proto::aide::machine::v1::{GetInfoRequest, ListProjectsRequest};
use aide_proto::aide::relay::v1::{ListMachinesRequest, Role, StreamHeader, StreamKind};
use base64::Engine as _;
use buffa::{Message, MessageField};

struct World {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    url: String,
    owner_id: String,
    machine_id: String,
    key: SoftwareKey,
    grant: Signed,
    chain: RootChain,
    /// A second machine of the owner's, logged in, for the Rust end.
    rust_machine_id: String,
    rust_machine_key: SoftwareKey,
    rust_machine_creds: Credentials,
}

impl World {
    /// One command to the Go side, and its answer.
    fn ask(&mut self, c: serde_json::Value) -> serde_json::Value {
        tokio::task::block_in_place(|| {
            writeln!(self.stdin.as_mut().unwrap(), "{c}").unwrap();
            let mut line = String::new();
            self.stdout.read_line(&mut line).unwrap();
            serde_json::from_str(&line).unwrap_or_else(|e| panic!("world said {line:?}: {e}"))
        })
    }
}

impl Drop for World {
    /// Its stdin closed, the Go side ends and removes its directory; killed
    /// only if it has not within 10 s.
    fn drop(&mut self) {
        drop(self.stdin.take());
        for _ in 0..200 {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn world() -> World {
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let bin = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("aide-peer-world");
    let st = Command::new("go")
        .current_dir(&repo)
        .args(["build", "-o"])
        .arg(&bin)
        .arg("./rust/crates/aide-peer/tests/testdata/world")
        .status()
        .expect("go is needed for these tests");
    assert!(st.success(), "go build of the test world failed");
    let mut child = Command::new(&bin).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().expect("the test world");
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let stdin = child.stdin.take().unwrap();
    let mut line = String::new();
    stdout.read_line(&mut line).unwrap();
    let v: serde_json::Value = serde_json::from_str(&line).unwrap_or_else(|e| panic!("world said {line:?}: {e}"));
    let s = |k: &str| v[k].as_str().unwrap().to_string();
    let b = |k: &str| base64::engine::general_purpose::STANDARD.decode(s(k)).unwrap();
    World {
        url: s("url"),
        owner_id: s("ownerId"),
        machine_id: s("machineId"),
        key: SoftwareKey::from_pkcs8_der(&b("key")).unwrap(),
        grant: Signed::decode_from_slice(&b("grant")).unwrap(),
        chain: RootChain::decode_from_slice(&b("rootChain")).unwrap(),
        rust_machine_id: s("rustMachineId"),
        rust_machine_key: SoftwareKey::from_pkcs8_der(&b("rustMachineKey")).unwrap(),
        rust_machine_creds: Credentials::decode_from_slice(&b("rustMachineCreds")).unwrap(),
        child,
        stdin: Some(stdin),
        stdout,
    }
}

fn creds(w: &World) -> Credentials {
    use aide_identity::pb::__buffa::oneof::credentials::Subject;
    Credentials {
        subject: Some(Subject::Grant(Box::new(w.grant.clone()))),
        root_chain: MessageField::some(w.chain.clone()),
        ..Default::default()
    }
}

fn dialer(w: &World, key: SoftwareKey) -> Dialer {
    let c = creds(w);
    Dialer {
        relay_url: w.url.clone(),
        role: Role::ROLE_CLIENT,
        key,
        credentials: Arc::new(move || c.clone()),
        connector: Connector::Network,
        pipeline: false,
        local: None,
        link: None,
    }
}

fn trust(w: &World) -> Arc<Trust> {
    let t = Trust::new(w.owner_id.clone());
    t.accept_root_chain(&w.chain).unwrap();
    Arc::new(t)
}

#[tokio::test(flavor = "multi_thread")]
async fn relay_and_machine() {
    let w = world();
    let c = Client::connect(dialer(&w, w.key.clone()), trust(&w)).await.unwrap();

    // The relay's control services.
    let ctl = aide_proto::aide::relay::v1::ClientControlServiceClient::new(
        c.control().await.unwrap(),
        connectrpc::client::ClientConfig::new("http://relay".parse().unwrap()),
    );
    let ms = ctl.list_machines(ListMachinesRequest::default()).await.unwrap().into_owned();
    // The Go machine online, and the second one (the Rust end's) logged in
    // but not connected.
    assert_eq!(ms.machines.len(), 2, "{ms:?}");
    assert_eq!(ms.machines.iter().filter(|m| m.online).map(|m| m.name.as_str()).collect::<Vec<_>>(), ["m1"]);

    // The machine, end to end: twice, the second on the kept tunnel.
    let m = c.machine(&w.machine_id, Duration::from_secs(20)).await.unwrap();
    assert_eq!(m.name, "m1");
    let info = m.info().get_info(GetInfoRequest::default()).await.unwrap().into_owned();
    assert_eq!(info.machine_id, w.machine_id);
    let again = c.machine(&w.machine_id, Duration::from_secs(5)).await.unwrap();
    let ps = again.info().list_projects(ListProjectsRequest::default()).await.unwrap().into_owned();
    assert!(ps.projects.iter().any(|p| p.project_id == "demo"), "{ps:?}");

    // Concurrent calls on several machines, one that is not there.
    let errs = c
        .fan_out(&[w.machine_id.clone(), "m_nosuchmachine0000000000000".into()], |m| async move {
            m.info().get_info(GetInfoRequest::default()).await.map(|_| ()).map_err(|e| Error::other(e.to_string()))
        })
        .await;
    assert_eq!(errs.len(), 1, "{errs:?}");
    // The Go relay closes a tunnel to a machine it does not have (it sends
    // a refusal only when it is busy): the handshake reads EOF, as Go's does.
    let e = errs.values().next().unwrap().to_string();
    assert_eq!(e, "connect to m_nosuchmachine0000000000000: e2e handshake: EOF");

    // The relay connection lost: the next call dials again.
    c.drop_conn();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let m = c.machine(&w.machine_id, Duration::from_secs(20)).await.unwrap();
    m.info().get_info(GetInfoRequest::default()).await.unwrap();
    c.close();
    assert!(c.machine(&w.machine_id, Duration::from_secs(1)).await.is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn refused_admission() {
    let w = world();
    // Another key than the grant's: the relay refuses it.
    let err = Client::connect(dialer(&w, SoftwareKey::generate()), trust(&w)).await.err().expect("refused");
    assert!(err.is_admission(), "{err:?}");
    assert!(err.to_string().starts_with("relay refused admission: "), "{err}");

    // Pipelined: the dial returns, and the first call has the refusal.
    let mut d = dialer(&w, SoftwareKey::generate());
    d.pipeline = true;
    let c = Client::connect(d, trust(&w)).await.unwrap();
    let err = c.machine(&w.machine_id, Duration::from_secs(10)).await.err().expect("refused");
    assert!(err.is_admission(), "{err:?}");
    // Refused, it does not dial again.
    let err = c.relay(Duration::from_secs(5)).await.err().expect("refused");
    assert!(err.is_admission(), "{err:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn wrong_owner_machine() {
    let w = world();
    // A trust anchored on another owner: the machine's credentials fail.
    let other = SoftwareKey::generate();
    let t = Arc::new(Trust::new(aide_identity::owner_id(&aide_identity::marshal_public_key(
        &aide_identity::Signer::public(&other),
    ))));
    let c = Client::connect(dialer(&w, w.key.clone()), t).await.unwrap();
    let err = c.machine(&w.machine_id, Duration::from_secs(20)).await.err().expect("refused");
    let msg = err.to_string();
    assert!(msg.starts_with(&format!("connect to {}: e2e handshake: ", w.machine_id)), "{msg}");
}

/// The Rust machine end: dialed in as the owner's second machine, it takes
/// the tunnels the relay opens, runs the server's handshake and serves
/// HTTP/2 in them. Who it turns away, and the handshakes that failed, are
/// the test's to set and see.
struct RustMachine {
    conn: RelayConn,
    turn_away: Arc<Mutex<Option<String>>>,
    failed: Arc<Mutex<Vec<String>>>,
}

async fn rust_machine(w: &World) -> RustMachine {
    let creds = w.rust_machine_creds.clone();
    let c = creds.clone();
    let d = Dialer {
        relay_url: w.url.clone(),
        role: Role::ROLE_MACHINE,
        key: w.rust_machine_key.clone(),
        credentials: Arc::new(move || c.clone()),
        connector: Connector::Network,
        pipeline: false,
        local: None,
        link: None,
    };
    let conn = d.dial().await.unwrap();
    let m = RustMachine { conn: conn.clone(), turn_away: Arc::default(), failed: Arc::default() };
    let (key, trust) = (w.rust_machine_key.clone(), trust(w));
    let (turn_away, failed) = (m.turn_away.clone(), m.failed.clone());
    tokio::spawn(async move {
        while let Ok((st, h)) = conn.accept_stream().await {
            if h.kind.as_known() != Some(StreamKind::STREAM_KIND_TUNNEL) {
                continue;
            }
            let (key, creds, trust, failed) = (key.clone(), creds.clone(), trust.clone(), failed.clone());
            let away = turn_away.clone();
            let accept: aide_peer::e2e::Accept =
                Arc::new(move |s: &aide_identity::Subject| match &*away.lock().unwrap() {
                    Some(id) if *id == s.id => Err(Error::other(format!("{} may not connect", s.id))),
                    _ => Ok(()),
                });
            tokio::spawn(async move {
                match aide_peer::e2e::server_handshake(st, &key, &creds, &trust, accept, Duration::from_secs(15)).await
                {
                    Err(e) => failed.lock().unwrap().push(e.to_string()),
                    Ok((tls, who)) => {
                        let svc = hyper::service::service_fn(move |r: http::Request<hyper::body::Incoming>| {
                            let body = format!("{} {}", who.id, r.uri().path());
                            async move {
                                Ok::<_, std::convert::Infallible>(http::Response::new(http_body_util::Full::new(
                                    bytes::Bytes::from(body),
                                )))
                            }
                        });
                        aide_peer::h2::serve_h2(tls, svc).await;
                    }
                }
            });
        }
    });
    m
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn go_agent_to_rust_machine() {
    let mut w = world();
    let m = rust_machine(&w).await;
    let agent = aide_identity::client_id(&aide_identity::marshal_public_key(&aide_identity::Signer::public(&w.key)));
    let id = w.rust_machine_id.clone();
    let tunnel = |path: &str| serde_json::json!({"op": "tunnel", "machineId": id, "path": path});

    // A Go agent, through the Go relay, end to end: twice.
    let r = w.ask(tunnel("/hello"));
    assert_eq!((r["status"].as_i64(), r["err"].as_str()), (Some(200), Some("")), "{r}");
    assert_eq!(r["body"], format!("{agent} /hello"));
    let r = w.ask(tunnel("/again"));
    assert_eq!(r["body"], format!("{agent} /again"), "{r}");

    // Turned away: Go hears bad_certificate, as from a Go machine (TLS 1.3:
    // once its handshake is done, on its request); the machine has why.
    *m.turn_away.lock().unwrap() = Some(agent.clone());
    let r = w.ask(tunnel("/no"));
    assert!(r["err"].as_str().unwrap().ends_with("remote error: tls: bad certificate"), "{r}");
    // The alert goes out before the machine's handshake returns.
    for _ in 0..100 {
        if !m.failed.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let failed = m.failed.lock().unwrap().clone();
    assert_eq!(failed, vec![format!("e2e handshake: {agent} may not connect")]);
    m.conn.close();
}

#[tokio::test(flavor = "multi_thread")]
async fn refusals_and_probes_as_go() {
    let mut w = world();
    // transport.Refuse's bytes, to an opener that takes a refusal, and none
    // to one that does not.
    let (reason, msg) = ("relay_busy", "the server has 128 connections open for this device");
    let go = w.ask(serde_json::json!({"op": "refuse", "reason": reason, "message": msg}));
    let go = base64::engine::general_purpose::STANDARD.decode(go["bytes"].as_str().unwrap()).unwrap();
    for takes in [true, false] {
        let (mut a, mut b) = tokio::io::duplex(4096);
        let h = StreamHeader { takes_refusal: takes, ..Default::default() };
        aide_peer::limits::refuse(&mut a, &h, reason, msg).await;
        drop(a);
        let mut got = Vec::new();
        tokio::io::AsyncReadExt::read_to_end(&mut b, &mut got).await.unwrap();
        assert_eq!(got, if takes { go.clone() } else { vec![] });
    }
    // The first byte of a refusal is 0, which no TLS record starts with.
    assert_eq!(go[0], 0);

    // Probe: the relay's challenge; a server without the endpoint; nothing
    // listening. The errors are Go's.
    let probe = |url: String| async move {
        aide_peer::relayconn::probe(&url, &Connector::Network, Duration::from_secs(5))
            .await
            .err()
            .map(|e| e.to_string())
    };
    assert_eq!(probe(w.url.clone()).await, None);
    let dead = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        format!("http://{}", l.local_addr().unwrap())
    };
    for url in [format!("{}/nowhere", w.url), "ftp://relay.example".into()] {
        let go = w.ask(serde_json::json!({"op": "probe", "url": url}));
        assert_eq!(probe(url.clone()).await.unwrap_or_default(), go["err"].as_str().unwrap(), "{url}");
    }
    let go = w.ask(serde_json::json!({"op": "probe", "url": dead}));
    let rust = probe(dead.clone()).await.unwrap();
    assert!(go["err"].as_str().unwrap().contains("connection refused"), "{go}");
    assert!(rust.contains("onnection refused"), "{rust}");
}

/// Serves the machine end in io: the server's handshake as the Rust
/// machine, then HTTP/2 answering "who path".
async fn serve_machine_end<IO>(io: IO, key: SoftwareKey, creds: Credentials, trust: Arc<Trust>)
where
    IO: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let accept: aide_peer::e2e::Accept = Arc::new(|_: &aide_identity::Subject| Ok(()));
    if let Ok((tls, who)) =
        aide_peer::e2e::server_handshake(io, &key, &creds, &trust, accept, Duration::from_secs(15)).await
    {
        aide_peer::h2::serve_h2(tls, hyper::service::service_fn(echo_who(who.id))).await;
    }
}

type Reply = Result<http::Response<http_body_util::Full<bytes::Bytes>>, std::convert::Infallible>;

/// An HTTP service answering "who path".
fn echo_who(
    who: String,
) -> impl Fn(http::Request<hyper::body::Incoming>) -> std::future::Ready<Reply> + Clone + Send + 'static {
    move |r| {
        let body = format!("{who} {}", r.uri().path());
        std::future::ready(Ok(http::Response::new(http_body_util::Full::new(bytes::Bytes::from(body)))))
    }
}

/// Go's TestLocalMachineNotHere, and a machine that is here: a client
/// first looks for a machine on this computer (Dialer.local), and reaches
/// one that is over its local socket, end to end, without the relay; one
/// that is not is reached through the relay, which a client made without a
/// connection dials only then.
#[tokio::test(flavor = "multi_thread")]
async fn machine_on_this_computer() {
    let w = world();
    let dir = std::env::temp_dir().join(format!("aide-peer-local-{}", std::process::id()));
    let sock = dir.join("run").join("local.sock");
    let ln = aide_local::listen(&sock).unwrap();
    let (key, creds, t) = (w.rust_machine_key.clone(), w.rust_machine_creds.clone(), trust(&w));
    tokio::spawn(async move {
        while let Ok(c) = ln.accept().await {
            tokio::spawn(serve_machine_end(c, key.clone(), creds.clone(), t.clone()));
        }
    });
    let asked = Arc::new(Mutex::new(Vec::<String>::new()));
    let mut d = dialer(&w, w.key.clone());
    let (here, a, p) = (w.rust_machine_id.clone(), asked.clone(), sock.clone());
    d.local = Some(Arc::new(move |id: &str| {
        a.lock().unwrap().push(id.to_string());
        let (ok, p) = (id == here, p.clone());
        Box::pin(async move {
            if !ok {
                return Err(std::io::Error::from(std::io::ErrorKind::NotFound));
            }
            aide_local::dial(&p).await.map(|c| Box::new(c) as aide_peer::BoxIo)
        })
    }));
    let c = Client::detached(d, trust(&w));
    assert!(c.ping(Duration::from_secs(1)).await.is_err(), "a detached client answered a ping");

    let m = c.machine(&w.rust_machine_id, Duration::from_secs(10)).await.unwrap();
    assert_eq!(m.name, w.rust_machine_creds.machine_name);
    let agent = aide_identity::client_id(&aide_identity::marshal_public_key(&aide_identity::Signer::public(&w.key)));
    let (status, body) = m.http().get("/hello").await.unwrap();
    assert_eq!((status.as_u16(), &body[..]), (200, format!("{agent} /hello").as_bytes()));
    assert!(c.conn().is_none(), "the relay was dialed for a machine on this computer");

    // The Go machine is not here: through the relay, dialed now.
    let m = c.machine(&w.machine_id, Duration::from_secs(20)).await.unwrap();
    assert_eq!(m.name, "m1");
    assert_eq!(*asked.lock().unwrap(), [w.rust_machine_id.clone(), w.machine_id.clone()]);
    c.ping(Duration::from_secs(5)).await.unwrap();
    c.close();
    let _ = std::fs::remove_dir_all(&dir);
}

/// Go's TestLink: a client with a link reaches the relay's control services
/// and its machines through it, with no connection of its own, and holds a
/// machine to the name the link says it presented. Once the link fails the
/// client connects by itself, as one without.
#[tokio::test(flavor = "multi_thread")]
async fn link() {
    let w = world();
    let asked = Arc::new(Mutex::new(Vec::<String>::new()));
    let fails = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut d = dialer(&w, w.key.clone());
    let (a, f) = (asked.clone(), fails.clone());
    d.link = Some(Arc::new(move |id: &str| {
        a.lock().unwrap().push(id.to_string());
        let (fail, id) = (f.load(std::sync::atomic::Ordering::SeqCst), id.to_string());
        Box::pin(async move {
            if fail {
                return Err(std::io::Error::from(std::io::ErrorKind::BrokenPipe));
            }
            let (link_side, command_side) = tokio::io::duplex(1 << 16);
            let who = if id.is_empty() { "the relay, through the link".to_string() } else { id };
            tokio::spawn(aide_peer::h2::serve_h2(link_side, hyper::service::service_fn(echo_who(who))));
            Ok((Box::new(command_side) as aide_peer::BoxIo, "box".to_string()))
        })
    }));
    let c = Client::connect(d, trust(&w)).await.unwrap();
    let ctl = c.control().await.unwrap();
    assert!(c.linked());
    let (_, body) = ctl.get("/whoami").await.unwrap();
    assert_eq!(&body[..], b"the relay, through the link /whoami");
    let m = c.machine("m_1", Duration::from_secs(5)).await.unwrap();
    assert_eq!(m.name, "box");
    let (_, body) = m.http().get("/models/list").await.unwrap();
    assert_eq!(&body[..], b"m_1 /models/list");
    let again = c.machine("m_1", Duration::from_secs(5)).await.unwrap();
    assert!(again.http().same(m.http()), "the machine was reached anew");
    c.control().await.unwrap();
    assert_eq!(*asked.lock().unwrap(), ["", "m_1"], "the link: once for the relay and once for the machine");
    assert!(c.conn().is_none(), "a client with a link has a connection of its own");

    // The link fails: the client connects to the relay itself.
    fails.store(true, std::sync::atomic::Ordering::SeqCst);
    assert!(c.machine("m_2", Duration::from_secs(5)).await.is_err(), "reached a machine nobody has");
    assert!(!c.linked(), "still linked after the link failed");
    c.control().await.unwrap();
    c.ping(Duration::from_secs(5)).await.unwrap();
    let kept = c.machine("m_1", Duration::from_secs(5)).await.unwrap();
    assert!(kept.http().same(m.http()), "the machine reached through the link was dropped");
    c.close();
}
