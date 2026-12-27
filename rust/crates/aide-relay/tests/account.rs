//! The account (account.rs) against the Go apps' code: testdata/goaccount
//! sets the relay up with its setup code and logs in as the owner's device,
//! machines and agents do, signs, signs out and converts an old password
//! login, against the Go relay first and then the Rust one; each relay then
//! takes what the other kept (the password's Argon2id hash, the server's
//! key, the root chain it signed, the devices it signed in).

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use aide_identity::pb::{Grant, MachineCert};
use aide_identity::{Signer, Trust, key_id};
use aide_relay::store::Store;
use aide_relay::{Config, Server};

fn go_account() -> PathBuf {
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let out = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("goaccount");
    let st = Command::new("go")
        .current_dir(&repo)
        .args(["build", "-o"])
        .arg(&out)
        .arg("./rust/crates/aide-relay/tests/testdata/goaccount")
        .status()
        .expect("go is needed for the account tests");
    assert!(st.success(), "go build of the test program failed");
    out
}

/// Runs the Go program; its stdout, or a panic with its stderr.
async fn go(bin: &Path, args: &[&str]) -> String {
    let mut cmd = tokio::process::Command::new(bin);
    cmd.args(args).kill_on_drop(true);
    let out =
        tokio::time::timeout(Duration::from_secs(180), cmd.output()).await.expect("the Go program finished").unwrap();
    assert!(out.status.success(), "goaccount {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// A Rust relay on dir, and its address.
async fn rust_relay(dir: &Path, ttl: Duration) -> (Arc<Server>, String, tokio::task::JoinHandle<()>) {
    let server =
        Server::open(Config { data_dir: dir.to_path_buf(), setup_code_ttl: ttl, ..Default::default() }).unwrap();
    let ln = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", ln.local_addr().unwrap());
    let serving = tokio::spawn(server.clone().serve(ln));
    (server, url, serving)
}

async fn stop(server: Arc<Server>, serving: tokio::task::JoinHandle<()>) {
    tokio::time::timeout(Duration::from_secs(10), server.close()).await.expect("close waits for its connections");
    serving.await.unwrap();
}

fn s(p: &Path) -> &str {
    p.to_str().unwrap()
}

// relay/account_test.go's TestAccountLogIn and TestAccountSignsAndSignsOut,
// as a Go device, machines and agents see them, and each relay logging in
// on what the other set up.
#[tokio::test(flavor = "multi_thread")]
async fn go_owner_sets_up_and_logs_in() {
    let bin = tokio::task::spawn_blocking(go_account).await.unwrap();
    let (g, r) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (gstate, rstate) = (g.path().join("state.json"), r.path().join("state.json"));

    // What the Go relay does.
    go(&bin, &["-go", s(g.path()), "scenario", "-", s(&gstate)]).await;

    // The same of the Rust relay.
    let (server, url, serving) = rust_relay(r.path(), Duration::ZERO).await;
    assert_eq!(server.set_password("me", "a long password").await.unwrap_err(), "this server is not set up yet");
    let (code, until) = server.setup_code_until().unwrap();
    assert!(code.len() == 19 && until.is_none(), "{code} {until:?}");
    assert_eq!(server.setup_code().unwrap(), code, "the same code until it is taken");
    go(&bin, &["-url", &url, "scenario", &code, s(&rstate)]).await;
    assert_eq!(server.setup_code().unwrap(), "", "no setup code once set up");
    stop(server, serving).await;

    // The Go relay logs in on what the Rust relay kept, and the reverse.
    go(&bin, &["-go", s(r.path()), "verify", s(&rstate), "a new password"]).await;
    let (server, url, serving) = rust_relay(g.path(), Duration::ZERO).await;
    go(&bin, &["-url", &url, "verify", s(&gstate), "a new password"]).await;

    // The password set on the server's own computer (aide-relay password):
    // the devices and agents that logged in are signed out: the device kept
    // (from the first password), the agents of the scenario and of verify.
    assert_eq!(server.set_password("owner", "short").await.unwrap_err(), "the password needs at least 8 characters");
    assert_eq!(server.set_password("owner", "a reset password").await.unwrap(), 3);
    go(&bin, &["-url", &url, "login", "a reset password"]).await;
    stop(server, serving).await;
    // Which the Go relay takes.
    go(&bin, &["-go", s(g.path()), "login", "a reset password"]).await;

    // What both kept: the account as a hash, the server's key in the chain.
    for dir in [g.path(), r.path()] {
        let st = Store::open(&dir.join("relay.db")).unwrap();
        let a = st.account().unwrap().unwrap();
        assert_eq!(
            (a.account.as_str(), a.time, a.memory_kib, a.threads, a.salt.len(), a.hash.len()),
            ("owner", 3, 65536, 4, 16, 32)
        );
        let key = st.server_key().unwrap().unwrap();
        let chain = st.root_chain(&st.owner_id().unwrap()).unwrap().unwrap();
        let t = Trust::new(st.owner_id().unwrap());
        t.accept_root_chain(&chain).unwrap();
        assert!(t.has_root_key(&key_id(&key.public())));
        assert!(st.old_password_login().unwrap().is_none());
    }
}

// relay/account_test.go's TestAccountFromAnOldPasswordLogin: a relay.db
// written by Go as a server from before accounts kept it, converted at the
// first login by each relay alike.
#[tokio::test(flavor = "multi_thread")]
async fn old_password_login_converts() {
    let bin = tokio::task::spawn_blocking(go_account).await.unwrap();
    let src = tempfile::tempdir().unwrap();
    go(&bin, &["old", s(src.path())]).await;
    let (g, r) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    for dir in [g.path(), r.path()] {
        for e in std::fs::read_dir(src.path()).unwrap() {
            let e = e.unwrap();
            std::fs::copy(e.path(), dir.join(e.file_name())).unwrap();
        }
    }
    go(&bin, &["-go", s(g.path()), "old-login", s(g.path())]).await;
    let (server, url, serving) = rust_relay(r.path(), Duration::ZERO).await;
    go(&bin, &["-url", &url, "old-login", s(r.path())]).await;
    stop(server, serving).await;

    let old: serde_json::Value = serde_json::from_slice(&std::fs::read(src.path().join("old.json")).unwrap()).unwrap();
    let (owner, client, machine) =
        (old["owner_id"].as_str().unwrap(), old["client_id"].as_str().unwrap(), old["machine"].as_str().unwrap());
    for dir in [g.path(), r.path()] {
        let st = Store::open(&dir.join("relay.db")).unwrap();
        assert!(st.old_password_login().unwrap().is_none(), "the old record stays");
        assert_eq!(st.account().unwrap().unwrap().account, "me");
        let t = Trust::new(owner);
        t.accept_root_chain(&st.root_chain(owner).unwrap().unwrap()).unwrap();
        assert_eq!(t.root_version(), 3);
        // What the password key signed, signed again by the server's key.
        let server = key_id(&st.server_key().unwrap().unwrap().public());
        let sg = st.grant_for_client(client).unwrap().unwrap();
        let (g, _) = t.verify_grant(&sg, SystemTime::now()).unwrap();
        assert!(g.version == 2 && sg.signer_key_id == server, "the agent's grant: {g:?}");
        let _: Grant = g;
        let nc = st.machine_cert(machine).unwrap().unwrap();
        let (m, _): (MachineCert, _) = t.verify_machine_cert(&nc).unwrap();
        assert!(m.machine_id == machine && nc.signer_key_id == server);
    }
}

// relay/account_test.go's TestSetupCodeExpires, the server's part: an
// expired code is refused, the next one asked for is new, the old one is
// refused still; a server set up has none, whatever the time.
#[tokio::test(flavor = "multi_thread")]
async fn setup_code_expires() {
    let bin = tokio::task::spawn_blocking(go_account).await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let (server, url, serving) = rust_relay(dir.path(), Duration::from_secs(3600)).await;
    let (stale, until) = server.setup_code_until().unwrap();
    let left = until.unwrap().duration_since(SystemTime::now()).unwrap();
    assert!(left > Duration::from_secs(3590) && left <= Duration::from_secs(3600), "{left:?}");
    let db = rusqlite::Connection::open(dir.path().join("relay.db")).unwrap();
    let past = (SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_secs() - 1).to_string();
    db.execute("UPDATE meta SET value=? WHERE key='claim_code_until'", [past.as_bytes()]).unwrap();
    assert_eq!(
        go(&bin, &["-url", &url, "setup", &stale]).await,
        "failed_precondition: the setup code expired: print a new one on the server with aide-relay setup-code\n"
    );
    let fresh = server.setup_code().unwrap();
    assert!(fresh != stale && !fresh.is_empty());
    assert_eq!(go(&bin, &["-url", &url, "setup", &stale]).await, "permission_denied: wrong setup code\n");
    assert_eq!(go(&bin, &["-url", &url, "setup", &fresh.to_lowercase()]).await, "ok\n");
    db.execute("UPDATE meta SET value=? WHERE key='claim_code_until'", [b"1".as_slice()]).unwrap();
    assert_eq!(server.setup_code().unwrap(), "");
    assert_eq!(
        go(&bin, &["-url", &url, "setup", &fresh]).await,
        "already_exists: this server is set up already: log in with its account\n"
    );
    stop(server, serving).await;
}
