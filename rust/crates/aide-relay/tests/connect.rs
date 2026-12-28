//! The Rust relay's connections against the Go peers' code (pkg/transport,
//! hashicorp/yamux, coder/websocket): testdata/goclient dials it as
//! machines and agents do, and checks what it admits, refuses and passes.

use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use aide_identity::pb::*;
use aide_identity::*;
use aide_relay::store::Store;
use aide_relay::{Config, Server};
use base64::Engine as _;
use buffa::{Message, MessageField};
use buffa_types::google::protobuf::Timestamp;

fn go_client() -> PathBuf {
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let out = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("goclient");
    let st = Command::new("go")
        .current_dir(&repo)
        .args(["build", "-o"])
        .arg(&out)
        .arg("./rust/crates/aide-relay/tests/testdata/goclient")
        .status()
        .expect("go is needed for the connection tests");
    assert!(st.success(), "go build of the test client failed");
    out
}

fn b64(b: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(b)
}

fn spki(k: &SoftwareKey) -> Vec<u8> {
    marshal_public_key(&k.public())
}

struct Owner {
    root: SoftwareKey,
    id: String,
    chain: RootChain,
}

fn owner() -> Owner {
    let root = SoftwareKey::generate();
    let id = owner_id(&spki(&root));
    let rc = RootCert {
        owner_id: id.clone(),
        version: 1,
        root_keys: vec![RootKey { public_key: spki(&root), label: "first".into(), ..Default::default() }],
        issued_at: MessageField::some(Timestamp::from(SystemTime::now())),
        ..Default::default()
    };
    let chain = RootChain { certs: vec![sign(&rc, &root).unwrap()], ..Default::default() };
    Owner { root, id, chain }
}

fn machine(o: &Owner) -> (SoftwareKey, String, Signed) {
    let k = SoftwareKey::generate();
    let id = machine_id(&spki(&k));
    let cert = MachineCert {
        owner_id: o.id.clone(),
        machine_id: id.clone(),
        machine_public_key: spki(&k),
        ..Default::default()
    };
    (k, id.clone(), sign(&cert, &o.root).unwrap())
}

fn peer(k: &SoftwareKey, id: &str, cert: &Signed) -> serde_json::Value {
    serde_json::json!({"key": b64(&k.to_pkcs8_der()), "cert": b64(&cert.encode_to_vec()), "id": id})
}

#[tokio::test(flavor = "multi_thread")]
async fn go_peers() {
    let bin = tokio::task::spawn_blocking(go_client);
    let dir = tempfile::tempdir().unwrap();
    let o = owner();
    let (mk, mid, mcert) = machine(&o);
    let (sk, sid, scert) = machine(&o); // never known to the relay
    let ck = SoftwareKey::generate();
    let cid = client_id(&spki(&ck));
    let grant = Grant {
        owner_id: o.id.clone(),
        grant_id: "g_test".into(),
        version: 1,
        client_id: cid.clone(),
        client_public_key: spki(&ck),
        machine_ids: vec![mid.clone()],
        expires_at: MessageField::some(Timestamp::from(SystemTime::now() + Duration::from_secs(3600))),
        ..Default::default()
    };
    let gs = sign(&grant, &o.root).unwrap();
    {
        let st = Store::open(&dir.path().join("relay.db")).unwrap();
        st.save_owner(&o.id, &o.chain).unwrap();
        st.put_machine_cert(&mid, &mcert).unwrap();
    }
    let other = owner();
    let (ok, oid, ocert) = machine(&other);

    let ln = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", ln.local_addr().unwrap());

    let setup = serde_json::json!({
        "url": url,
        "chain": b64(&o.chain.encode_to_vec()),
        "machine": peer(&mk, &mid, &mcert),
        "client": peer(&ck, &cid, &gs),
        "stranger": peer(&sk, &sid, &scert),
        "other": {"chain": b64(&other.chain.encode_to_vec()), "machine": peer(&ok, &oid, &ocert)},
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
    // First the Go relay, on the store as this crate made it: what is checked
    // is what the Go relay does.
    let status = run(vec![path.clone().into(), "-go".into(), dir.path().into()]).await;
    assert!(status.success(), "the Go client failed against the Go relay ({status})");

    let server = Server::open(Config { data_dir: dir.path().to_path_buf(), ..Default::default() }).unwrap();
    let serving = tokio::spawn(server.clone().serve(ln));
    let status = run(vec![path.clone().into()]).await;
    assert!(status.success(), "the Go client failed against the Rust relay ({status})");

    // The agent's grant was kept once it was admitted.
    tokio::time::timeout(Duration::from_secs(10), server.close()).await.expect("close waits for its connections");
    serving.await.unwrap();
    let st = Store::open(&dir.path().join("relay.db")).unwrap();
    assert!(st.grant_for_client(&cid).unwrap().is_some());
    let _: Arc<Server> = server;
}

#[test]
fn healthz_and_not_found() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let server = Server::open(Config { data_dir: dir.path().to_path_buf(), ..Default::default() }).unwrap();
        let ln = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = ln.local_addr().unwrap();
        tokio::spawn(server.clone().serve(ln));
        let get = |path: &'static str| async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let mut c = tokio::net::TcpStream::connect(addr).await.unwrap();
            c.write_all(format!("GET {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").as_bytes())
                .await
                .unwrap();
            let mut out = String::new();
            c.read_to_string(&mut out).await.unwrap();
            out
        };
        let h = get("/healthz").await;
        assert!(h.starts_with("HTTP/1.1 200") && h.ends_with("\r\n\r\nok\n"), "{h}");
        let n = get("/nothing").await;
        assert!(n.starts_with("HTTP/1.1 404") && n.ends_with("404 page not found\n"), "{n}");
        let w = get("/v1/connect").await;
        assert!(
            w.starts_with("HTTP/1.1 426") && w.contains("Connection header \"close\" does not contain Upgrade"),
            "{w}"
        );
        server.close().await;
    });
}

