//! aide-yamux against hashicorp/yamux, as the relay's peers run it: the Go
//! end (testdata/goyamux) dials, runs a scenario and says whether it went
//! as it should; this end serves.

use std::path::PathBuf;
use std::process::Command;
use std::sync::OnceLock;
use std::time::Duration;

use aide_yamux::{Config, Session, Stream};
use sha2_free::sha256;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// The Go peer, built once.
fn go_peer() -> &'static PathBuf {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| {
        let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let repo = manifest.join("../../..");
        let out = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("goyamux");
        let st = Command::new("go")
            .current_dir(&repo)
            .args(["build", "-o"])
            .arg(&out)
            .arg("./rust/crates/aide-yamux/tests/testdata/goyamux")
            .status()
            .expect("go is needed for the interop tests");
        assert!(st.success(), "go build of the interop peer failed");
        out
    })
}

fn pattern(n: usize, seed: u64) -> Vec<u8> {
    // Go's math/rand/v2 PCG, so both ends make the same bytes.
    let mut p = Pcg::new(seed, seed);
    (0..n).map(|_| p.uint32() as u8).collect()
}

/// math/rand/v2's PCG (128-bit LCG, DXSM output).
struct Pcg {
    hi: u64,
    lo: u64,
}

impl Pcg {
    fn new(seed1: u64, seed2: u64) -> Self {
        Pcg { hi: seed1, lo: seed2 }
    }
    fn next(&mut self) -> (u64, u64) {
        const MUL_HI: u64 = 2549297995355413924;
        const MUL_LO: u64 = 4865540595714422341;
        const INC_HI: u64 = 6364136223846793005;
        const INC_LO: u64 = 1442695040888963407;
        let x = ((self.hi as u128) << 64) | self.lo as u128;
        let m = ((MUL_HI as u128) << 64) | MUL_LO as u128;
        let i = ((INC_HI as u128) << 64) | INC_LO as u128;
        let s = x.wrapping_mul(m).wrapping_add(i);
        self.hi = (s >> 64) as u64;
        self.lo = s as u64;
        (self.hi, self.lo)
    }
    fn uint64(&mut self) -> u64 {
        let (mut hi, lo) = self.next();
        const CHEAP_MUL: u64 = 0xda942042e4dd58b5;
        hi ^= hi >> 32;
        hi = hi.wrapping_mul(CHEAP_MUL);
        hi ^= hi >> (32 + 16);
        hi.wrapping_mul(lo | 1)
    }
    fn uint32(&mut self) -> u32 {
        (self.uint64() >> 32) as u32
    }
}

/// What the Go end asks of a stream it opens, by its first byte.
async fn serve_stream(sess: Session, mut st: Stream) {
    let mut cmd = [0u8; 1];
    if st.read_exact(&mut cmd).await.is_err() {
        return;
    }
    match cmd[0] {
        b'e' => {
            let mut buf = vec![0u8; 32 << 10];
            loop {
                let n = st.read(&mut buf).await.unwrap();
                if n == 0 {
                    break;
                }
                st.write_all(&buf[..n]).await.unwrap();
            }
            st.shutdown().await.unwrap();
        }
        b'p' => {
            sess.ping().await.unwrap();
            st.write_all(b"ok").await.unwrap();
            st.shutdown().await.unwrap();
        }
        b'o' => {
            let mut o = sess.open().await.unwrap();
            let data = pattern(2 << 20, 7);
            o.write_all(&data).await.unwrap();
            o.shutdown().await.unwrap();
            let mut sum = Vec::new();
            o.read_to_end(&mut sum).await.unwrap();
            assert_eq!(sum, sha256(&data));
            st.write_all(b"ok").await.unwrap();
            st.shutdown().await.unwrap();
        }
        b'g' => {
            sess.go_away();
            st.write_all(b"ok").await.unwrap();
            st.shutdown().await.unwrap();
        }
        b'c' => sess.close(),
        b'x' => st.reset(),
        c => panic!("unknown command {c}"),
    }
}

async fn run(scenario: &str) {
    let ln = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = ln.local_addr().unwrap();
    let mut child = tokio::process::Command::new(go_peer()).arg(addr.to_string()).arg(scenario).spawn().unwrap();
    let (conn, _) = tokio::time::timeout(Duration::from_secs(20), ln.accept()).await.unwrap().unwrap();
    let sess = Session::server(conn, Config::default());
    let server = {
        let sess = sess.clone();
        tokio::spawn(async move {
            while let Ok(st) = sess.accept().await {
                tokio::spawn(serve_stream(sess.clone(), st));
            }
        })
    };
    let status = tokio::time::timeout(Duration::from_secs(60), child.wait()).await.unwrap().unwrap();
    assert!(status.success(), "{scenario}: the Go end failed ({status})");
    tokio::time::timeout(Duration::from_secs(10), sess.closed()).await.expect("the Go end's close closes the session");
    server.await.unwrap();
    assert_eq!(sess.num_streams(), 0, "{scenario}: streams left");
}

#[tokio::test(flavor = "multi_thread")]
async fn echo() {
    run("echo").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent() {
    run("concurrent").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn ping() {
    run("ping").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn opened() {
    run("opened").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn go_away() {
    run("goaway").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn close() {
    run("close").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn reset() {
    run("reset").await;
}

#[test]
fn pattern_matches_go() {
    // rand.New(rand.NewPCG(1, 2)).Uint64(), from math/rand/v2's own tests.
    let mut p = Pcg::new(1, 2);
    assert_eq!(p.uint64(), 0xc4f5a58656eef510);
}

mod sha2_free {
    pub fn sha256(b: &[u8]) -> Vec<u8> {
        use sha2::Digest;
        sha2::Sha256::digest(b).to_vec()
    }
}
