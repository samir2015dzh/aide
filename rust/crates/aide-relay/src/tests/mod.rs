//! pkg/relay's unit tests that reach into the relay's state, ported (工单
//! #320 阶段 5): each test is named after the Go one and says which. Where
//! the Go test wraps the store (`midCall`) or watches goroutines block on a
//! mutex (`runAside`), these use the store's test hooks (`store::Hooks`) and
//! a thread that is given `ASIDE` to finish or block.

mod activity;
mod audit;
mod erase;
mod issue239;
mod updates;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use aide_identity::pb::__buffa::oneof::credentials::Subject as CredSubject;
use aide_identity::pb::{Credentials, Signed};
use aide_identity::{PublicKey, Signer, SoftwareKey, Subject, SubjectKind, marshal_public_key};
use aide_proto::aide::relay::v1::{
    Challenge, Hello, HelloResult, JoinKind, LogInRequest, LogInResponse, Role, SetUpRequest,
};
use buffa::MessageField;
use connectrpc::ConnectError;

use crate::fanout::Updates;
use crate::frame::{read_frame, write_frame};
use crate::rpc::Call;
use crate::server::{Config, Peer, Server, Tenant};

/// How long `run_aside` gives what it runs to finish before it takes it as
/// blocked, waiting for its caller (as it should be).
const ASIDE: Duration = Duration::from_secs(2);

/// `setUpTestServer`: a server set up with account "me" (password "correct
/// horse") by a device, the owner's tenant, and what setting up answered.
pub(crate) struct TestServer {
    pub dir: tempfile::TempDir,
    pub s: Arc<Server>,
    pub t: Arc<Tenant>,
    pub set: LogInResponse,
    /// The key of the device that set the server up.
    pub device: SoftwareKey,
}

impl TestServer {
    pub async fn new() -> TestServer {
        let dir = tempfile::tempdir().unwrap();
        let s = Server::open(Config { data_dir: dir.path().to_path_buf(), ..Default::default() }).unwrap();
        let code = s.setup_code().unwrap();
        let (device, dj) = joiner(JoinKind::JOIN_KIND_DEVICE);
        let req = SetUpRequest {
            setup_code: code,
            account: "me".into(),
            password: "correct horse".into(),
            joiner: MessageField::some(dj),
            ..Default::default()
        };
        let set = crate::account::set_up(&s, &Call::public("test"), req).await.unwrap();
        let t = s.tenant_for(&set.owner_id).unwrap();
        TestServer { dir, s, t, set, device }
    }

    /// `pub.LogIn` with the right password.
    pub async fn log_in(&self, j: aide_proto::aide::relay::v1::Joiner) -> Result<LogInResponse, ConnectError> {
        let req = LogInRequest {
            account: "me".into(),
            password: "correct horse".into(),
            joiner: MessageField::some(j),
            ..Default::default()
        };
        crate::account::log_in(&self.s, &Call::public("test"), req).await
    }

    /// A control call of an owner's device with that key and device cert.
    pub fn owner_call(&self, key: &SoftwareKey, device_cert: Option<Signed>) -> Call {
        let sub = subject(SubjectKind::OwnerDevice, &self.t.owner_id, key.public());
        Call::of_peer(Peer::for_test(&self.t, Role::ROLE_OWNER, sub, device_cert))
    }

    /// A control call of the device that set the server up.
    pub fn device_call(&self) -> Call {
        self.owner_call(&self.device, Some(credential(&self.set)))
    }

    /// A control call of the machine with that id.
    pub fn machine_call(&self, id: &str) -> Call {
        let sub = subject(SubjectKind::Machine, id, SoftwareKey::generate().public());
        Call::of_peer(Peer::for_test(&self.t, Role::ROLE_MACHINE, sub, None))
    }
}

/// `joiner`: a new key, and what logs in with it as kind.
pub(crate) fn joiner(kind: JoinKind) -> (SoftwareKey, aide_proto::aide::relay::v1::Joiner) {
    let k = SoftwareKey::generate();
    let j = aide_proto::aide::relay::v1::Joiner {
        kind: kind.into(),
        public_key: spki(&k),
        label: "x".into(),
        ..Default::default()
    };
    (k, j)
}

pub(crate) fn spki(k: &SoftwareKey) -> Vec<u8> {
    marshal_public_key(&k.public())
}

/// What a login signed for the one that logged in.
pub(crate) fn credential(res: &LogInResponse) -> Signed {
    res.credential.as_option().cloned().expect("a credential")
}

pub(crate) fn subject(kind: SubjectKind, id: &str, public_key: PublicKey) -> Subject {
    Subject {
        kind,
        id: id.into(),
        public_key,
        signer_key_id: String::new(),
        machine: None,
        machine_name: String::new(),
        grant: None,
        device: None,
    }
}

