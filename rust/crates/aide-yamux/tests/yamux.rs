//! aide-yamux on the wire as hashicorp/yamux was, which the peers in the
//! field run (golden/wire.jsonl: the frames Go's end answered with), and two
//! of its sessions with each other.

use std::io::ErrorKind;
use std::sync::Arc;
use std::time::Duration;

use aide_fakes::golden;
use aide_yamux::{Config, Session, Stream};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

/// The peer's ping after each step: all the step sent came before its answer.
const MARK: [u8; 12] = [0, 2, 0, 1, 0, 0, 0, 0, 0xfe, 0xed, 0xbe, 0xef];
const MARKED: [u8; 12] = [0, 2, 0, 2, 0, 0, 0, 0, 0xfe, 0xed, 0xbe, 0xef];

async fn frame(c: &mut DuplexStream) -> Vec<u8> {
    let mut b = vec![0; 12];
    c.read_exact(&mut b).await.unwrap();
    if b[1] == 0 {
        b.resize(12 + u32::from_be_bytes(b[8..12].try_into().unwrap()) as usize, 0);
        c.read_exact(&mut b[12..]).await.unwrap();
    }
    b
}

/// One end, its peer's bytes ("in") and its caller's calls ("do"), and what
/// it sends after each ("out").
#[derive(Default)]
struct End {
    sess: Option<Session>,
    peer: Option<DuplexStream>,
    st: Option<Stream>,
}

impl End {
    async fn step(&mut self, c: &Value) -> Value {
        let s = |k: &str| c[k].as_str().unwrap_or_default();
        let n = |k: &str| c[k].as_u64().unwrap_or_default() as usize;
        if !s("start").is_empty() {
            let (a, b) = tokio::io::duplex(1 << 20);
            let new = if s("start") == "server" { Session::server } else { Session::client };
            *self = End { sess: Some(new(a, Config::default())), peer: Some(b), st: None };
        }
        let (sess, peer) = (self.sess.as_ref().unwrap(), self.peer.as_mut().unwrap());
        let (mut out, mut got) = (String::new(), vec![]);
        let done = match s("do") {
            "open" => sess.open().await.map(|st| self.st = Some(st)),
            "accept" => sess.accept().await.map(|st| self.st = Some(st)),
            "read" => {
                got.resize(n("n"), 0);
                let r = self.st.as_mut().unwrap().read_exact(&mut got).await;
                r.map(drop).inspect_err(|_| got.clear())
            }
            "write" => self.st.as_mut().unwrap().write_all(s("text").as_bytes()).await,
            "close" => self.st.as_mut().unwrap().shutdown().await,
            "go away" => {
                sess.go_away();
                Ok(())
            }
            "ping" => {
                let (r, ()) = tokio::join!(sess.ping(), async {
                    let mut f = frame(peer).await;
                    out = hex(&f);
                    f[3] = 2; // ACK
                    peer.write_all(&f).await.unwrap();
                });
                r.map(drop)
            }
            _ => {
                let b = s("in").as_bytes().chunks(2).map(|h| std::str::from_utf8(h).unwrap());
                let mut b: Vec<u8> = b.map(|h| u8::from_str_radix(h, 16).unwrap()).collect();
                b.resize(b.len() + n("zeros"), 0);
                peer.write_all(&b).await
            }
        };
        peer.write_all(&MARK).await.unwrap();
        loop {
            match frame(peer).await {
                f if f == MARKED => break,
                f => out += &hex(&f),
            }
        }
        let mut is = json!({});
        if !out.is_empty() {
            is["out"] = out.into();
        }
        if !got.is_empty() {
            let text = if got.len() > 100 { format!("{} bytes", got.len()) } else { String::from_utf8(got).unwrap() };
            is["got"] = text.into();
        }
        if let Err(e) = done {
            is["err"] = match e.kind() {
                ErrorKind::UnexpectedEof => "EOF".into(),
                ErrorKind::ConnectionReset => "connection reset".into(),
                _ => e.to_string().into(),
            };
        }
        is
    }
}

#[test]
fn frames_as_go() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let mut end = End::default();
    golden::replay(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/golden/wire.jsonl"), &[], |c| {
        rt.block_on(async { tokio::time::timeout(Duration::from_secs(20), end.step(c)).await })
            .unwrap_or_else(|_| panic!("no answer to {c}"))
    });
}

/// n bytes that no shift or loss leaves the same.
fn pattern(n: usize) -> Vec<u8> {
    (0..n as u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8).collect()
}

/// Sends n bytes on a stream the other end echoes, closes its side, and
/// checks what comes back.
async fn echo(from: &Session, n: usize) {
    let (mut r, mut w) = tokio::io::split(from.open().await.unwrap());
    let want = Arc::new(pattern(n));
    let sent = want.clone();
    let write = tokio::spawn(async move {
        w.write_all(&sent).await.unwrap();
        w.shutdown().await.unwrap(); // FIN: the echo then ends
    });
    let mut got = vec![];
    r.read_to_end(&mut got).await.unwrap();
    write.await.unwrap();
    assert!(got == *want, "echo of {n} bytes came back as {} bytes, different", got.len());
}

#[tokio::test(flavor = "multi_thread")]
async fn two_sessions() {
    let (a, b) = tokio::io::duplex(64 << 10);
    let (client, server) = (Session::client(a, Config::default()), Session::server(b, Config::default()));
    for s in [&client, &server] {
        let s = s.clone();
        tokio::spawn(async move {
            while let Ok(st) = s.accept().await {
                tokio::spawn(async move {
                    let (mut r, mut w) = tokio::io::split(st);
                    tokio::io::copy(&mut r, &mut w).await.unwrap();
                    w.shutdown().await.unwrap();
                });
            }
        });
    }
    // Past the first window (256 KiB) and the largest (1 MiB), from either end.
    for n in [0, 1, 1000, 256 << 10, 3 << 20] {
        echo(&client, n).await;
        echo(&server, n).await;
    }
    let mut all = tokio::task::JoinSet::new();
    for i in 0..100 {
        let client = client.clone();
        all.spawn(async move { echo(&client, (64 << 10) + i).await });
    }
    all.join_all().await;
    let none_left = async {
        while client.num_streams() + server.num_streams() > 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), none_left).await.expect("streams left");

    // One end closes: the other's session and streams end.
    let mut st = client.open().await.unwrap();
    st.write_all(b"x").await.unwrap();
    server.close();
    tokio::time::timeout(Duration::from_secs(10), client.closed()).await.expect("the session did not close");
    let left = tokio::time::timeout(Duration::from_secs(10), st.read_to_end(&mut vec![])).await;
    left.expect("a closed session's stream did not end").ok();
    assert!(client.open().await.is_err(), "opened a stream on a closed session");
}

/// A stream one end resets: the other's reads fail.
#[tokio::test(flavor = "multi_thread")]
async fn reset() {
    let (a, b) = tokio::io::duplex(1024);
    let (client, server) = (Session::client(a, Config::default()), Session::server(b, Config::default()));
    let mut st = client.open().await.unwrap();
    server.accept().await.unwrap().reset();
    assert_eq!(st.read_u8().await.unwrap_err().kind(), ErrorKind::ConnectionReset);
}
