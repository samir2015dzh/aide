//! What the relay's tests share: a relay, and the owner's devices, machines
//! and agents that log in to it and connect as the apps, aided and the CLI do.

#![allow(dead_code)] // each test file uses a part of it

use std::sync::Arc;
use std::time::Duration;

use aide_cli::public::{Public, check_log_in, public_client};
use aide_identity::pb::__buffa::oneof::credentials::Subject;
use aide_identity::pb::{Credentials, Signed};
use aide_identity::{Signer, SoftwareKey, marshal_public_key};
use aide_peer::h2::H2Client;
use aide_peer::{Connector, Dialer, RelayConn};
use aide_proto::aide::relay::v1::*;
use aide_relay::{Config, Server};
use buffa::Message as _;
use connectrpc::ConnectError;
use connectrpc::client::ClientConfig;

pub const ACCOUNT: &str = "me";
pub const PASSWORD: &str = "correct horse";

pub fn spki(k: &SoftwareKey) -> Vec<u8> {
    marshal_public_key(&k.public())
}

/// A call's error as `code: message`, else "ok".
pub fn says<T>(r: Result<T, ConnectError>) -> String {
    match r {
        Ok(_) => "ok".into(),
        Err(e) => format!("{}: {}", e.code.as_str(), e.message.unwrap_or_default()),
    }
}

