//! Regression tests of 工单 #239 (the 2026-12-03 concurrency audit), the
//! owner's relay path, as Go's concurrency239_test.go: O-03, O-08, O-L01,
//! O-L03, O-L04 and 工单 #253's startup helpers, against a relay that
//! answers as each test asks (testdata/gofakerelay, Go's fakeRelay).
//!
//! Left out: O-05 (overlapping restarts leave one Run) counts goroutines,
//! which a Rust task has no stack of to count; O-L05 (machinesFrom after
//! Leave) is the machines list's (owner.go's machines, another batch).

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use aide_identity::{Signer as _, SoftwareKey, marshal_public_key, owner_id, pb, sign};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::owner::{
    Config, K_ACCOUNT, K_DEVICE_CERT, K_OWNER_ID, K_RELAY_URL, K_ROOT_CHAIN, K_ROOT_PUB, K_SIGNED_OUT, Owner,
};
use crate::profiles::Device;
use crate::relay::done;

/// How the fake relay answers the next connections.
const RELAY_ACCEPT: i32 = 0; // admits the device and keeps the connection
const RELAY_CUT: i32 = 3; // admits the device, then drops the connection at once

/// The fake relay's binary, built once, beside the test binary.
fn helper() -> PathBuf {
    static BIN: Mutex<Option<PathBuf>> = Mutex::new(None);
    let mut g = BIN.lock().unwrap();
    if let Some(b) = g.as_ref() {
        return b.clone();
    }
    let exe = std::env::current_exe().unwrap();
    let bin = exe.parent().unwrap().join("aide-owner-gofakerelay");
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let st = Command::new("go")
        .current_dir(&repo)
        .args(["build", "-o"])
        .arg(&bin)
        .arg("./rust/crates/aide-owner/tests/testdata/gofakerelay")
        .status()
        .expect("go build");
    assert!(st.success(), "go build of gofakerelay failed");
    *g = Some(bin.clone());
    bin
}

/// A relay that answers as its mode says (Go's fakeRelay).
struct FakeRelay {
    child: Child,
    stdin: Option<ChildStdin>,
    out: Mutex<BufReader<ChildStdout>>,
    url: String,
}

impl FakeRelay {
    fn start(mode: i32, gate: bool) -> FakeRelay {
        let mut child =
            Command::new(helper()).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().expect("gofakerelay");
        let stdin = child.stdin.take();
        let mut out = BufReader::new(child.stdout.take().unwrap());
        let mut line = String::new();
        out.read_line(&mut line).unwrap();
        let v: Value = serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: {line:?}"));
        let mut f = FakeRelay { child, stdin, out: Mutex::new(out), url: v["url"].as_str().unwrap().into() };
        f.ask(json!({"op": "mode", "mode": mode}));
        if gate {
            f.ask(json!({"op": "gate"}));
        }
        f
    }

    fn ask(&mut self, c: Value) -> Value {
        tokio::task::block_in_place(|| {
            writeln!(self.stdin.as_mut().unwrap(), "{c}").unwrap();
            let mut line = String::new();
            self.out.lock().unwrap().read_line(&mut line).unwrap();
            let v: Value = serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: {line:?}"));
            assert!(v.get("err").is_none(), "{v}");
            v
        })
    }

    fn dials(&mut self) -> i64 {
        self.ask(json!({"op": "dials"}))["dials"].as_i64().unwrap()
    }
}

impl Drop for FakeRelay {
    fn drop(&mut self) {
        drop(self.stdin.take());
        let _ = self.child.wait();
    }
}

/// An owner's identity, as this device holds it once set up (Go's
/// testIdent).
struct Ident {
    owner_id: String,
    root: SoftwareKey,
    root_pub: Vec<u8>,
    chain: pb::RootChain,
}

