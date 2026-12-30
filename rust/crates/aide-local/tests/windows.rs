//! The endpoints on Windows: the file that holds a pipe's name, and its
//! replacement while clients read it.

#![cfg(windows)]

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// A folder of the test's own, gone when the test ends.
struct Temp(PathBuf);

impl Temp {
    fn new(name: &str) -> Temp {
        let p = std::env::temp_dir().join(format!("aide-local-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        Temp(p)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn dial(path: impl AsRef<std::path::Path>) -> std::io::Result<aide_local::Conn> {
    tokio::time::timeout(Duration::from_secs(5), aide_local::dial(path)).await.expect("dialing waits")
}

/// The endpoint's file holds a pipe's name, which dial takes too; once the
/// endpoint is closed, dialing fails instead of waiting.
#[tokio::test]
async fn pipe_name_file() {
    let t = Temp::new("name");
    let path = t.0.join("run").join("test.pipe");
    let ln = aide_local::listen(&path).unwrap();
    let name = std::fs::read_to_string(&path).unwrap();
    assert!(name.starts_with(r"\\.\pipe\aide-"), "{name:?}");
    let (accepted, dialed) = tokio::join!(ln.accept(), dial(&name));
    accepted.unwrap();
    dialed.unwrap();
    drop(ln);
    assert!(dial(&path).await.is_err(), "dialed a closed endpoint");
}

/// An endpoint started again writes its new name while clients keep reading
/// the old one (as an app does for each request), and they then reach it.
#[tokio::test(flavor = "multi_thread")]
async fn name_replaced_while_read() {
    let t = Temp::new("replaced");
    let path = t.0.join("e.pipe");
    drop(aide_local::listen(&path).unwrap());
    let stop = Arc::new(AtomicBool::new(false));
    let (stopped, read) = (stop.clone(), path.clone());
    let reading = std::thread::spawn(move || {
        while !stopped.load(Ordering::Relaxed) {
            let _ = std::fs::read(&read);
        }
    });
    for _ in 0..20 {
        let ln = aide_local::listen(&path).unwrap();
        let (accepted, dialed) = tokio::join!(ln.accept(), dial(&path));
        accepted.unwrap();
        dialed.unwrap();
    }
    stop.store(true, Ordering::Relaxed);
    reading.join().unwrap();
}
