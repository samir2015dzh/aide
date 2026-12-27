//! Push notifications and contacts against the Go peers' code: an owner
//! device (testdata/pushclient, pkg/transport) registers for notifications,
//! a machine notifies through the relay, and the spooled notification is
//! checked byte for byte and opened; the device keeps contacts. The same
//! program runs against the Go relay first, on the same data directory.

use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, SystemTime};

use aide_identity::pb::*;
use aide_identity::*;
use aide_relay::store::Store;
use aide_relay::{Config, Server};
use base64::Engine as _;
use buffa::{Message, MessageField};
use buffa_types::google::protobuf::Timestamp;

fn go_program() -> PathBuf {
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let out = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("pushclient");
    let st = Command::new("go")
        .current_dir(&repo)
        .args(["build", "-o"])
        .arg(&out)
        .arg("./rust/crates/aide-relay/tests/testdata/pushclient")
        .status()
        .expect("go is needed for the push test");
    assert!(st.success(), "go build of the push test client failed");
    out
}

fn b64(b: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(b)
}

fn spki(k: &SoftwareKey) -> Vec<u8> {
    marshal_public_key(&k.public())
}

#[tokio::test(flavor = "multi_thread")]
async fn go_push_and_personas() {
    let bin = tokio::task::spawn_blocking(go_program);
    let dir = tempfile::tempdir().unwrap();
    let root = SoftwareKey::generate();
    let oid = owner_id(&spki(&root));
    let rc = RootCert {
        owner_id: oid.clone(),
        version: 1,
        root_keys: vec![RootKey { public_key: spki(&root), label: "first".into(), ..Default::default() }],
        issued_at: MessageField::some(Timestamp::from(SystemTime::now())),
        ..Default::default()
    };
    let chain = RootChain { certs: vec![sign(&rc, &root).unwrap()], ..Default::default() };
    let mk = SoftwareKey::generate();
    let mid = machine_id(&spki(&mk));
    let mcert = sign(
        &MachineCert {
            owner_id: oid.clone(),
            machine_id: mid.clone(),
            machine_public_key: spki(&mk),
            ..Default::default()
        },
        &root,
    )
    .unwrap();
    let dk = SoftwareKey::generate();
    let dcert = sign(
        &OwnerDeviceCert {
            owner_id: oid.clone(),
            device_public_key: spki(&dk),
            label: "phone".into(),
            issued_at: MessageField::some(Timestamp::from(SystemTime::now())),
            ..Default::default()
        },
        &root,
    )
    .unwrap();
    {
        let st = Store::open(&dir.path().join("relay.db")).unwrap();
        st.save_owner(&oid, &chain).unwrap();
        st.put_machine_cert(&mid, &mcert).unwrap();
    }

    let ln = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", ln.local_addr().unwrap());
    let spool = dir.path().join("spool");
    let setup = serde_json::json!({
        "url": url,
        "chain": b64(&chain.encode_to_vec()),
        "owner_id": oid,
        "machine": {"key": b64(&mk.to_pkcs8_der()), "cert": b64(&mcert.encode_to_vec()), "id": mid},
        "device": {"key": b64(&dk.to_pkcs8_der()), "cert": b64(&dcert.encode_to_vec()), "id": key_id(&dk.public())},
        "spool": spool,
        "go_spool": dir.path().join("go-spool"),
    });
    let path = dir.path().join("setup.json");
    std::fs::write(&path, serde_json::to_vec(&setup).unwrap()).unwrap();
    let bin = bin.await.unwrap();
    let run = |args: Vec<std::ffi::OsString>| {
        let bin = bin.clone();
        async move {
            let mut cmd = tokio::process::Command::new(bin);
            cmd.args(args).kill_on_drop(true);
            tokio::time::timeout(Duration::from_secs(90), cmd.status()).await.expect("the Go client finished").unwrap()
        }
    };
    // First the Go relay: what is checked is what it does. It leaves its
    // registration and a contact in the store for the Rust relay to find.
    let status = run(vec![path.clone().into(), "-go".into(), dir.path().into()]).await;
    assert!(status.success(), "the Go client failed against the Go relay ({status})");

    let server =
        Server::open(Config { data_dir: dir.path().to_path_buf(), push_spool: Some(spool), ..Default::default() })
            .unwrap();
    let serving = tokio::spawn(server.clone().serve(ln));
    let status = run(vec![path.clone().into()]).await;
    assert!(status.success(), "the Go client failed against the Rust relay ({status})");
    tokio::time::timeout(Duration::from_secs(10), server.close()).await.expect("close waits for its connections");
    serving.await.unwrap();

    // The second run forgot the registration and the contacts.
    let st = Store::open(&dir.path().join("relay.db")).unwrap();
    assert!(st.push_targets().unwrap().is_empty());
    assert!(st.personas().unwrap().is_empty());
}