/// `watchMachine`: a WatchUpdates stream of machine_id's, as the relay keeps it.
pub(crate) fn watch_machine(t: &Tenant, machine_id: &str) -> Arc<Updates> {
    let q = Updates::new();
    t.live.lock().unwrap().watchers.insert(machine_id.into(), [(0, q.clone())].into());
    q
}

/// What `run_aside` runs, to be waited for.
pub(crate) struct Aside(std::thread::JoinHandle<()>);

impl Aside {
    /// Waits for it to be done; its panic is the caller's.
    pub async fn wait(self) {
        let r = tokio::task::spawn_blocking(move || self.0.join()).await.unwrap();
        if let Err(p) = r {
            std::panic::resume_unwind(p);
        }
    }
}

/// `runAside`: runs f on a thread of its own, and returns once it is done or
/// has had `ASIDE` (and is blocked, waiting for the caller, as it should be).
pub(crate) fn run_aside(f: impl FnOnce() + Send + 'static) -> Aside {
    let (tx, rx) = std::sync::mpsc::channel();
    let h = std::thread::spawn(move || {
        f();
        let _ = tx.send(());
    });
    let _ = rx.recv_timeout(ASIDE);
    Aside(h)
}

/// What a `midCall` ran aside, once the store call it waited for was made.
#[derive(Clone, Default)]
pub(crate) struct Later(Arc<Mutex<Option<Aside>>>);

impl Later {
    pub async fn wait(&self) {
        let a = self.0.lock().unwrap().take().expect("the store call was made");
        a.wait().await;
    }
}

/// `midCall` with `runAside` in its mid: in the middle of s's next store call
/// of the method on, f runs aside.
pub(crate) fn mid_aside(s: &Server, on: &'static str, f: impl FnOnce() + Send + 'static) -> Later {
    let later = Later::default();
    let slot = later.clone();
    s.store.hooks.lock().unwrap().mid = Some((on, Box::new(move || *slot.0.lock().unwrap() = Some(run_aside(f)))));
    later
}

// ---------------------------------------------------------------------------
// Over the wire, as `transport.Dialer` (L-01, L-04).

/// Serves s on a port of 127.0.0.1; its address.
pub(crate) async fn serve(s: &Arc<Server>) -> String {
    let ln = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = ln.local_addr().unwrap().to_string();
    tokio::spawn(s.clone().serve(ln));
    addr
}

pub(crate) type Conn = crate::ws::WsIo<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// The peers' WebSocket to the relay at addr.
pub(crate) async fn connect(addr: &str) -> Conn {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let mut req = format!("ws://{addr}/v1/connect").into_client_request().unwrap();
    req.headers_mut().insert(
        "Sec-WebSocket-Protocol",
        tokio_tungstenite::tungstenite::http::HeaderValue::from_static(crate::http::SUBPROTOCOL),
    );
    let (ws, _) = tokio_tungstenite::connect_async_with_config(req, None, false).await.unwrap();
    crate::ws::WsIo::new(ws)
}

/// `Dialer.Dial`: admitted as role with key and creds, the session; else
/// why not.
pub(crate) async fn dial(
    addr: &str,
    role: Role,
    key: &SoftwareKey,
    creds: Credentials,
) -> Result<aide_yamux::Session, String> {
    let mut conn = connect(addr).await;
    let ch: Challenge = read_frame(&mut conn).await.map_err(|e| format!("{e:?}"))?;
    let proof = key.sign_message(&crate::admit_message(&ch.relay_id, &ch.nonce, role as i32)).unwrap();
    let hello = Hello {
        role: role.into(),
        credentials: MessageField::some(creds),
        proof,
        protocol_version: crate::services::PROTOCOL_VERSION,
        ..Default::default()
    };
    write_frame(&mut conn, &hello).await.map_err(|e| format!("{e:?}"))?;
    let res: HelloResult = read_frame(&mut conn).await.map_err(|e| format!("{e:?}"))?;
    if !res.ok {
        return Err(res.error);
    }
    Ok(aide_yamux::Session::client(conn, aide_yamux::Config::default()))
}

/// The credentials a login gave: its root chain, and its credential as kind's.
pub(crate) fn credentials(res: &LogInResponse, kind: JoinKind) -> Credentials {
    let c = Box::new(credential(res));
    let subject = match kind {
        JoinKind::JOIN_KIND_MACHINE => CredSubject::MachineCert(c),
        JoinKind::JOIN_KIND_DEVICE => CredSubject::DeviceCert(c),
        _ => CredSubject::Grant(c),
    };
    Credentials { root_chain: res.root_chain.clone(), subject: Some(subject), ..Default::default() }
}
