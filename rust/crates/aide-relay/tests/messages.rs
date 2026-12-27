//! The post office against the Go peers' code: testdata/gomessages registers
//! inboxes, publishes the owner's cards, boundary and bot directions, and
//! sends, watches, fetches, takes and acknowledges a sealed message, first
//! through the Go relay, then through this one, each on a store this test
//! made the same; what both relays kept is then compared row for row.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

use aide_identity::pb::*;
use aide_identity::*;
use aide_proto::aide::relay::v1::BotDirections;
use aide_relay::store::Store;
use aide_relay::{Config, Server};
use base64::Engine as _;
use buffa::{Message, MessageField};
use buffa_types::google::protobuf::Timestamp;

fn go_program() -> PathBuf {
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let out = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("gomessages");
    let st = Command::new("go")
        .current_dir(&repo)
        .args(["build", "-o"])
        .arg(&out)
        .arg("./rust/crates/aide-relay/tests/testdata/gomessages")
        .status()
        .expect("go is needed for the post office tests");
    assert!(st.success(), "go build of the post office test failed");
    out
}

fn b64(b: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(b)
}

fn spki(k: &SoftwareKey) -> Vec<u8> {
    marshal_public_key(&k.public())
}

fn at<B>(t: SystemTime) -> MessageField<Timestamp, B>
where
    MessageField<Timestamp, B>: From<Timestamp>,
{
    Timestamp::from(t).into()
}

fn peer(k: &SoftwareKey, id: &str, cert: &Signed) -> serde_json::Value {
    serde_json::json!({"key": b64(&k.to_pkcs8_der()), "cert": b64(&cert.encode_to_vec()), "id": id})
}

/// What a relay kept, with times and sealed bodies left out (each run seals
/// its own).
fn kept(dir: &Path) -> Vec<String> {
    let db = rusqlite::Connection::open(dir.join("relay.db")).unwrap();
    let mut out = Vec::new();
    let mut st = db
        .prepare(
            "SELECT id, inbox, state, COALESCE(ring, '<none>'), COALESCE(sender, ''), room, sealed IS NULL, expires_at - received_at FROM messages ORDER BY id",
        )
        .unwrap();
    let rows = st
        .query_map([], |r| {
            Ok(format!(
                "message {} {} {} {:?} {} {:?} dropped={} kept={}",
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, bool>(6)?,
                r.get::<_, i64>(7)?,
            ))
        })
        .unwrap();
    out.extend(rows.map(Result::unwrap));
    for q in [
        "SELECT 'registration ' || inbox FROM inbox_registrations ORDER BY inbox",
        "SELECT 'card ' || client_id FROM contact_cards ORDER BY client_id",
        "SELECT 'boundary ' || id FROM boundary_policy",
        "SELECT 'meta ' || key FROM meta WHERE key = 'bot_directions'",
    ] {
        let mut st = db.prepare(q).unwrap();
        out.extend(st.query_map([], |r| r.get::<_, String>(0)).unwrap().map(Result::unwrap));
    }
    out
}

#[tokio::test(flavor = "multi_thread")]
async fn go_post_office() {
    let bin = tokio::task::spawn_blocking(go_program);
    let now = SystemTime::now();
    let root = SoftwareKey::generate();
    let owner = owner_id(&spki(&root));
    let rc = RootCert {
        owner_id: owner.clone(),
        version: 1,
        root_keys: vec![RootKey { public_key: spki(&root), label: "first".into(), ..Default::default() }],
        issued_at: at(now),
        ..Default::default()
    };
    let chain = RootChain { certs: vec![sign(&rc, &root).unwrap()], ..Default::default() };
    let mk = SoftwareKey::generate();
    let mid = machine_id(&spki(&mk));
    let mcert = sign(
        &MachineCert {
            owner_id: owner.clone(),
            machine_id: mid.clone(),
            machine_public_key: spki(&mk),
            ..Default::default()
        },
        &root,
    )
    .unwrap();
    let ck = SoftwareKey::generate();
    let cid = client_id(&spki(&ck));
    let grant = sign(
        &Grant {
            owner_id: owner.clone(),
            grant_id: "g_mail".into(),
            version: 1,
            client_id: cid.clone(),
            client_public_key: spki(&ck),
            machine_ids: vec![mid.clone()],
            expires_at: at(now + Duration::from_secs(3600)),
            ..Default::default()
        },
        &root,
    )
    .unwrap();
    let dk = SoftwareKey::generate();
    let dcert = sign(
        &OwnerDeviceCert {
            owner_id: owner.clone(),
            device_public_key: spki(&dk),
            label: "phone".into(),
            issued_at: at(now),
            ..Default::default()
        },
        &root,
    )
    .unwrap();
    // A policy an hour ahead, kept with a device cert that no longer
    // verifies (工单 #297 条目 13), as the Go store keeps it.
    let kept_policy = sign(
        &BotDirectionPolicy {
            owner_id: owner.clone(),
            issued_at: at(now + Duration::from_secs(3600)),
            ..Default::default()
        },
        &dk,
    )
    .unwrap();
    let seeded = BotDirections {
        policy: MessageField::some(kept_policy.clone()),
        device_cert: MessageField::some(Signed::default()),
        ..Default::default()
    };
    let (go_dir, rust_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    for d in [go_dir.path(), rust_dir.path()] {
        let st = Store::open(&d.join("relay.db")).unwrap();
        st.save_owner(&owner, &chain).unwrap();
        st.put_machine_cert(&mid, &mcert).unwrap();
        drop(st);
        let db = rusqlite::Connection::open(d.join("relay.db")).unwrap();
        db.execute("INSERT INTO meta (key, value) VALUES ('bot_directions', ?)", [seeded.encode_to_vec()]).unwrap();
    }

    let ln = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let setup = serde_json::json!({
        "url": format!("http://{}", ln.local_addr().unwrap()),
        "owner_id": owner,
        "chain": b64(&chain.encode_to_vec()),
        "machine": peer(&mk, &mid, &mcert),
        "client": peer(&ck, &cid, &grant),
        "device": peer(&dk, "", &dcert),
        "kept_directions": b64(&kept_policy.encode_to_vec()),
    });
    let path = go_dir.path().join("setup.json");
    std::fs::write(&path, serde_json::to_vec(&setup).unwrap()).unwrap();
    let bin = bin.await.unwrap();
    let run = |args: Vec<std::ffi::OsString>| {
        let bin = bin.clone();
        async move {
            let mut cmd = tokio::process::Command::new(bin);
            cmd.args(args).kill_on_drop(true);
            tokio::time::timeout(Duration::from_secs(90), cmd.status()).await.expect("the Go program finished").unwrap()
        }
    };
    // First the Go relay: what is checked is what the Go relay does.
    let status = run(vec![path.clone().into(), "-go".into(), go_dir.path().into()]).await;
    assert!(status.success(), "the post office test failed against the Go relay ({status})");

    let server = Server::open(Config { data_dir: rust_dir.path().to_path_buf(), ..Default::default() }).unwrap();
    let serving = tokio::spawn(server.clone().serve(ln));
    let status = run(vec![path.into()]).await;
    assert!(status.success(), "the post office test failed against the Rust relay ({status})");
    tokio::time::timeout(Duration::from_secs(10), server.close()).await.expect("close waits for its connections");
    serving.await.unwrap();

    let (go, rust) = (kept(go_dir.path()), kept(rust_dir.path()));
    assert!(go.len() > 30, "{go:#?}");
    assert_eq!(rust, go);
}
