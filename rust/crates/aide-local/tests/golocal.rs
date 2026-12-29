//! aide-local against Go's internal/localipc (the helper in
//! `testdata/golocal`, built from the repository's own packages): the
//! cases of Go's localipc_test.go, Listen's and Dial's errors word for word,
//! and each side serving the other HTTP/1.1, as a machine serves its
//! control socket and the CLI calls it, each telling who is at the other
//! end.

#![cfg(unix)]

use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::OnceLock;
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::{Request, Response};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

fn golocal() -> &'static Path {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| {
        let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let bin = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("aide-local-golocal");
        let st = Command::new("go")
            .current_dir(&repo)
            .args(["build", "-o"])
            .arg(&bin)
            .arg("./rust/crates/aide-local/tests/testdata/golocal")
            .status()
            .expect("go build");
        assert!(st.success(), "go build of golocal failed");
        bin
    })
}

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
        assert_eq!(p.pid as u32, std::process::id(), "round {round}: peer {p:?}");
        assert_eq!(PathBuf::from(&p.executable), std::env::current_exe().unwrap(), "round {round}");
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

/// The places the error cases listen and dial at, made under base.
fn fixtures(base: &Path) {
    let real = base.join("real");
    std::fs::create_dir_all(&real).unwrap();
    std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o700)).unwrap();
    symlink(&real, base.join("link")).unwrap();
    std::fs::write(real.join("file"), "keep").unwrap();
    let open = base.join("open");
    std::fs::create_dir_all(&open).unwrap();
    std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o777)).unwrap();
    let shared = base.join("shared");
    std::fs::create_dir_all(&shared).unwrap();
    std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o750)).unwrap();
    // A socket nobody serves any more (a machine that was killed).
    let stale = std::os::unix::net::UnixListener::bind(real.join("stale.sock")).unwrap();
    drop(stale);
}

fn cases(base: &Path) -> Vec<Value> {
    let b = base.to_string_lossy();
    let long = format!("{b}/real/{}.sock", "x".repeat(120));
    vec![
        json!({"fn": "listen", "path": format!("{b}/new/run/a.sock")}),
        json!({"fn": "listen", "path": format!("{b}/real/a.sock")}),
        json!({"fn": "listen", "path": format!("{b}/real/stale.sock")}),
        json!({"fn": "listen", "path": format!("{b}/shared/a.sock")}),
        json!({"fn": "listen", "path": format!("{b}/link/a.sock")}),
        json!({"fn": "listen", "path": format!("{b}/real/file")}),
        json!({"fn": "listen", "path": format!("{b}/real/file/a.sock")}),
        json!({"fn": "listen", "path": format!("{b}/open/a.sock")}),
        json!({"fn": "listen", "path": long.clone()}),
        json!({"fn": "dial", "path": format!("{b}/real/missing.sock")}),
        json!({"fn": "dial", "path": format!("{b}/real/file")}),
        json!({"fn": "dial", "path": format!("{b}/real")}),
        json!({"fn": "dial", "path": long}),
    ]
}

fn rust_answer(c: &Value) -> Value {
    let path = PathBuf::from(c["path"].as_str().unwrap());
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(async {
        match c["fn"].as_str().unwrap() {
            "listen" => match aide_local::listen(&path) {
                Err(e) => json!({"err": e.to_string()}),
                Ok(ln) => {
                    let out = json!({"sock": format!("{:o}", mode(&path)), "dir": format!("{:o}", mode(path.parent().unwrap()))});
                    drop(ln);
                    let mut out = out;
                    out["goneAfterClose"] = json!(std::fs::symlink_metadata(&path).is_err());
                    out
                }
            },
            _ => match aide_local::dial(&path).await {
                Err(e) => json!({"err": e.to_string()}),
                Ok(_) => json!({"ok": true}),
            },
        }
    })
}

/// Listen's and Dial's failures say what Go's say, and a listen that works
/// leaves the same modes behind.
#[test]
fn errors_as_go() {
    let t = Temp::new("err");
    let (gb, rb) = (t.0.join("go"), t.0.join("rs"));
    fixtures(&gb);
    fixtures(&rb);
    let mut child = Command::new(golocal()).arg("cases").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    for c in cases(&gb) {
        writeln!(stdin, "{c}").unwrap();
    }
    drop(stdin);
    let go: Vec<Value> = BufReader::new(child.stdout.take().unwrap())
        .lines()
        .map(|l| serde_json::from_str(&l.unwrap().replace(&*gb.to_string_lossy(), "$BASE")).unwrap())
        .collect();
    assert!(child.wait().unwrap().success());
    let cs = cases(&rb);
    assert_eq!(go.len(), cs.len());
    for (c, want) in cs.iter().zip(go) {
        let got: Value =
            serde_json::from_str(&rust_answer(c).to_string().replace(&*rb.to_string_lossy(), "$BASE")).unwrap();
        assert_eq!(got, want, "case {c}");
    }
}

