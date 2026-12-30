//! aide-peer on a relay: it dials as an agent with credentials the relay
//! issued, reaches the relay's control services and the machines through
//! end-to-end tunnels, and gets the relay's refusals. As a machine, it takes
//! the tunnels an agent opens through the relay, end to end, and serves
//! HTTP/2 in them. What Go wrote and said (its certificate, a refusal's
//! bytes, a probe's errors) was recorded from it.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aide_cli::public::{log_in_to, public_client};
use aide_identity::pb::{Credentials, MachineCert, credentials::Subject};
use aide_identity::{Signer as _, SoftwareKey, Trust, client_id, machine_id, marshal_public_key, unverified};
use aide_peer::e2e::client_handshake;
use aide_peer::{Client, Connector, Dialer, Error, RelayConn};
use aide_proto::aide::relay::v1::{
    ClientControlServiceClient, JoinKind, Joiner, ListMachinesRequest, MachineEntry, Role, SetUpRequest, StreamHeader,
    StreamKind,
};
use buffa::MessageField;
use tokio::io::AsyncReadExt as _;

/// Who dials the relay: a key and the credentials the relay issued for it.
#[derive(Clone)]
struct End {
    id: String,
    key: SoftwareKey,
    creds: Credentials,
}

/// A relay of an owner's with an agent and two machines logged in: m1,
/// connected, and m2, which is not.
struct World {
    url: String,
    trust: Arc<Trust>,
    agent: End,
    m1: End,
    m2: End,
    /// Whom m1 turns away, and the handshakes that failed at it.
    turn_away: Arc<Mutex<Option<String>>>,
    failed: Arc<Mutex<Vec<String>>>,
    _dir: tempfile::TempDir,
}

const LONG: Duration = Duration::from_secs(20);
const SHORT: Duration = Duration::from_secs(5);

fn joiner(kind: JoinKind, key: &SoftwareKey, label: &str) -> Joiner {
    let public_key = marshal_public_key(&key.public());
    Joiner { kind: kind.into(), public_key, label: label.into(), ..Default::default() }
}

async fn world() -> World {
    let dir = tempfile::tempdir().unwrap();
    let cfg = aide_relay::Config { data_dir: dir.path().into(), ..Default::default() };
    let relay = aide_relay::Server::open(cfg).unwrap();
    let ln = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", ln.local_addr().unwrap());
    tokio::spawn(relay.clone().serve(ln));
    let public = public_client(&Connector::Network, &url);
    let (account, password) = ("owner", "correct horse battery");
    let set_up = SetUpRequest {
        setup_code: relay.setup_code().unwrap(),
        account: account.into(),
        password: password.into(),
        joiner: MessageField::some(joiner(JoinKind::JOIN_KIND_DEVICE, &SoftwareKey::generate(), "pc")),
        ..Default::default()
    };
    let owner = public.set_up(set_up).await.unwrap().into_owned();
    let trust = Trust::new(owner.owner_id.clone());
    trust.accept_root_chain(owner.root_chain.as_option().unwrap()).unwrap();

    let log_in = async |kind, label| {
        let key = SoftwareKey::generate();
        let j = joiner(kind, &key, label);
        let res = log_in_to(&public, account, password, &j).await.unwrap();
        let signed = Box::new(res.credential.into_option().unwrap());
        let (id, subject) = match kind {
            JoinKind::JOIN_KIND_AGENT => (client_id(&j.public_key), Subject::Grant(signed)),
            _ => (machine_id(&j.public_key), Subject::MachineCert(signed)),
        };
        let (subject, machine_name) = (Some(subject), res.machine_name);
        End { id, key, creds: Credentials { root_chain: res.root_chain, subject, machine_name, ..Default::default() } }
    };
    let w = World {
        url: url.clone(),
        trust: Arc::new(trust),
        agent: log_in(JoinKind::JOIN_KIND_AGENT, "rust test").await,
        m1: log_in(JoinKind::JOIN_KIND_MACHINE, "m1").await,
        m2: log_in(JoinKind::JOIN_KIND_MACHINE, "m2").await,
        turn_away: Arc::default(),
        failed: Arc::default(),
        _dir: dir,
    };
    let conn = dialer(&w, Role::ROLE_MACHINE, &w.m1).dial().await.unwrap();
    tokio::spawn(take_tunnels(conn, w.m1.clone(), w.trust.clone(), w.turn_away.clone(), w.failed.clone()));
    w
}

