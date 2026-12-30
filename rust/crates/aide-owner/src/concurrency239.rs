//! Regression tests of 工单 #239 (the 2026-12-03 concurrency audit), the
//! owner's relay path, together: O-03, O-08, O-L01,
//! O-L03, O-L04 and 工单 #253's startup helpers, against a relay that
//! answers as each test asks; O-01, O-05 and what is asked as the device
//! leaves its owner (O-L05), counting tasks by what they hold.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use aide_identity::{Signer as _, SoftwareKey, marshal_public_key, owner_id, pb, sign};
use aide_peer::frame::{read_frame, write_frame};
use aide_proto::aide::local::v1::{Machine as LocalMachineView, SetBotDirectionsRequest, SetupRequest};
use aide_proto::aide::relay::v1::{Challenge, Hello, HelloResult, ListMachinesResponse, MachineEntry};
use tokio::sync::watch;
use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};
use tokio_util::sync::CancellationToken;

use crate::owner::{
    Config, K_ACCOUNT, K_DEVICE_CERT, K_OWNER_ID, K_RELAY_URL, K_ROOT_CHAIN, K_ROOT_PUB, K_SIGNED_OUT, Owner,
};
use crate::profiles::Device;
use crate::relay::done;

/// A relay that admits whoever dials, once its gate is open, and keeps the
/// connection or cuts it at once (Go's fakeRelay).
struct FakeRelay {
    url: String,
    dials: Arc<AtomicUsize>,
    gate: watch::Sender<bool>,
}

impl FakeRelay {
    async fn start(cut: bool) -> FakeRelay {
        let ln = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", ln.local_addr().unwrap());
        let (dials, (gate, open)) = (Arc::new(AtomicUsize::new(0)), watch::channel(true));
        let asked = dials.clone();
        tokio::spawn(async move {
            while let Ok((conn, _)) = ln.accept().await {
                asked.fetch_add(1, Ordering::SeqCst);
                tokio::spawn(admit(conn, cut, open.clone()));
            }
        });
        FakeRelay { url, dials, gate }
    }

    /// The connections asked for so far.
    fn dials(&self) -> usize {
        self.dials.load(Ordering::SeqCst)
    }
}

async fn admit(conn: tokio::net::TcpStream, cut: bool, mut open: watch::Receiver<bool>) {
    let _ = open.wait_for(|open| *open).await;
    #[allow(clippy::result_large_err)] // the callback's type is tungstenite's
    let aide = |_: &Request, mut r: Response| {
        r.headers_mut().insert("sec-websocket-protocol", http::HeaderValue::from_static("aide.v1"));
        Ok(r)
    };
    let mut io = aide_peer::ws::WsIo::new(tokio_tungstenite::accept_hdr_async(conn, aide).await.unwrap());
    let challenge = Challenge { nonce: vec![0; 32], relay_id: "r".into(), ..Default::default() };
    write_frame(&mut io, &challenge).await.unwrap();
    read_frame::<Hello, _>(&mut io).await.unwrap();
    write_frame(&mut io, &HelloResult { ok: true, ..Default::default() }).await.unwrap();
    if cut {
        return io.close_handshake().await;
    }
    aide_yamux::Session::server(io, aide_peer::relayconn::yamux_config()).closed().await;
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
    let rl = FakeRelay::start(false).await;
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
    let rl = FakeRelay::start(false).await;
    rl.gate.send_replace(false);
    let dir = tempfile::tempdir().unwrap();
    let (dev, o) = ident_owner(dir.path(), &rl.url);
    let dial = {
        let o = o.clone();
        tokio::spawn(async move { o.relay().await })
    };
    assert!(eventually(Duration::from_secs(5), || rl.dials() > 0).await, "no dial");
    // As SignOut does, after it told the relay to stop the notifications.
    o.st.set(K_SIGNED_OUT, b"1").unwrap();
    o.state.lock().unwrap().signed_out = true;
    rl.gate.send_replace(true);
    let got = dial.await.unwrap();
    assert!(got.is_err() && !o.relay_up(), "signed out, and connected by the dial under way ({:?})", got.err());
    dev.close();
}

/// #239 O-L01: a relay connection found dead is closed as it is let go
/// of, so whoever still holds it cannot dial a connection nobody closes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ol01_dead_client_is_closed() {
    let rl = FakeRelay::start(false).await;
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
    let rl = FakeRelay::start(true).await;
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
    let rl = FakeRelay::start(true).await;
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