/// A Go server in the background, until dropped (stdin closed: it stops
/// as aided does, taking its socket away).
struct GoServer(Child);

impl GoServer {
    fn start(path: &Path) -> GoServer {
        let mut child = Command::new(golocal())
            .arg("serve")
            .arg(path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.as_mut().unwrap()).read_line(&mut line).unwrap();
        assert_eq!(line, "ready\n");
        GoServer(child)
    }
    fn stop(mut self) {
        drop(self.0.stdin.take());
        assert!(self.0.wait().unwrap().success());
    }
}

impl Drop for GoServer {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Calls path once over HTTP/1.1 and says who answered. The server is asked
/// for once it has answered: on macOS the dialing end's LOCAL_PEERPID is the
/// accepted socket's last owner, which is 0 until the server accepts it.
async fn call(path: &Path, method: &str, uri: &str, body: &str) -> (aide_local::Process, u16, String) {
    let c = aide_local::dial(path).await.unwrap();
    let (mut tx, conn) = hyper::client::conn::http1::handshake(TokioIo::new(c)).await.unwrap();
    let conn = tokio::spawn(conn.without_shutdown());
    let req = Request::builder()
        .method(method)
        .uri(uri)
        .header("host", "machine")
        .body(Full::new(Bytes::from(body.to_string())))
        .unwrap();
    let res = tx.send_request(req).await.unwrap();
    let status = res.status().as_u16();
    let b = res.into_body().collect().await.unwrap().to_bytes();
    drop(tx);
    let c = conn.await.unwrap().unwrap().io.into_inner();
    (aide_local::peer(&c), status, String::from_utf8(b.to_vec()).unwrap())
}

/// A Rust client calls a Go server over Go's socket, as the Rust CLI will
/// call aided's control socket; each side sees the other. A Go server
/// killed leaves its socket behind, and a Rust one takes the path over.
#[tokio::test]
async fn rust_dials_go() {
    let t = Temp::new("rgo");
    let path = t.0.join("run").join("control.sock");
    let go = GoServer::start(&path);
    let (server, status, body) = call(&path, "GET", "/peer", "").await;
    assert_eq!(status, 200);
    let seen: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(seen["pid"], json!(std::process::id()), "who Go saw: {body}");
    assert_eq!(seen["exe"], json!(std::env::current_exe().unwrap().to_string_lossy()));
    assert_eq!(server.pid as u32, go.0.id(), "who Rust saw: {server:?}");
    assert_eq!(PathBuf::from(&server.executable), aide_base::paths::real(golocal()).unwrap());
    let (_, status, body) = call(&path, "POST", "/echo", r#"{"projects":[]}"#).await;
    assert_eq!((status, body.as_str()), (200, r#"{"projects":[]}"#));
    go.stop();
    assert!(std::fs::symlink_metadata(&path).is_err(), "Go's socket outlived its server");

    let go = GoServer::start(&path);
    drop(go); // killed: the socket stays
    assert!(std::fs::symlink_metadata(&path).is_ok());
    let ln = aide_local::listen(&path).unwrap();
    let accept = tokio::spawn(async move { ln.accept().await.map(|c| aide_local::peer(&c)) });
    // Held until accepted: on macOS a closed caller's LOCAL_PEERPID is 0.
    let c = aide_local::dial(&path).await.unwrap();
    assert_eq!(accept.await.unwrap().unwrap().pid as u32, std::process::id());
    drop(c);
}

/// Serves path over HTTP/1.1 as the machine's control socket is served:
/// /peer says who called.
fn serve(ln: aide_local::Listener) -> tokio::task::JoinHandle<()> {
    let ln = std::sync::Arc::new(ln);
    tokio::spawn(async move {
        loop {
            let Ok(c) = ln.accept().await else { return };
            let who = aide_local::peer(&c);
            tokio::spawn(async move {
                let svc = hyper::service::service_fn(move |req: Request<hyper::body::Incoming>| {
                    let who = who.clone();
                    async move {
                        let body = match req.uri().path() {
                            "/peer" => json!({"pid": who.pid, "exe": who.executable}).to_string(),
                            _ => String::from_utf8(req.into_body().collect().await?.to_bytes().to_vec()).unwrap(),
                        };
                        Ok::<_, hyper::Error>(Response::new(Full::new(Bytes::from(body))))
                    }
                });
                let _ = hyper::server::conn::http1::Builder::new().serve_connection(TokioIo::new(c), svc).await;
            });
        }
    })
}

fn go_request(path: &Path, method: &str, uri: &str, body: &str) -> (Value, u32) {
    let child = Command::new(golocal())
        .args(["request"])
        .arg(path)
        .args([method, uri, body])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let pid = child.id();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    (serde_json::from_slice(&out.stdout).unwrap(), pid)
}

/// Go's client (machine.ControlRequest's transport, which the aide CLI and
/// `aided project …` use) calls a Rust server; each side sees the other.
#[tokio::test(flavor = "multi_thread")]
async fn go_dials_rust() {
    let t = Temp::new("gor");
    let path = t.0.join("run").join("control.sock");
    let srv = serve(aide_local::listen(&path).unwrap());
    let p = path.clone();
    let (out, pid) = tokio::task::spawn_blocking(move || go_request(&p, "GET", "/peer", "")).await.unwrap();
    assert_eq!(out["status"], json!(200), "{out}");
    let seen: Value = serde_json::from_str(out["body"].as_str().unwrap()).unwrap();
    assert_eq!(seen["pid"], json!(pid), "who Rust saw: {seen}");
    assert_eq!(seen["exe"], json!(aide_base::paths::real(golocal()).unwrap().to_string_lossy()));
    assert_eq!(out["peer"]["pid"], json!(std::process::id()), "who Go saw: {out}");
    assert_eq!(out["peer"]["exe"], json!(std::env::current_exe().unwrap().to_string_lossy()));
    let p = path.clone();
    let (out, _) = tokio::task::spawn_blocking(move || go_request(&p, "POST", "/settings", "{}")).await.unwrap();
    assert_eq!((&out["status"], &out["body"]), (&json!(200), &json!("{}")));
    srv.abort();
    let _ = srv.await;
    assert!(std::fs::symlink_metadata(&path).is_err(), "the socket outlived its server");
    let p = path.clone();
    let (out, _) = tokio::task::spawn_blocking(move || go_request(&p, "GET", "/peer", "")).await.unwrap();
    assert!(out["err"].as_str().unwrap().contains("connect: no such file or directory"), "{out}");
}

/// Another user's connection is dropped, as peercred.SameUserListener
/// drops it, even where the socket's modes would let it in. (As root only:
/// it takes another user to try.)
#[tokio::test(flavor = "multi_thread")]
async fn other_users_are_dropped() {
    // SAFETY: geteuid cannot fail.
    if unsafe { libc::geteuid() } != 0 {
        eprintln!("skipped: needs root, to connect as another user");
        return;
    }
    let t = Temp::new("uid");
    let path = t.0.join("run").join("a.sock");
    let ln = aide_local::listen(&path).unwrap();
    std::fs::set_permissions(&t.0, std::fs::Permissions::from_mode(0o711)).unwrap();
    std::fs::set_permissions(path.parent().unwrap(), std::fs::Permissions::from_mode(0o711)).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o666)).unwrap();
    let accept = tokio::spawn(async move { ln.accept().await.map(|c| aide_local::peer(&c)) });
    let hold = |uid: Option<u32>| {
        let mut cmd = Command::new(golocal());
        cmd.arg("hold").arg(&path);
        if let Some(uid) = uid {
            use std::os::unix::process::CommandExt;
            cmd.uid(uid).gid(uid);
        }
        cmd.stdout(Stdio::piped()).spawn().unwrap()
    };
    let nobody = hold(Some(65534));
    let out = tokio::task::spawn_blocking(move || nobody.wait_with_output().unwrap()).await.unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), "read \"\", <nil>\n", "another user's connection was kept");
    assert!(!accept.is_finished(), "another user's connection was accepted");
    let me = hold(None);
    let pid = me.id();
    let got = tokio::time::timeout(Duration::from_secs(5), accept).await.unwrap().unwrap().unwrap();
    assert_eq!(got.pid as u32, pid);
    let _ = tokio::task::spawn_blocking(move || me.wait_with_output()).await;
}