fn dialer(w: &World, role: Role, end: &End) -> Dialer {
    let creds = end.creds.clone();
    Dialer {
        relay_url: w.url.clone(),
        role,
        key: end.key.clone(),
        credentials: Arc::new(move || creds.clone()),
        connector: Connector::Network,
        pipeline: false,
        local: None,
        link: None,
    }
}

fn agent(w: &World) -> Dialer {
    dialer(w, Role::ROLE_CLIENT, &w.agent)
}

/// The agent with a key its grant is not for.
fn impostor(w: &World) -> Dialer {
    Dialer { key: SoftwareKey::generate(), ..agent(w) }
}

/// The machine end: takes the tunnels the relay opens.
async fn take_tunnels(
    conn: RelayConn,
    me: End,
    trust: Arc<Trust>,
    turn_away: Arc<Mutex<Option<String>>>,
    failed: Arc<Mutex<Vec<String>>>,
) {
    while let Ok((st, h)) = conn.accept_stream().await {
        if h.kind.as_known() != Some(StreamKind::STREAM_KIND_TUNNEL) {
            continue;
        }
        let (me, trust, away, failed) = (me.clone(), trust.clone(), turn_away.clone(), failed.clone());
        tokio::spawn(async move {
            if let Err(e) = serve_machine_end(st, me, trust, away).await {
                failed.lock().unwrap().push(e.to_string());
            }
        });
    }
}

/// Serves the machine end in io: the server's handshake, then HTTP/2
/// answering "who path".
async fn serve_machine_end<IO>(
    io: IO,
    me: End,
    trust: Arc<Trust>,
    turn_away: Arc<Mutex<Option<String>>>,
) -> Result<(), Error>
where
    IO: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let accept: aide_peer::e2e::Accept = Arc::new(move |s| match &*turn_away.lock().unwrap() {
        Some(id) if *id == s.id => Err(Error::other(format!("{} may not connect", s.id))),
        _ => Ok(()),
    });
    let (tls, who) = aide_peer::e2e::server_handshake(io, &me.key, &me.creds, &trust, accept, LONG).await?;
    aide_peer::h2::serve_h2(tls, hyper::service::service_fn(echo_who(who.id))).await;
    Ok(())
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

/// What a machine answers at path.
async fn get(m: &aide_peer::Machine, path: &str) -> Result<String, Error> {
    let (status, body) = m.http().get(path).await.map_err(|e| Error::other(e.to_string()))?;
    assert_eq!(status.as_u16(), 200);
    Ok(String::from_utf8(body.to_vec()).unwrap())
}

