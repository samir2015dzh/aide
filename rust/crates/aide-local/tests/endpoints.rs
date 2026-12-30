//! The endpoints as Go's internal/localipc had them: the cases of its
//! localipc_test.go, Listen's and Dial's errors word for word
//! (golden/errors-linux.jsonl: Go's), and which process is at the other end.

#![cfg(unix)]

use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

/// A folder of the test's own, short (socket paths have a length limit),
/// gone when the test ends.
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

fn mode(p: &Path) -> u32 {
    std::fs::metadata(p).unwrap().permissions().mode() & 0o777
}

/// Go's localipc_test.go TestEndpoint: an endpoint takes this user's
/// connections, tells who is at the other end, and can be served again at
/// the same path after a restart.
#[tokio::test]
async fn endpoint() {
    let t = Temp::new("ep");
    let path = t.0.join("run").join("test.sock");
    for round in 0..2 {
        let ln = aide_local::listen(&path).unwrap();
        let server = tokio::spawn(async move {
            let c = ln.accept().await.unwrap();
            let p = aide_local::peer(&c);
            let mut r = tokio::io::BufReader::new(c);
            let mut line = String::new();
            r.read_line(&mut line).await.unwrap();
            r.get_mut().write_all(line.as_bytes()).await.unwrap();
            (p, ln)
        });
        let mut c = tokio::time::timeout(Duration::from_secs(5), aide_local::dial(&path)).await.unwrap().unwrap();
        c.write_all(b"ping\n").await.unwrap();
        let mut r = tokio::io::BufReader::new(c);
        let mut got = String::new();
        tokio::time::timeout(Duration::from_secs(5), r.read_line(&mut got)).await.unwrap().unwrap();
        assert_eq!(got, "ping\n", "round {round}");
        let (p, ln) = server.await.unwrap();
        for p in [p, aide_local::peer(r.get_ref())] {
            assert_eq!(p.pid as u32, std::process::id(), "round {round}: peer {p:?}");
            assert_eq!(PathBuf::from(&p.executable), std::env::current_exe().unwrap(), "round {round}");
        }
        assert_eq!(mode(&path), 0o600, "round {round}: socket mode");
        assert_eq!(mode(path.parent().unwrap()), 0o700, "round {round}: folder mode");
        drop(ln);
        assert!(std::fs::symlink_metadata(&path).is_err(), "round {round}: the socket outlived its listener");
    }
}

/// Go's TestListenRejectsSymlinkDirAndRegularFile.
#[tokio::test]
async fn listen_rejects_symlink_dir_and_regular_file() {
    let t = Temp::new("rej");
    let real = t.0.join("real");
    std::fs::create_dir_all(&real).unwrap();
    std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o700)).unwrap();
    let link = t.0.join("link");
    symlink(&real, &link).unwrap();
    assert!(aide_local::listen(link.join("a.sock")).is_err(), "a symlinked socket folder was taken");
    let reg = real.join("not-a-socket");
    std::fs::write(&reg, "keep").unwrap();
    assert!(aide_local::listen(&reg).is_err(), "a regular file at the socket path was taken");
    assert_eq!(std::fs::read(&reg).unwrap(), b"keep", "the regular file was touched");
}

/// Listen's and Dial's failures say what Go's said, and a listen that works
/// leaves the same modes behind.
#[cfg(target_os = "linux")]
#[test]
fn errors_as_go() {
    use serde_json::json;
    let t = Temp::new("err");
    let dir = |name: &str, mode: u32| {
        std::fs::create_dir_all(t.0.join(name)).unwrap();
        std::fs::set_permissions(t.0.join(name), std::fs::Permissions::from_mode(mode)).unwrap();
    };
    dir("real", 0o700);
    dir("open", 0o777);
    dir("shared", 0o750);
    symlink(t.0.join("real"), t.0.join("link")).unwrap();
    std::fs::write(t.0.join("real/file"), "keep").unwrap();
    // A socket nobody serves any more (a machine that was killed).
    drop(std::os::unix::net::UnixListener::bind(t.0.join("real/stale.sock")).unwrap());

    let rt = tokio::runtime::Runtime::new().unwrap();
    let _in = rt.enter();
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/golden/errors-linux.jsonl");
    aide_fakes::golden::replay(path, &[(t.0.to_str().unwrap(), "$BASE")], |c| {
        if let Some(path) = c["dial"].as_str() {
            return rt.block_on(aide_local::dial(path)).map_or_else(|e| json!({"err": e.to_string()}), |_| json!("ok"));
        }
        let path = Path::new(c["listen"].as_str().unwrap());
        match aide_local::listen(path) {
            Err(e) => json!({"err": e.to_string()}),
            Ok(ln) => {
                let (sock, dir) = (mode(path), mode(path.parent().unwrap()));
                drop(ln);
                let gone = std::fs::symlink_metadata(path).is_err();
                json!({"sock": format!("{sock:o}"), "dir": format!("{dir:o}"), "goneAfterClose": gone})
            }
        }
    });
}

/// Another process is told by its id; another user's connection is dropped,
/// as Go's peercred.SameUserListener drops it, even where the socket's modes
/// would let it in (as root only: it takes another user to try). The other
/// process is this test, run again to dial.
#[tokio::test(flavor = "multi_thread")]
async fn other_processes() {
    if let Some(path) = std::env::var_os("AIDE_LOCAL_TEST_DIAL") {
        let mut c = aide_local::dial(PathBuf::from(path)).await.unwrap();
        let mut got = vec![];
        let end = tokio::io::AsyncReadExt::read_to_end(&mut c, &mut got);
        tokio::time::timeout(Duration::from_secs(10), end).await.expect("the connection was kept").unwrap();
        return assert_eq!(got, b"");
    }
    let t = Temp::new("uid");
    let path = t.0.join("run").join("a.sock");
    let ln = aide_local::listen(&path).unwrap();
    for (p, mode) in [(t.0.as_path(), 0o711), (path.parent().unwrap(), 0o711), (&path, 0o666)] {
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode)).unwrap();
    }
    let mut accept = tokio::spawn(async move { ln.accept().await.map(|c| (aide_local::peer(&c), c)) });
    let again = || {
        let mut c = Command::new(std::env::current_exe().unwrap());
        c.args(["--exact", "other_processes"]).env("AIDE_LOCAL_TEST_DIAL", &path).stdout(Stdio::null());
        c
    };
    // SAFETY: geteuid cannot fail.
    if unsafe { libc::geteuid() } == 0 {
        let mut nobody = again();
        std::os::unix::process::CommandExt::uid(&mut nobody, 65534);
        let st = tokio::task::spawn_blocking(move || nobody.status().unwrap()).await.unwrap();
        assert!(st.success(), "another user's connection was kept");
        assert!(!accept.is_finished(), "another user's connection was accepted");
    }
    let mut me = again().spawn().unwrap();
    let (p, c) = tokio::time::timeout(Duration::from_secs(10), &mut accept).await.unwrap().unwrap().unwrap();
    assert_eq!(p.pid as u32, me.id());
    assert_eq!(PathBuf::from(&p.executable), std::env::current_exe().unwrap());
    drop(c);
    assert!(tokio::task::spawn_blocking(move || me.wait().unwrap()).await.unwrap().success());
}