/// #239 O-01: while the relay cannot be reached, each listing that still
/// says a machine is online starts a follow that fails at once; its retry
/// does not add to those already waiting.
#[tokio::test]
async fn o01_follow_retries_do_not_pile_up() {
    let dir = tempfile::tempdir().unwrap();
    let (dev, o) = ident_owner(dir.path(), "http://127.0.0.1:1");
    let vps = LocalMachineView { machine_id: "m_1".into(), online: true, ..Default::default() };
    let machines = crate::replica::Polled { list: vec![vps], ..Default::default() };
    let s = crate::replica::test_sources(&o, crate::replica::SrcData { machines, ..Default::default() });
    let held = Arc::strong_count(&s); // and once more by each follow
    for i in 0..10 {
        let started = {
            let mut st = o.rep.mu.lock().unwrap();
            o.machines_listed_locked(&mut st, &s);
            st.data(&s).unwrap().feeds["m_1"].started.clone()
        };
        tokio::time::timeout(Duration::from_secs(10), started.wait())
            .await
            .unwrap_or_else(|_| panic!("listing {i}: the follow neither failed nor got ready"));
    }
    let one = eventually(Duration::from_secs(1), || Arc::strong_count(&s) <= held + 1).await;
    assert!(one, "{} retries wait after 10 listings, want one", Arc::strong_count(&s) - held);
    s.ctx.cancel();
    dev.close();
}

/// #239 O-05: two stops and starts of the device's profile at once (a
/// switch while a sign-out restarts it, say) leave one Run, which the
/// device's stop stops.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn o05_overlapping_restarts_leave_one_run() {
    let dir = tempfile::tempdir().unwrap();
    let dev = Device::open(quiet(dir.path())).unwrap();
    let o = dev.owner();
    let held = Arc::strong_count(&o); // and more by each Run
    let ctx = CancellationToken::new();
    let ran = {
        let (d, c) = (dev.clone(), ctx.clone());
        tokio::spawn(async move { d.run(c).await })
    };
    assert!(eventually(Duration::from_secs(5), || o.state.lock().unwrap().run.is_some()).await, "not running");
    // Its machine takes its time to stop.
    let (stopped, slow) = watch::channel(false);
    {
        let mut st = o.state.lock().unwrap();
        st.local_cancel = Some(CancellationToken::new());
        st.local_done = Some(slow);
    }
    let restart = || {
        let d = dev.clone();
        tokio::spawn(async move { d.restart().await })
    };
    let first = restart();
    let stopping = eventually(Duration::from_secs(5), || o.state.lock().unwrap().local_cancel.is_none()).await;
    assert!(stopping, "the first restart did not stop the profile");
    let second = restart();
    tokio::time::sleep(Duration::from_millis(200)).await;
    stopped.send_replace(true);
    first.await.unwrap();
    second.await.unwrap();
    assert!(Arc::strong_count(&o) > held, "nothing runs after the restarts");
    dev.stop().await;
    let none = eventually(Duration::from_secs(5), || Arc::strong_count(&o) == held).await;
    assert!(none, "a Run goes on that the device does not know of");
    ctx.cancel();
    ran.await.unwrap();
    dev.close();
}

/// #239 O-L05: a list the relay answered as this device left its owner (its
/// trust is gone) shows nothing, and panics nowhere.
#[test]
fn ol05_a_list_after_leaving() {
    let dir = tempfile::tempdir().unwrap();
    let (dev, o) = (Device::open(quiet(dir.path())).unwrap(), Ident::new());
    let own = dev.owner();
    o.save_on(&own, "http://127.0.0.1:1").unwrap();
    let key = marshal_public_key(&SoftwareKey::generate().public());
    let mc = pb::MachineCert {
        owner_id: o.owner_id.clone(),
        machine_id: aide_identity::machine_id(&key),
        machine_public_key: key,
        issued_at: buffa::MessageField::some(crate::login::now_ts()),
        ..Default::default()
    };
    let cert = buffa::MessageField::some(sign(&mc, &o.root).unwrap());
    let entry = MachineEntry { machine_cert: cert, online: true, ..Default::default() };
    let res = ListMachinesResponse { machines: vec![entry], ..Default::default() };
    assert_eq!(own.machines_from(&res).len(), 1);
    {
        let mut s = own.state.lock().unwrap();
        s.owner_id.clear();
        s.relay_url.clear();
        (s.root_pub, s.trust, s.device, s.device_cert) = (None, None, None, None);
    }
    assert!(own.machines_from(&res).is_empty());
    dev.close();
}

