//! What peers may send the relay before it trusts them, made at random
//! (工单 #319 阶段 5: admission frames, Hello, StreamHeader, yamux). Stable
//! Rust has no cargo-fuzz: these run a fixed number of random inputs, from a
//! seed that `AIDE_ROBUST_SEED` sets (and `AIDE_ROBUST_ROUNDS` how many). A
//! failure prints the seed to run it again.

use std::time::Duration;

use aide_identity::pb::*;
use aide_identity::*;
use aide_proto::aide::relay::v1::{Hello, HelloResult, Role, StreamHeader, StreamKind};
use aide_relay::{Config, Server, read_frame};
use buffa::{Message, MessageField};
use buffa_types::google::protobuf::Timestamp;
use futures_util::{SinkExt, StreamExt};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{Message as Ws, http::HeaderValue};

struct Rng(u64);

impl Rng {
    fn new() -> (Self, u64) {
        let seed = std::env::var("AIDE_ROBUST_SEED").ok().and_then(|s| s.parse().ok()).unwrap_or_else(|| {
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos() as u64 | 1
        });
        (Rng(seed), seed)
    }
    fn next(&mut self) -> u64 {
        // xorshift64*
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545F4914F6CDD1D)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    fn bytes(&mut self, n: usize) -> Vec<u8> {
        (0..n).map(|_| self.next() as u8).collect()
    }
    /// Random bytes, or a valid message with some of its bytes changed.
    fn mangled(&mut self, valid: &[u8]) -> Vec<u8> {
        match self.below(4) {
            0 => {
                let n = self.below(64);
                self.bytes(n)
            }
            1 => valid[..self.below(valid.len() + 1)].to_vec(),
            _ => {
                let mut b = valid.to_vec();
                for _ in 0..1 + self.below(4) {
                    if b.is_empty() {
                        break;
                    }
                    let i = self.below(b.len());
                    b[i] = self.next() as u8;
                }
                b
            }
        }
    }
}

fn rounds(def: usize) -> usize {
    std::env::var("AIDE_ROBUST_ROUNDS").ok().and_then(|s| s.parse().ok()).unwrap_or(def)
}

/// The length-prefixed frames: any bytes give a message or an error.
#[test]
fn frames() {
    let (mut rng, seed) = Rng::new();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let hello = Hello { role: Role::ROLE_MACHINE.into(), ..Default::default() }.encode_to_vec();
    let header =
        StreamHeader { kind: StreamKind::STREAM_KIND_TUNNEL.into(), machine_id: "m_x".into(), ..Default::default() }
            .encode_to_vec();
    for i in 0..rounds(20000) {
        let body = rng.mangled(if i % 2 == 0 { &hello } else { &header });
        let mut b = Vec::new();
        let n = match rng.below(8) {
            0 => rng.next() as u32, // any length, mostly past the limit
            1 => (1 << 20) + 1,     // just past it
            _ => body.len() as u32, // the body's
        };
        b.extend_from_slice(&n.to_be_bytes());
        b.extend_from_slice(&body);
        rt.block_on(async {
            let mut r = &b[..];
            let a: Result<Hello, _> = read_frame(&mut r).await;
            let mut r = &b[..];
            let c: Result<StreamHeader, _> = read_frame(&mut r).await;
            if n as usize > 1 << 20 {
                assert!(a.is_err() && c.is_err(), "seed {seed}: a frame of {n} bytes was taken");
            }
        });
    }
}

/// yamux: random frames from a peer end its session or are taken, and
/// never take the relay down.
#[test]
fn yamux_frames() {
    let (mut rng, seed) = Rng::new();
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    rt.block_on(async {
        for _ in 0..rounds(300) {
            let (a, mut b) = tokio::io::duplex(1 << 16);
            let sess = aide_yamux::Session::server(a, aide_yamux::Config::default());
            let mut input = Vec::new();
            for _ in 0..1 + rng.below(8) {
                // A header that is mostly right (version 0, a known type), then a body.
                let typ = rng.below(5) as u8;
                let flags = [0u16, 1, 2, 4, 8, rng.next() as u16][rng.below(6)];
                let id = [0u32, 1, 2, 3, rng.next() as u32][rng.below(5)];
                let len = [0u32, 1, 16, 256 * 1024, rng.next() as u32][rng.below(5)];
                // hashicorp/yamux's header: version, type, flags, stream, length (big-endian).
                let mut h = vec![0, typ];
                h.extend_from_slice(&flags.to_be_bytes());
                h.extend_from_slice(&id.to_be_bytes());
                h.extend_from_slice(&len.to_be_bytes());
                if rng.below(8) == 0 {
                    h[0] = rng.next() as u8;
                }
                input.extend_from_slice(&h);
                if typ == 0 {
                    let n = (len as usize).min(rng.below(4096));
                    input.extend(rng.bytes(n));
                }
            }
            use tokio::io::AsyncWriteExt;
            let _ = tokio::time::timeout(Duration::from_secs(1), b.write_all(&input)).await;
            let _ = tokio::time::timeout(Duration::from_millis(20), sess.accept()).await;
            drop(b);
            tokio::time::timeout(Duration::from_secs(5), sess.closed())
                .await
                .unwrap_or_else(|_| panic!("seed {seed}: the session did not end once its peer went"));
        }
    });
}