impl Ident {
    fn new() -> Ident {
        let root = SoftwareKey::generate();
        let root_pub = marshal_public_key(&root.public());
        let id = owner_id(&root_pub);
        let rc = pb::RootCert {
            owner_id: id.clone(),
            version: 1,
            issued_at: buffa::MessageField::some(crate::login::now_ts()),
            root_keys: vec![pb::RootKey { public_key: root_pub.clone(), ..Default::default() }],
            ..Default::default()
        };
        let chain = pb::RootChain { certs: vec![sign(&rc, &root).unwrap()], ..Default::default() };
        Ident { owner_id: id, root, root_pub, chain }
    }

    /// A device key, and its certificate.
    fn device(&self) -> (SoftwareKey, pb::Signed) {
        let device = SoftwareKey::generate();
        let dc = pb::OwnerDeviceCert {
            owner_id: self.owner_id.clone(),
            device_public_key: marshal_public_key(&device.public()),
            issued_at: buffa::MessageField::some(crate::login::now_ts()),
            ..Default::default()
        };
        let cert = sign(&dc, &self.root).unwrap();
        (device, cert)
    }

    /// Keeps the identity on o, its relay at relay_url.
    fn save_on(&self, o: &Owner, relay_url: &str) -> crate::Result<()> {
        let (device, cert) = self.device();
        o.save_identity(&self.owner_id, relay_url, &self.root_pub, &self.chain, device, &cert, "owner")
    }
}

fn quiet(dir: &Path) -> Config {
    let mut cfg = Config::new(dir);
    cfg.log = Arc::new(|_, _, _| {});
    cfg
}

/// A device whose current profile is set up for an owner whose relay is
/// at relay_url (Go's identOwner).
fn ident_owner(dir: &Path, relay_url: &str) -> (Arc<Device>, Arc<Owner>) {
    let dev = Device::open(quiet(dir)).unwrap();
    let o = dev.owner();
    Ident::new().save_on(&o, relay_url).unwrap();
    (dev, o)
}

/// Waits up to d for cond, and says whether it came.
async fn eventually(d: Duration, mut cond: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + d;
    loop {
        if cond() {
            return true;
        }
        if Instant::now() > deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// #239 O-03: a profile whose Run stopped does not connect to its relay
/// again, as its replica's sources, still running, ask for it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn o03_stopped_profile_stays_offline() {
    let rl = FakeRelay::start(RELAY_ACCEPT, false);
    let dir = tempfile::tempdir().unwrap();
    let (dev, o) = ident_owner(dir.path(), &rl.url);
    let ctx = CancellationToken::new();
    let ran = {
        let (d, c) = (dev.clone(), ctx.clone());
        tokio::spawn(async move { d.run(c).await })
    };
    assert!(eventually(Duration::from_secs(5), || o.relay_up()).await, "the profile that runs did not connect");
    // As switchTo stops the profile it leaves: its Run ends.
    ctx.cancel();
    ran.await.unwrap();
    assert!(!o.relay_up(), "connected once stopped");
    let r = o.relay().await;
    assert!(r.is_err() && !o.relay_up(), "a stopped profile connected again");
    dev.close();
}

/// #239 O-L03: a dial under way when the profile signs out, done after it,
/// is not kept: a signed-out profile stays offline.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ol03_dial_done_after_sign_out_is_dropped() {
    let mut rl = FakeRelay::start(RELAY_ACCEPT, true);
    let dir = tempfile::tempdir().unwrap();
    let (dev, o) = ident_owner(dir.path(), &rl.url);
    let dial = {
        let o = o.clone();
        tokio::spawn(async move { o.relay().await })
    };
    rl.ask(json!({"op": "arrived"}));
    // As SignOut does, after it told the relay to stop the notifications.
    o.st.set(K_SIGNED_OUT, b"1").unwrap();
    o.state.lock().unwrap().signed_out = true;
    rl.ask(json!({"op": "open"}));
    let got = dial.await.unwrap();
    assert!(got.is_err() && !o.relay_up(), "signed out, and connected by the dial under way ({:?})", got.err());
    dev.close();
}