/// What the relay answers as this device leaves its owner is refused as
/// left: revoking an agent, logging this computer's CLI in, installing its
/// own machine, and the server's signature.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn answers_after_leaving_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = aide_relay::Config { data_dir: dir.path().join("relay"), ..Default::default() };
    let relay = aide_relay::Server::open(cfg).unwrap();
    let ln = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let relay_url = format!("http://{}", ln.local_addr().unwrap());
    tokio::spawn(relay.clone().serve(ln));
    let dev = Device::open(quiet(&dir.path().join("pc"))).unwrap();
    let o = dev.owner();
    let req = SetupRequest {
        relay_url,
        setup_code: relay.setup_code().unwrap(),
        account: "owner".into(),
        password: "correct horse battery".into(),
        ..Default::default()
    };
    o.setup(&req).await.unwrap();
    let key = marshal_public_key(&SoftwareKey::generate().public());
    let mc = pb::MachineCert {
        owner_id: o.state.lock().unwrap().owner_id.clone(),
        machine_id: aide_identity::machine_id(&key),
        machine_public_key: key.clone(),
        issued_at: buffa::MessageField::some(crate::login::now_ts()),
        ..Default::default()
    };
    let mc = [crate::login::Unsigned::of(&mc)];
    let cert = o.sign_root(&mc).await.unwrap().remove(0);

    o.state.lock().unwrap().trust = None; // as leaving does, its calls still out
    let left = crate::go_text(&crate::relay::err_left());
    let says = |e: Option<crate::Error>| e.map(|e| crate::go_text(&e)).unwrap_or_default();
    assert_eq!(says(o.sign_root(&mc).await.err()), left);
    assert_eq!(says(o.install_local_machine(&cert, "box").await.err()), left);
    assert_eq!(says(o.issue_local_client(&key, "cli").await.err()), left);
    assert_eq!(says(o.revoke_client("g_1").await.err()), left);
    dev.close();
}

/// A call to the relay's control services ends with its caller's patience,
/// though the client must dial the relay first and the relay does not
/// answer.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn control_ends_with_its_caller() {
    let rl = FakeRelay::start(false).await;
    rl.gate.send_replace(false);
    let dir = tempfile::tempdir().unwrap();
    let (dev, o) = ident_owner(dir.path(), &rl.url);
    let start = Instant::now();
    let r = tokio::time::timeout(Duration::from_millis(300), o.control()).await;
    assert!(r.is_err(), "the relay does not answer, and control said so at once or not at all");
    assert!(start.elapsed() < Duration::from_secs(3));
    // The next call dials anew: the one given up on holds nothing.
    rl.gate.send_replace(true);
    tokio::time::timeout(Duration::from_secs(10), o.control()).await.expect("stuck").unwrap();
    dev.close();
}

/// 工单 #270 ④: what retired features kept goes when the profile opens;
/// the rest stays.
#[test]
fn retired_features_are_forgotten() {
    let dir = tempfile::tempdir().unwrap();
    let o = Owner::open_profile(quiet(dir.path())).unwrap();
    for k in crate::owner::RETIRED_KEYS {
        o.st.set(k, b"[]").unwrap();
    }
    o.st.set(K_ACCOUNT, b"someone").unwrap();
    o.close();
    let o = Owner::open_profile(quiet(dir.path())).unwrap();
    for k in crate::owner::RETIRED_KEYS {
        assert!(o.st.get_or_empty(k).is_empty(), "{k} still kept");
    }
    assert_eq!(o.st.get_or_empty(K_ACCOUNT), b"someone");
    o.close();
}

/// Bots may all write to each other until told not to; allowing all of one
/// machine's keeps what is off between it and another (工单 #257).
#[tokio::test]
async fn bot_directions_within_one_machine() {
    let dir = tempfile::tempdir().unwrap();
    let o = Owner::open_profile(quiet(dir.path())).unwrap();
    assert!(o.get_bot_directions().await.unwrap().disabled.is_empty());
    let to =
        |to: &str| pb::BotDirection { from_bot_key: "m:m1/claude".into(), to_bot_key: to.into(), ..Default::default() };
    let disable = vec![to("m:m2/codex"), to("m:m1/codex")];
    let set = o.set_bot_directions(&SetBotDirectionsRequest { disable, ..Default::default() }).await.unwrap();
    assert_eq!(set.disabled.len(), 2);
    let local = SetBotDirectionsRequest { allow_all_local: true, local_machine_id: "m1".into(), ..Default::default() };
    assert_eq!(o.set_bot_directions(&local).await.unwrap().disabled, [to("m:m2/codex")]);
    o.close();
}
