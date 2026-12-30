//! The relay's connections: what it admits, refuses and passes between its
//! peers, and what it answers whoever is no peer.

mod common;

use std::time::{Duration, SystemTime};

use aide_identity::pb::*;
use aide_identity::{Signer as _, SoftwareKey, client_id, machine_id, message_type, verify_raw};
use aide_proto::aide::relay::v1::*;
use aide_relay::store::Store;
use aide_relay::{Config, Server};
use buffa::Message;
use buffa_types::google::protobuf::Timestamp;
use common::*;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// Peers dial the relay as aided and aide do: what it admits, refuses and
/// passes between them.
#[tokio::test(flavor = "multi_thread")]
async fn peers() {
    let r = Relay::new().await;
    let phone = r.set_up().await;
    let machine = r.log_in(JoinKind::JOIN_KIND_MACHINE, "box").await;
    let conn = phone.dial().await;
    let o = owner(&conn).await;
    let sign = async |r#type: String, body: Vec<u8>| {
        let messages = vec![Unsigned { r#type, body, ..Default::default() }];
        let req = SignRequest { messages, ..Default::default() };
        o.sign(req).await.unwrap().into_owned().signed.remove(0)
    };
    // An agent whose grant the relay sees only when it connects.
    let k = SoftwareKey::generate();
    let grant = Grant {
        owner_id: phone.answer.owner_id.clone(),
        grant_id: "g_test".into(),
        version: 1,
        client_id: client_id(&spki(&k)),
        client_public_key: spki(&k),
        machine_ids: vec![machine.id()],
        expires_at: Timestamp::from(SystemTime::now() + Duration::from_secs(3600)).into(),
        ..Default::default()
    };
    let chain = phone.answer.root_chain.clone().into_option().unwrap();
    let grant = sign(message_type::<Grant>(), grant.encode_to_vec()).await;
    let role = Role::ROLE_CLIENT;
    let agent = Peer { key: k, role, creds: credentials(chain.clone(), role, grant), ..phone.clone() };
    let (mc, ac) = (machine.dial().await, agent.dial().await);
    ac.ping(Duration::from_secs(10)).await.unwrap();

    // A tunnel: the machine reads what comes, sends back its hash and it,
    // then closes. (Once either end is done, the relay closes both: a
    // tunnel is no half-close relay.)
    let sent = b"aide tunnel ".repeat(200_000); // 2.4 MB: past every window
    let (first, len) = (mc.clone(), sent.len());
    let machine_end = tokio::spawn(async move {
        let (mut st, h) = first.accept_stream().await.unwrap();
        let mut b = vec![0; len];
        st.read_exact(&mut b).await.unwrap();
        st.write_all(&Sha256::digest(&b)).await.unwrap();
        st.write_all(&b).await.unwrap();
        st.shutdown().await.unwrap();
        h
    });
    let (mut rd, mut wr) = tokio::io::split(ac.open_tunnel(&machine.id()).await.unwrap());
    let mut got = vec![];
    let (read, wrote) = tokio::join!(rd.read_to_end(&mut got), wr.write_all(&sent));
    read.unwrap();
    wrote.unwrap();
    assert!(got[..32] == *Sha256::digest(&sent) && got[32..] == sent, "{} bytes back", got.len());
    let h = machine_end.await.unwrap();
    assert_eq!(h.kind, StreamKind::STREAM_KIND_TUNNEL);
    assert_eq!(h.principal_role, Role::ROLE_CLIENT);
    assert_eq!((h.subject_id, h.machine_id), (agent.id(), machine.id()));
    assert!(h.tunnel_id.len() == 12 && h.trace_id == h.tunnel_id, "{} {}", h.tunnel_id, h.trace_id);
    // To a machine not connected: closed at once.
    let mut st = ac.open_tunnel("m_notconnected").await.unwrap();
    assert_eq!(st.read_to_end(&mut got).await.unwrap(), 0);

    // Refusals, word for word.
    let k = SoftwareKey::generate();
    let cert = MachineCert {
        owner_id: phone.answer.owner_id.clone(),
        machine_id: machine_id(&spki(&k)),
        machine_public_key: spki(&k),
        ..Default::default()
    };
    let cert = sign(message_type::<MachineCert>(), cert.encode_to_vec()).await;
    let stranger = Peer { key: k, creds: credentials(chain, machine.role, cert), ..machine.clone() };
    let elsewhere = Relay::new().await;
    elsewhere.set_up().await;
    let other = Peer { url: r.url.clone(), ..elsewhere.log_in(JoinKind::JOIN_KIND_MACHINE, "x").await };
    for (peer, want) in [
        (Peer { role: Role::ROLE_CLIENT, ..machine.clone() }, "credentials do not match role"),
        (Peer { key: agent.key.clone(), ..machine.clone() }, "bad admission proof"),
        (stranger, "unknown or removed machine"),
        (other, "this relay does not serve that owner"),
        (Peer { creds: Default::default(), ..machine.clone() }, "missing root chain"),
    ] {
        match peer.dialer().dial().await {
            Err(aide_peer::Error::Admission(why)) => assert_eq!(why, want),
            Err(e) => panic!("{e}, want {want}"),
            Ok(_) => panic!("admitted, want {want}"),
        }
    }

    // The same machine again replaces the first connection.
    let _again = machine.dial().await;
    tokio::time::timeout(Duration::from_secs(10), mc.closed()).await.expect("the machine's first connection stayed");
    // The agent's grant was kept once it was admitted.
    drop(ac);
    let st = Store::open(&r.stop().await.path().join("relay.db")).unwrap();
    assert!(st.grant_for_client(&agent.id()).unwrap().is_some());
}

/// What Go's Dialer sent, as the peers in the field do (up to v0.2.41): its
/// Hello, whose proof holds, and the header of a tunnel's stream.
#[tokio::test]
async fn reads_go_s_frames() {
    for (who, role) in [("machine", Role::ROLE_MACHINE), ("client", Role::ROLE_CLIENT), ("device", Role::ROLE_OWNER)] {
        let (key, hello, tunnel) = go_hello(who);
        let h: Hello = aide_relay::read_frame(&mut &hello[..]).await.unwrap();
        assert!(h.role == role && h.protocol_version == 1 && h.credentials.is_set(), "{h:?}");
        let signed = aide_relay::admit_message("r_recorded", &[7; 32], role as i32);
        verify_raw(&key.public(), &signed, &h.proof).unwrap();
        let h: StreamHeader = aide_relay::read_frame(&mut &tunnel[..]).await.unwrap();
        let want = StreamHeader {
            kind: StreamKind::STREAM_KIND_TUNNEL.into(),
            machine_id: "m_1".into(),
            takes_refusal: true,
            ..Default::default()
        };
        assert_eq!(h, want);
    }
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