/// Waits up to 15 s until `ok`.
#[track_caller]
pub fn wait_for(what: &str, mut ok: impl FnMut() -> bool) -> impl Future<Output = ()> {
    let at = std::panic::Location::caller();
    async move {
        for _ in 0..1500 {
            if ok() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("{at}: no {what} within 15 s");
    }
}

pub struct Relay {
    pub server: Arc<Server>,
    pub url: String,
    serving: tokio::task::JoinHandle<()>,
    /// Its data directory, gone with it.
    pub dir: tempfile::TempDir,
}

impl Relay {
    pub async fn new() -> Relay {
        Relay::with(tempfile::tempdir().unwrap(), Config::default()).await
    }

    pub async fn with(dir: tempfile::TempDir, cfg: Config) -> Relay {
        let server = Server::open(Config { data_dir: dir.path().into(), ..cfg }).unwrap();
        let ln = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", ln.local_addr().unwrap());
        let serving = tokio::spawn(server.clone().serve(ln));
        Relay { server, url, serving, dir }
    }

    /// Closes it, which waits for its connections; its data directory.
    pub async fn stop(self) -> tempfile::TempDir {
        tokio::time::timeout(Duration::from_secs(10), self.server.close()).await.expect("close waits too long");
        self.serving.await.unwrap();
        self.dir
    }

    /// The calls before logging in.
    pub fn public(&self) -> Public {
        public_client(&Connector::Network, &self.url)
    }

    /// Sets it up from the owner's first device.
    pub async fn set_up(&self) -> Peer {
        let (key, j) = joiner(JoinKind::JOIN_KIND_DEVICE, "phone");
        let req = SetUpRequest {
            setup_code: self.server.setup_code().unwrap(),
            account: ACCOUNT.into(),
            password: PASSWORD.into(),
            joiner: j.clone().into(),
            ..Default::default()
        };
        Peer::new(&self.url, key, &j, self.public().set_up(req).await.unwrap().into_owned())
    }

    pub async fn log_in(&self, kind: JoinKind, label: &str) -> Peer {
        let (key, j) = joiner(kind, label);
        let res = self.public().log_in(log_in(ACCOUNT, PASSWORD, &j)).await.unwrap().into_owned();
        Peer::new(&self.url, key, &j, res)
    }
}

/// A new key, and what asks to log it in.
pub fn joiner(kind: JoinKind, label: &str) -> (SoftwareKey, Joiner) {
    let k = SoftwareKey::generate();
    let (public_key, platform) = (spki(&k), "linux".into());
    (k, Joiner { kind: kind.into(), public_key, label: label.into(), platform, ..Default::default() })
}

pub fn log_in(account: &str, password: &str, j: &Joiner) -> LogInRequest {
    LogInRequest { account: account.into(), password: password.into(), joiner: j.clone().into(), ..Default::default() }
}

/// A device, a machine or an agent that is logged in.
#[derive(Clone)]
pub struct Peer {
    pub url: String,
    pub role: Role,
    pub key: SoftwareKey,
    pub creds: Credentials,
    pub answer: LogInResponse,
}

impl Peer {
    /// What `answer` says of j, whose key it is, checked as the apps check it.
    #[track_caller]
    pub fn new(url: &str, key: SoftwareKey, j: &Joiner, answer: LogInResponse) -> Peer {
        check_log_in(&answer, j).unwrap();
        let cred = answer.credential.clone().into_option().unwrap();
        let role = match j.kind.as_known() {
            Some(JoinKind::JOIN_KIND_DEVICE) => Role::ROLE_OWNER,
            Some(JoinKind::JOIN_KIND_MACHINE) => Role::ROLE_MACHINE,
            _ => Role::ROLE_CLIENT,
        };
        let creds = credentials(answer.root_chain.clone().into_option().unwrap(), role, cred);
        Peer { url: url.into(), role, key, creds, answer }
    }

    /// The machine's or the agent's id.
    pub fn id(&self) -> String {
        match self.role {
            Role::ROLE_MACHINE => aide_identity::machine_id(&spki(&self.key)),
            _ => aide_identity::client_id(&spki(&self.key)),
        }
    }

    pub fn dialer(&self) -> Dialer {
        let creds = self.creds.clone();
        Dialer {
            relay_url: self.url.clone(),
            role: self.role,
            key: self.key.clone(),
            credentials: Arc::new(move || creds.clone()),
            connector: Connector::Network,
            pipeline: false,
            local: None,
            link: None,
        }
    }

    pub async fn dial(&self) -> RelayConn {
        self.dialer().dial().await.unwrap()
    }
}

pub fn credentials(chain: aide_identity::pb::RootChain, role: Role, cred: Signed) -> Credentials {
    let cred = Box::new(cred);
    let subject = match role {
        Role::ROLE_OWNER => Subject::DeviceCert(cred),
        Role::ROLE_MACHINE => Subject::MachineCert(cred),
        _ => Subject::Grant(cred),
    };
    Credentials { root_chain: chain.into(), subject: Some(subject), ..Default::default() }
}

/// What makes a control service's client of a connection.
pub async fn control(c: &RelayConn) -> (H2Client, ClientConfig) {
    (c.control().await.unwrap(), aide_peer::client_config("http://relay".parse().unwrap()))
}

/// The owner's calls, on a device's connection.
pub async fn owner(c: &RelayConn) -> OwnerControlServiceClient<H2Client> {
    let (h, cfg) = control(c).await;
    OwnerControlServiceClient::new(h, cfg)
}

/// Who Go's peers were when golden/go-relay.db.gz was made, by "machine",
/// "client" (an agent) and "device": their keys, and what Go's Dialer sent
/// a relay as them (golden/go-hello.json).
pub fn go_hello(who: &str) -> (SoftwareKey, Vec<u8>, Vec<u8>) {
    use base64::Engine as _;
    let all: serde_json::Value = serde_json::from_str(include_str!("../golden/go-hello.json")).unwrap();
    let get = |k: &str| base64::engine::general_purpose::STANDARD.decode(all[who][k].as_str().unwrap()).unwrap();
    (SoftwareKey::from_pkcs8_der(&get("key")).unwrap(), get("hello"), get("tunnel"))
}

/// One of them, on the relay at url.
pub fn go_peer(who: &str, url: &str) -> Peer {
    let (key, hello, _) = go_hello(who);
    let h = Hello::decode_from_slice(&hello[4..]).unwrap();
    let role = h.role.as_known().unwrap();
    let creds = h.credentials.into_option().unwrap();
    Peer { url: url.into(), role, key, creds, answer: LogInResponse::default() }
}

/// A data directory with a relay.db Go's relay left.
pub fn go_database(gz: &[u8]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let mut db = std::fs::File::create(dir.path().join("relay.db")).unwrap();
    std::io::copy(&mut flate2::read::GzDecoder::new(gz), &mut db).unwrap();
    dir
}