/// #239 O-L01: a relay connection found dead is closed as it is let go
/// of, so whoever still holds it cannot dial a connection nobody closes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ol01_dead_client_is_closed() {
    let mut rl = FakeRelay::start(RELAY_ACCEPT, false);
    let dir = tempfile::tempdir().unwrap();
    let (dev, o) = ident_owner(dir.path(), &rl.url);
    let old = o.relay().await.unwrap();
    old.drop_conn(); // the relay went
    assert!(eventually(Duration::from_secs(5), || done(&old)).await);
    let c = o.relay().await.unwrap();
    assert!(!c.same(&old), "not connected again");
    let dials = rl.dials();
    let r = old.control().await;
    assert!(r.is_err(), "the connection let go of dialed the relay again ({dials} dials, then {})", rl.dials());
    dev.close();
}

/// #239 O-L04: a connection the relay admits and that drops at once (a
/// middlebox that cuts it after the upgrade) is dialed again after a wait,
/// as a failed dial is, not at once in a loop.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ol04_dropped_at_once_waits_before_dialing() {
    let mut rl = FakeRelay::start(RELAY_CUT, false);
    let dir = tempfile::tempdir().unwrap();
    let (dev, o) = ident_owner(dir.path(), &rl.url);
    let ctx = CancellationToken::new();
    let run = {
        let (o, c) = (o.clone(), ctx.clone());
        tokio::spawn(async move { o.run(c).await })
    };
    tokio::time::sleep(Duration::from_millis(2500)).await;
    ctx.cancel();
    run.await.unwrap();
    let n = rl.dials();
    assert!(n <= 4, "{n} dials in 2.5 s to a relay that drops each connection at once, want a few");
    dev.close();
}

/// 工单 #253: the post-connect helpers (fetchMCPOn, refreshCardsOn) use
/// the connection that just opened, and never dial again when it has
/// dropped already (which would get round stayConnected's waits).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn startup_helpers_on_dropped_conn_do_not_redial() {
    let mut rl = FakeRelay::start(RELAY_CUT, false);
    let dir = tempfile::tempdir().unwrap();
    let (dev, o) = ident_owner(dir.path(), &rl.url);
    let c = o.relay().await.unwrap();
    assert!(eventually(Duration::from_secs(5), || done(&c)).await, "the cut connection did not drop");
    let before = rl.dials();
    o.fetch_mcp_on(&c).await;
    o.refresh_cards_on(&c).await;
    let got = rl.dials();
    assert_eq!(got, before, "the post-connect helpers dialed {} more times on a dropped connection", got - before);
    dev.close();
}

/// #239 O-08: the identity is kept in one commit: a write that fails (a
/// crash) part way leaves no half of it, which load would refuse or take
/// for an owner without its device cert.
#[test]
fn o08_save_identity_all_or_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let o = Owner::open_profile(quiet(dir.path())).unwrap();
    let id = Ident::new();
    let refuse = format!(
        "CREATE TRIGGER refuse_cert BEFORE INSERT ON kv WHEN NEW.key='{K_DEVICE_CERT}' BEGIN SELECT RAISE(ABORT, 'disk full'); END"
    );
    o.st.with(|db| db.execute_batch(&refuse).map_err(crate::plain)).unwrap();
    assert!(
        id.save_on(&o, "http://127.0.0.1:1").is_err(),
        "the device cert was not kept, and saveIdentity said nothing"
    );
    for k in [K_OWNER_ID, K_RELAY_URL, K_ROOT_PUB, K_ROOT_CHAIN, K_ACCOUNT] {
        assert!(o.st.get_or_empty(k).is_empty(), "{k} kept without the rest of the identity");
    }
    assert!(!o.initialized(), "set up, though the identity was not kept");
    o.st.with(|db| db.execute_batch("DROP TRIGGER refuse_cert").map_err(crate::plain)).unwrap();
    id.save_on(&o, "http://127.0.0.1:1").unwrap();
    o.close();
    // The identity kept loads.
    let again = Owner::open_profile(quiet(dir.path())).unwrap();
    assert!(again.initialized(), "the identity kept does not load");
    assert_eq!(again.state.lock().unwrap().owner_id, id.owner_id);
    again.close();
}
