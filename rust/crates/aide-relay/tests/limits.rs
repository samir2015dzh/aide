//! What one connection may make the relay hold, and what it and the log say
//! past it (`pkg/relay/limits_test.go`, 工单 #309), against the Go peers'
//! code: testdata/golimits sets a Rust relay up as the Go tests' rig does,
//! then plays one of the Go tests as devices and machines do. What the Go
//! tests read inside the Go relay, it asks this test: how often the relay's
//! log says something (`aide_relay::log::capture`) and the relay's memory
//! (this process's resident set, for the Go heap of the relay's end).
//!
//! The scenarios run one at a time: the log copy and the memory are this
//! process's, and the timings want the CPU.

use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use aide_relay::{Config, Server};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn go_program() -> PathBuf {
    static BUILT: OnceLock<PathBuf> = OnceLock::new();
    BUILT
        .get_or_init(|| {
            let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
            let out = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("golimits");
            let st = std::process::Command::new("go")
                .current_dir(&repo)
                .args(["build", "-o"])
                .arg(&out)
                .arg("./rust/crates/aide-relay/tests/testdata/golimits")
                .status()
                .expect("go is needed for the limits tests");
            assert!(st.success(), "go build of the limits test failed");
            out
        })
        .clone()
}

/// This process's resident memory, in MiB.
fn rss_mib() -> i64 {
    let statm = std::fs::read_to_string("/proc/self/statm").unwrap_or_default();
    let pages: i64 = statm.split_whitespace().nth(1).and_then(|n| n.parse().ok()).unwrap_or(0);
    (pages * 4096) >> 20
}

/// Runs the Go scenario against a Rust relay whose writes to a peer may wait
/// stall (None: the relay's own), answering what it asks.
fn scenario(name: &str, stall: Option<Duration>) {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let bin = go_program();
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    rt.block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let log = aide_relay::log::capture();
        let server =
            Server::open(Config { data_dir: dir.path().to_path_buf(), write_stall: stall, ..Default::default() })
                .unwrap();
        let ln = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", ln.local_addr().unwrap());
        let serving = tokio::spawn(server.clone().serve(ln));

        let mut cmd = tokio::process::Command::new(&bin);
        cmd.args(["-url", &url, "-code", &server.setup_code().unwrap()]);
        if let Some(d) = stall {
            cmd.arg(format!("-stall={}", aide_relay::gofmt::duration(d)));
        }
        cmd.arg(name).stdin(Stdio::piped()).stdout(Stdio::piped()).kill_on_drop(true);
        let mut child = cmd.spawn().unwrap();
        let mut answers = child.stdin.take().unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let talk = async {
            while let Some(l) = lines.next_line().await.unwrap() {
                let Some(q) = l.strip_prefix("? ") else {
                    println!("golimits {name}: {l}");
                    continue;
                };
                let a = if let Some(text) = q.strip_prefix("log ") {
                    log.lock().unwrap().matches(text).count() as i64
                } else if q == "rss" {
                    rss_mib()
                } else {
                    panic!("golimits asked {q:?}")
                };
                answers.write_all(format!("{a}\n").as_bytes()).await.unwrap();
            }
            child.wait().await.unwrap()
        };
        let status = tokio::time::timeout(Duration::from_secs(90), talk).await.expect("the Go program finished");
        assert!(status.success(), "golimits {name} failed ({status})");
        tokio::time::timeout(Duration::from_secs(10), server.close()).await.expect("close waits for its connections");
        serving.await.unwrap();
    });
}

#[test]
fn slow_reader_holds_up_its_writer_only() {
    scenario("slow-reader", None);
}

#[test]
fn peer_that_takes_nothing_is_dropped() {
    scenario("takes-nothing", Some(Duration::from_millis(700)));
}

#[test]
fn slow_link_is_kept() {
    scenario("slow-link", Some(Duration::from_secs(10)));
}

#[test]
fn too_many_streams() {
    scenario("too-many-streams", None);
}

#[test]
fn hoarder_is_dropped() {
    scenario("hoarder", None);
}

#[test]
fn too_large_call() {
    scenario("too-large-call", None);
}

#[test]
fn too_large_frames() {
    scenario("too-large-frames", None);
}