/// Admission over the WebSocket: a random Hello is refused or the
/// connection ends, and the relay goes on serving.
#[test]
fn admission() {
    let (mut rng, seed) = Rng::new();
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    rt.block_on(async {
        // A machine's Hello with credentials that parse, for the relay to
        // read deep into before it refuses (the proof is not signed).
        let root = SoftwareKey::generate();
        let spki = |k: &SoftwareKey| marshal_public_key(&k.public());
        let owner = owner_id(&spki(&root));
        let rc = RootCert {
            owner_id: owner.clone(),
            version: 1,
            root_keys: vec![RootKey { public_key: spki(&root), label: "first".into(), ..Default::default() }],
            issued_at: MessageField::some(Timestamp::from(std::time::SystemTime::now())),
            ..Default::default()
        };
        let chain = RootChain { certs: vec![sign(&rc, &root).unwrap()], ..Default::default() };
        let mk = SoftwareKey::generate();
        let cert = MachineCert {
            owner_id: owner,
            machine_id: machine_id(&spki(&mk)),
            machine_public_key: spki(&mk),
            ..Default::default()
        };
        let dir = tempfile::tempdir().unwrap();
        {
            let st = aide_relay::store::Store::open(&dir.path().join("relay.db")).unwrap();
            st.save_owner(&cert.owner_id, &chain).unwrap();
        }
        let server = Server::open(Config { data_dir: dir.path().to_path_buf(), ..Default::default() }).unwrap();
        let ln = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = ln.local_addr().unwrap();
        tokio::spawn(server.clone().serve(ln));
        let creds = Credentials {
            root_chain: MessageField::some(chain),
            subject: Some(aide_identity::pb::__buffa::oneof::credentials::Subject::MachineCert(Box::new(
                sign(&cert, &root).unwrap(),
            ))),
            ..Default::default()
        };
        let valid = Hello {
            role: Role::ROLE_MACHINE.into(),
            credentials: MessageField::some(creds),
            proof: vec![1; 64],
            protocol_version: 1,
            ..Default::default()
        }
        .encode_to_vec();
        for _ in 0..rounds(200) {
            let mut req = format!("ws://{addr}/v1/connect").into_client_request().unwrap();
            req.headers_mut().insert("Sec-WebSocket-Protocol", HeaderValue::from_static(aide_relay::SUBPROTOCOL));
            let (mut ws, _) = tokio_tungstenite::connect_async_with_config(req, None, false).await.unwrap();
            let _challenge = ws.next().await.unwrap().unwrap();
            let body = rng.mangled(&valid);
            let mut b = (body.len() as u32).to_be_bytes().to_vec();
            if rng.below(6) == 0 {
                b = (rng.next() as u32).to_be_bytes().to_vec();
            }
            b.extend_from_slice(&body);
            // In one message or split.
            if rng.below(2) == 0 || b.len() < 2 {
                let _ = ws.send(Ws::Binary(b.into())).await;
            } else {
                let k = 1 + rng.below(b.len() - 1);
                let _ = ws.send(Ws::Binary(b[..k].to_vec().into())).await;
                let _ = ws.send(Ws::Binary(b[k..].to_vec().into())).await;
            }
            // Refused (a HelloResult that is not ok), or closed; a frame cut
            // short waits for the 20s admission deadline: leave it.
            if let Ok(Some(Ok(Ws::Binary(m)))) = tokio::time::timeout(Duration::from_millis(500), ws.next()).await {
                let mut r = &m[..];
                let res: HelloResult = read_frame(&mut r).await.unwrap_or_else(|e| panic!("seed {seed}: answer {e:?}"));
                assert!(!res.ok, "seed {seed}: a random Hello was admitted");
            }
        }
        // Still serving.
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut c = tokio::net::TcpStream::connect(addr).await.unwrap();
        c.write_all(b"GET /healthz HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").await.unwrap();
        let mut out = String::new();
        c.read_to_string(&mut out).await.unwrap();
        assert!(out.ends_with("ok\n"), "seed {seed}: {out}");
        let _ = tokio::time::timeout(Duration::from_secs(5), server.close()).await;
    });
}