#[tokio::test(flavor = "multi_thread")]
async fn relay_and_machine() {
    let w = world().await;
    let c = Client::connect(agent(&w), w.trust.clone()).await.unwrap();

    // The relay's control services.
    let relay = aide_peer::client_config("http://relay".parse().unwrap());
    let ctl = ClientControlServiceClient::new(c.control().await.unwrap(), relay);
    let ms = ctl.list_machines(ListMachinesRequest::default()).await.unwrap().into_owned();
    assert_eq!(ms.machines.len(), 2, "{ms:?}");
    let id = |m: &MachineEntry| unverified::<MachineCert>(&m.machine_cert).unwrap().machine_id;
    assert_eq!(ms.machines.iter().filter(|m| m.online).map(id).collect::<Vec<_>>(), [w.m1.id.as_str()]);

    // The machine, end to end: twice, the second on the kept tunnel.
    let m = c.machine(&w.m1.id, LONG).await.unwrap();
    assert_eq!(m.name, "m1");
    assert_eq!(get(&m, "/hello").await.unwrap(), format!("{} /hello", w.agent.id));
    let again = c.machine(&w.m1.id, SHORT).await.unwrap();
    assert!(again.http().same(m.http()), "another tunnel to the same machine");

    // Concurrent calls on several machines, one that is not there: the relay
    // closes its tunnel (it sends a refusal only when it is busy), and the
    // handshake reads EOF, with Go's words.
    let nobody = "m_nosuchmachine0000000000000";
    let errs = c.fan_out(&[w.m1.id.clone(), nobody.into()], |m| async move { get(&m, "/fan").await.map(|_| ()) }).await;
    let errs: Vec<String> = errs.values().map(|e| e.to_string()).collect();
    assert_eq!(errs, [format!("connect to {nobody}: e2e handshake: EOF")]);

    // The relay connection lost: the next call dials again.
    c.drop_conn();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let m = c.machine(&w.m1.id, LONG).await.unwrap();
    get(&m, "/again").await.unwrap();
    c.close();
    assert!(c.machine(&w.m1.id, Duration::from_secs(1)).await.is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn refused_admission() {
    let w = world().await;
    // Another key than the grant's: the relay refuses it.
    let err = Client::connect(impostor(&w), w.trust.clone()).await.err().expect("refused");
    assert!(err.is_admission(), "{err:?}");
    assert!(err.to_string().starts_with("relay refused admission: "), "{err}");

    // Pipelined: the dial returns, and the first call has the refusal.
    let d = Dialer { pipeline: true, ..impostor(&w) };
    let c = Client::connect(d, w.trust.clone()).await.unwrap();
    let err = c.machine(&w.m1.id, LONG).await.err().expect("refused");
    assert!(err.is_admission(), "{err:?}");
    // Refused, it does not dial again.
    let err = c.relay(SHORT).await.err().expect("refused");
    assert!(err.is_admission(), "{err:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn who_may_not_connect() {
    let w = world().await;
    // Turned away: the agent hears bad_certificate, as from a Go machine
    // (TLS 1.3: once its handshake is done, as it reads); the machine has
    // why. The alert goes out before the machine's handshake returns.
    *w.turn_away.lock().unwrap() = Some(w.agent.id.clone());
    let conn = agent(&w).dial().await.unwrap();
    let raw = conn.open_tunnel(&w.m1.id).await.unwrap();
    let (key, creds) = (&w.agent.key, &w.agent.creds);
    let (mut tls, _) = client_handshake(raw, key, creds, &w.trust, &w.m1.id, LONG).await.unwrap();
    let heard = tls.read_u8().await.unwrap_err();
    assert_eq!(heard.to_string(), "received fatal alert: BadCertificate");
    for _ in 0..100 {
        if !w.failed.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(*w.failed.lock().unwrap(), [format!("e2e handshake: {} may not connect", w.agent.id)]);
    *w.turn_away.lock().unwrap() = None;

    // A trust anchored on another owner: the machine's credentials fail.
    let other = SoftwareKey::generate();
    let t = Arc::new(Trust::new(aide_identity::owner_id(&marshal_public_key(&other.public()))));
    let c = Client::connect(agent(&w), t).await.unwrap();
    let msg = c.machine(&w.m1.id, LONG).await.err().expect("refused").to_string();
    assert!(msg.starts_with(&format!("connect to {}: e2e handshake: ", w.m1.id)), "{msg}");
}

/// The certificate a Go peer presents (one of identity.TLSCertificate's) is
/// read for what it carries, and ours is made as Go's.
#[test]
fn certificate_as_go() {
    use aide_peer::tlscert::{peer_credentials, tls_certificate};
    let go = include_bytes!("golden/go-cert.der")[..].into();
    let creds = Credentials {
        machine_name: "m1".into(),
        root_chain: MessageField::some(Default::default()),
        ..Default::default()
    };
    let (key, carries) = peer_credentials(std::slice::from_ref(&go)).unwrap();
    assert_eq!((machine_id(&marshal_public_key(&key)).as_str(), &carries), ("m_lhsw2fgmz3e36ajn753sylei", &creds));

    let (ours, _) = tls_certificate(&SoftwareKey::generate(), &creds).unwrap();
    let says = |der: &[u8]| {
        let (_, c) = x509_parser::parse_x509_certificate(der).unwrap();
        let mut exts: Vec<_> =
            c.extensions().iter().map(|e| (e.oid.to_string(), e.critical, e.value.to_vec())).collect();
        exts.sort();
        (c.version(), c.subject().to_string(), c.signature_algorithm.algorithm.to_string(), exts)
    };
    assert_eq!(says(&ours), says(&go));
}

#[tokio::test(flavor = "multi_thread")]
async fn refusals_and_probes_as_go() {
    // The bytes of Go's transport.Refuse, to an opener that takes a refusal,
    // and none to one that does not. The first is 0, which no TLS record
    // starts with.
    let (reason, msg) = ("relay_busy", "the server has 128 connections open for this device");
    let go = [b"\0\0\0\x41\x0a\x0a", reason.as_bytes(), b"\x12\x33", msg.as_bytes()].concat();
    for takes in [true, false] {
        let (mut a, mut b) = tokio::io::duplex(4096);
        let h = StreamHeader { takes_refusal: takes, ..Default::default() };
        aide_peer::limits::refuse(&mut a, &h, reason, msg).await;
        drop(a);
        let mut got = Vec::new();
        b.read_to_end(&mut got).await.unwrap();
        assert_eq!(got, if takes { go.clone() } else { vec![] });
    }

    // Probe: the relay's challenge; a server without the endpoint; nothing
    // listening. The errors are Go's.
    let w = world().await;
    let dead = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        format!("http://{}", l.local_addr().unwrap())
    };
    for (url, want) in [
        (w.url.clone(), ""),
        (
            format!("{}/nowhere", w.url),
            "failed to WebSocket dial: expected handshake response status code 101 but got 404",
        ),
        ("ftp://relay.example".into(), r#"relay url must be http(s): "ftp://relay.example""#),
        (dead, "onnection refused"),
    ] {
        let got = aide_peer::relayconn::probe(&url, &Connector::Network, SHORT).await;
        let got = got.err().map(|e| e.to_string()).unwrap_or_default();
        assert!(if want.starts_with('o') { got.contains(want) } else { got == want }, "{url}: {got}");
    }
}

/// Go's TestLocalMachineNotHere, and a machine that is here: a client
/// first looks for a machine on this computer (Dialer.local), and reaches
/// one that is over its local socket, end to end, without the relay; one
/// that is not is reached through the relay, which a client made without a
/// connection dials only then.
#[tokio::test(flavor = "multi_thread")]
async fn machine_on_this_computer() {
    let w = world().await;
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("run").join("local.sock");
    let ln = aide_local::listen(&sock).unwrap();
    let (m2, t) = (w.m2.clone(), w.trust.clone());
    tokio::spawn(async move {
        while let Ok(c) = ln.accept().await {
            tokio::spawn(serve_machine_end(c, m2.clone(), t.clone(), Arc::default()));
        }
    });
    let asked = Arc::new(Mutex::new(Vec::<String>::new()));
    let mut d = agent(&w);
    let (here, a, p) = (w.m2.id.clone(), asked.clone(), sock.clone());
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
    let c = Client::detached(d, w.trust.clone());
    assert!(c.ping(Duration::from_secs(1)).await.is_err(), "a detached client answered a ping");

    let m = c.machine(&w.m2.id, LONG).await.unwrap();
    assert_eq!(m.name, "m2");
    assert_eq!(get(&m, "/hello").await.unwrap(), format!("{} /hello", w.agent.id));
    assert!(c.conn().is_none(), "the relay was dialed for a machine on this computer");

    // m1 is not here: through the relay, dialed now.
    let m = c.machine(&w.m1.id, LONG).await.unwrap();
    assert_eq!(m.name, "m1");
    assert_eq!(*asked.lock().unwrap(), [w.m2.id.clone(), w.m1.id.clone()]);
    c.ping(SHORT).await.unwrap();
    c.close();
}

/// Go's TestLink: a client with a link reaches the relay's control services
/// and its machines through it, with no connection of its own, and holds a
/// machine to the name the link says it presented. Once the link fails the
/// client connects by itself, as one without.
#[tokio::test(flavor = "multi_thread")]
async fn link() {
    let w = world().await;
    let asked = Arc::new(Mutex::new(Vec::<String>::new()));
    let fails = Arc::new(AtomicBool::new(false));
    let mut d = agent(&w);
    let (a, f) = (asked.clone(), fails.clone());
    d.link = Some(Arc::new(move |id: &str| {
        a.lock().unwrap().push(id.to_string());
        let (fail, id) = (f.load(Ordering::SeqCst), id.to_string());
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
    let c = Client::connect(d, w.trust.clone()).await.unwrap();
    let ctl = c.control().await.unwrap();
    assert!(c.linked());
    let (_, body) = ctl.get("/whoami").await.unwrap();
    assert_eq!(&body[..], b"the relay, through the link /whoami");
    let m = c.machine("m_1", SHORT).await.unwrap();
    assert_eq!(m.name, "box");
    let (_, body) = m.http().get("/models/list").await.unwrap();
    assert_eq!(&body[..], b"m_1 /models/list");
    let again = c.machine("m_1", SHORT).await.unwrap();
    assert!(again.http().same(m.http()), "the machine was reached anew");
    c.control().await.unwrap();
    assert_eq!(*asked.lock().unwrap(), ["", "m_1"], "the link: once for the relay and once for the machine");
    assert!(c.conn().is_none(), "a client with a link has a connection of its own");

    // The link fails: the client connects to the relay itself.
    fails.store(true, Ordering::SeqCst);
    assert!(c.machine("m_2", SHORT).await.is_err(), "reached a machine nobody has");
    assert!(!c.linked(), "still linked after the link failed");
    c.control().await.unwrap();
    c.ping(SHORT).await.unwrap();
    let kept = c.machine("m_1", SHORT).await.unwrap();
    assert!(kept.http().same(m.http()), "the machine reached through the link was dropped");
    c.close();
}