/// A public call past `transport.MaxPublicCall` (1 MiB): refused as Go's
/// `limitCalls` refuses it, `resource_exhausted` with reason `relay_too_big`.
#[test]
fn public_call_too_big() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let dir = tempfile::tempdir().unwrap();
        let server = Server::open(Config { data_dir: dir.path().to_path_buf(), ..Default::default() }).unwrap();
        let ln = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = ln.local_addr().unwrap();
        tokio::spawn(server.clone().serve(ln));
        let body = vec![0u8; (1 << 20) + 1];
        let mut c = tokio::net::TcpStream::connect(addr).await.unwrap();
        let head = format!(
            "POST /aide.relay.v1.RelayPublicService/LogIn HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\
             Content-Type: application/proto\r\nContent-Length: {}\r\n\r\n",
            body.len()
        );
        c.write_all(head.as_bytes()).await.unwrap();
        let _ = c.write_all(&body).await; // the relay may answer, and close, before all of it
        let mut out = Vec::new();
        let _ = c.read_to_end(&mut out).await;
        let out = String::from_utf8_lossy(&out);
        assert!(out.starts_with("HTTP/1.1 429"), "{out}");
        assert!(
            out.contains(r#""code":"resource_exhausted""#) && out.contains("too large for the server: at most 1 MiB"),
            "{out}"
        );
        assert!(out.contains(r#""type":"aide.local.v1.ErrorReason""#), "{out}");
        server.close().await;
    });
}

/// A WebSocket message past the most it takes: the relay closes with 1009
/// and coder/websocket's reason (`read limited at 4194305 bytes`).
#[test]
fn message_too_big_closes_1009() {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
    use tokio_tungstenite::tungstenite::{Message as Ws, http::HeaderValue};
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let server = Server::open(Config { data_dir: dir.path().to_path_buf(), ..Default::default() }).unwrap();
        let ln = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = ln.local_addr().unwrap();
        tokio::spawn(server.clone().serve(ln));
        let mut req = format!("ws://{addr}/v1/connect").into_client_request().unwrap();
        req.headers_mut().insert("Sec-WebSocket-Protocol", HeaderValue::from_static(aide_relay::SUBPROTOCOL));
        let (mut ws, _) = tokio_tungstenite::connect_async_with_config(req, None, false).await.unwrap();
        let challenge = ws.next().await.unwrap().unwrap();
        assert!(matches!(challenge, Ws::Binary(_)), "{challenge:?}");
        let _ = ws.send(Ws::Binary(vec![0u8; 5 << 20].into())).await;
        let closed = tokio::time::timeout(Duration::from_secs(10), async {
            while let Some(m) = ws.next().await {
                if let Ok(Ws::Close(f)) = m {
                    return f;
                }
                if m.is_err() {
                    break;
                }
            }
            None
        })
        .await
        .expect("closed in time")
        .expect("a close frame");
        assert_eq!(closed.code, CloseCode::Size);
        assert_eq!(closed.reason.as_str(), "read limited at 4194305 bytes");
        server.close().await;
    });
}

/// A peer the relay refuses reads why, even one that wrote on past its
/// Hello (pkg/transport writes yamux frames before the answer): the relay
/// closes as Go's `conn.Close` does, with the WebSocket close handshake,
/// not by dropping the connection, which resets it with what came unread
/// and can take the answer with it.
#[test]
fn a_refused_peer_reads_why() {
    use aide_proto::aide::relay::v1::{Hello, HelloResult};
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
    use tokio_tungstenite::tungstenite::{Message as Ws, http::HeaderValue};
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let server = Server::open(Config { data_dir: dir.path().to_path_buf(), ..Default::default() }).unwrap();
        let ln = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = ln.local_addr().unwrap();
        tokio::spawn(server.clone().serve(ln));
        for round in 0..20 {
            let mut req = format!("ws://{addr}/v1/connect").into_client_request().unwrap();
            req.headers_mut().insert("Sec-WebSocket-Protocol", HeaderValue::from_static(aide_relay::SUBPROTOCOL));
            let (mut ws, _) = tokio_tungstenite::connect_async_with_config(req, None, false).await.unwrap();
            let _challenge = ws.next().await.unwrap().unwrap();
            // No credentials: refused, "missing root chain".
            let body = Hello { protocol_version: 1, ..Default::default() }.encode_to_vec();
            let mut hello = (body.len() as u32).to_be_bytes().to_vec();
            hello.extend_from_slice(&body);
            ws.send(Ws::Binary(hello.into())).await.unwrap();
            // What a session writes before the answer, which the relay never
            // reads.
            for _ in 0..4 {
                let _ = ws.send(Ws::Binary(vec![0u8; 256 << 10].into())).await;
            }
            let got = tokio::time::timeout(Duration::from_secs(10), ws.next()).await.expect("an answer");
            let Some(Ok(Ws::Binary(m))) = got else { panic!("round {round}: no answer, but {got:?}") };
            let mut r = &m[..];
            let res: HelloResult = aide_relay::read_frame(&mut r).await.unwrap();
            assert!(!res.ok && res.error == "missing root chain", "round {round}: {res:?}");
            match tokio::time::timeout(Duration::from_secs(10), ws.next()).await.expect("a close") {
                Some(Ok(Ws::Close(Some(f)))) => assert_eq!(f.code, CloseCode::Normal, "round {round}"),
                other => panic!("round {round}: not closed as Go closes: {other:?}"),
            }
        }
        server.close().await;
    });
}
