//! aide-peer against the Go relay and a Go machine (testdata/world): it
//! dials as an agent with credentials the relay issued, reaches the relay's
//! control services and the machine through an end-to-end tunnel, and gets
//! the relay's refusals as Go's client does.

use std::io::BufRead;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use aide_identity::pb::{Credentials, RootChain, Signed};
use aide_identity::{SoftwareKey, Trust};
use aide_peer::{Client, Connector, Dialer, Error};
use aide_proto::aide::machine::v1::{GetInfoRequest, ListProjectsRequest};
use aide_proto::aide::relay::v1::{ListMachinesRequest, Role};
use base64::Engine as _;
use buffa::{Message, MessageField};

struct World {
    child: Child,
    url: String,
    owner_id: String,
    machine_id: String,
    key: SoftwareKey,
    grant: Signed,
    chain: RootChain,
}

impl Drop for World {
    fn drop(&mut self) {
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
    let mut line = String::new();
    std::io::BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).unwrap();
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
        child,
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
    assert_eq!(ms.machines.len(), 1, "{ms:?}");
    assert!(ms.machines[0].online);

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
