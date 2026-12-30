//! The account over the wire: setting the server up with its code, logging
//! in as the owner's devices, machines and agents do, signing, signing out,
//! and every refusal word for word (Go's `relay/account_test.go`); and the
//! databases Go's relay left (golden/*.db.gz), which this one goes on with.

mod common;

use std::time::{Duration, SystemTime};

use aide_cli::public::{log_in_to, public_client};
use aide_identity::pb::*;
use aide_identity::{NO_EXPIRY_UNIX, SoftwareKey, Trust, allows, key_id, message_type, unverified, verify_with};
use aide_peer::Connector;
use aide_proto::aide::relay::v1::*;
use aide_relay::Config;
use aide_relay::store::Store;
use buffa::{Message, MessageName};
use common::*;
use rusqlite::Connection;

const NEW: &str = "a new password";
const WRONG: &str = "permission_denied: wrong account or password";

fn device_key_id(k: &SoftwareKey) -> String {
    key_id(&aide_identity::Signer::public(k))
}

fn to_sign<M: Message + MessageName>(m: &M) -> SignRequest {
    let u = Unsigned { r#type: message_type::<M>(), body: m.encode_to_vec(), ..Default::default() };
    SignRequest { messages: vec![u], ..Default::default() }
}

fn trust(owner_id: &str, chain: &RootChain) -> Trust {
    let t = Trust::new(owner_id);
    t.accept_root_chain(chain).unwrap();
    t
}

/// The public calls from another address of this computer's: the relay
/// limits logins by address.
fn public_from(url: &str, ip: &'static str) -> aide_cli::public::Public {
    let to = url.trim_start_matches("http://").parse().unwrap();
    let connect = move || -> futures_util::future::BoxFuture<'static, std::io::Result<aide_peer::BoxIo>> {
        Box::pin(async move {
            let s = tokio::net::TcpSocket::new_v4()?;
            s.bind(format!("{ip}:0").parse().unwrap())?;
            Ok(Box::new(s.connect(to).await?) as aide_peer::BoxIo)
        })
    };
    public_client(&Connector::InProcess(std::sync::Arc::new(connect)), url)
}

#[tokio::test(flavor = "multi_thread")]
async fn sets_up_and_logs_in() {
    let r = Relay::new().await;
    let p = r.public();
    assert_eq!(r.server.set_password(ACCOUNT, "a long password").await.unwrap_err(), "this server is not set up yet");
    let (code, until) = r.server.setup_code_until().unwrap();
    assert!(code.len() == 19 && until.is_none(), "{code} {until:?}");
    assert_eq!(r.server.setup_code().unwrap(), code, "the same code until it is taken");
    assert!(!p.get_info(GetInfoRequest::default()).await.unwrap().into_owned().claimed);

    let (key, mut j) = joiner(JoinKind::JOIN_KIND_DEVICE, "phone");
    let set_up = |code: &str, account: &str, password: &str, j: Option<Joiner>| {
        p.set_up(SetUpRequest {
            setup_code: code.into(),
            account: account.into(),
            password: password.into(),
            joiner: j.into(),
            ..Default::default()
        })
    };
    assert_eq!(
        says(p.log_in(log_in(ACCOUNT, PASSWORD, &j)).await),
        "failed_precondition: this server is not set up yet: set it up with the setup code it printed"
    );
    let no_key = Joiner { public_key: vec![], ..j.clone() };
    for (code, account, password, j, want) in [
        ("WRONG", ACCOUNT, PASSWORD, Some(j.clone()), "permission_denied: wrong setup code"),
        (&code, ACCOUNT, "short", Some(j.clone()), "invalid_argument: the password needs at least 8 characters"),
        (
            &code,
            "Password1",
            " password1 ",
            Some(j.clone()),
            "invalid_argument: the password can't be the account name",
        ),
        (&code, ACCOUNT, PASSWORD, None, "invalid_argument: say what logs in"),
        (&code, ACCOUNT, PASSWORD, Some(no_key), "invalid_argument: its key: asn1: syntax error: sequence truncated"),
    ] {
        assert_eq!(says(set_up(code, account, password, j).await), want);
    }

    // Set up, as the app does with its own machine.
    j.machine_public_key = spki(&SoftwareKey::generate());
    j.machine_name = "pc".into();
    let set = set_up(&format!(" {code} "), " Me ", PASSWORD, Some(j.clone())).await.unwrap().into_owned();
    assert_eq!((set.account.as_str(), set.machine_name.as_str()), ("me", "pc"));
    let phone = Peer::new(&r.url, key, &j, set);
    let owner_id = phone.answer.owner_id.clone();
    let t = trust(&owner_id, &phone.answer.root_chain);
    let roots: Vec<_> = t.root().unwrap().root_keys.into_iter().map(|k| (k.platform, k.label)).collect();
    assert_eq!(roots, [("server".into(), "服务器".into())]);
    let info = p.get_info(GetInfoRequest::default()).await.unwrap().into_owned();
    assert!(info.claimed && info.owner_id == owner_id, "{info:?}");
    assert_eq!(
        says(set_up(&code, "evil", "evil password", Some(j)).await),
        "already_exists: this server is set up already: log in with its account"
    );
    assert_eq!(r.server.setup_code().unwrap(), "", "a setup code once set up");

    // A device named by its host, a machine whose name another has, an agent.
    let (laptop, mut j) = joiner(JoinKind::JOIN_KIND_DEVICE, "");
    j.hostname = "laptop".into();
    let res = log_in_to(&p, "ME", PASSWORD, &j).await.unwrap();
    assert_eq!(unverified::<OwnerDeviceCert>(&res.credential).unwrap().label, "laptop");
    let machine = r.log_in(JoinKind::JOIN_KIND_MACHINE, "box").await;
    assert_eq!(machine.answer.machine_name, "box");
    let machine = machine.dial().await;
    let (h, cfg) = control(&machine).await;
    let machine = MachineControlServiceClient::new(h, cfg);
    let status = ReportStatusRequest { name: "box".into(), ..Default::default() };
    machine.report_status(status.clone()).await.unwrap();
    assert_eq!(r.log_in(JoinKind::JOIN_KIND_MACHINE, " box ").await.answer.machine_name, "box-2");
    let (_, agent) = joiner(JoinKind::JOIN_KIND_AGENT, "");
    let res = log_in_to(&p, ACCOUNT, PASSWORD, &agent).await.unwrap();
    let (g, _) = t.verify_grant(&res.credential, SystemTime::now()).unwrap();
    assert!(allows(&g.machine_ids, "m_any") && allows(&g.project_ids, "p") && allows(&g.agents, "claude"), "{g:?}");
    assert_eq!((g.client_label.as_str(), g.version, g.grant_id.len()), ("agent", 1, 28));
    assert_eq!(g.task_visibility, TaskVisibility::TASK_VISIBILITY_OWN);
    assert_eq!(g.expires_at.seconds, NO_EXPIRY_UNIX);
    let (_, mut j) = joiner(JoinKind::JOIN_KIND_MACHINE, "");
    j.machine_public_key = j.public_key.clone();
    assert_eq!(
        says(p.log_in(log_in(ACCOUNT, PASSWORD, &j)).await),
        "invalid_argument: only a device brings a machine of its own"
    );

    // The device: signing, the account, the device list.
    let conn = phone.dial().await;
    let o = owner(&conn).await;
    let mk = spki(&SoftwareKey::generate());
    let cert = MachineCert {
        owner_id: owner_id.clone(),
        machine_id: aide_identity::machine_id(&mk),
        machine_public_key: mk,
        ..Default::default()
    };
    let signed = o.sign(to_sign(&cert)).await.unwrap().into_owned().signed;
    assert_eq!(t.verify_machine_cert(&signed[0]).unwrap().0, cert);
    let grant = Grant { owner_id: "o_other".into(), grant_id: "g".into(), ..Default::default() };
    assert_eq!(says(o.sign(to_sign(&grant)).await), "invalid_argument: that is for another owner");
    let root = RootCert { owner_id: owner_id.clone(), version: 9, ..Default::default() };
    let want = format!("invalid_argument: the server does not sign {}", message_type::<RootCert>());
    assert_eq!(says(o.sign(to_sign(&root)).await), want);
    let login = async || {
        let l = o.get_login(GetLoginRequest::default()).await.unwrap().into_owned();
        (l.account, l.convert, l.off)
    };
    assert_eq!(login().await, ("me".into(), false, false));
    let devices = async || {
        let l = o.list_devices(ListDevicesRequest::default()).await.unwrap().into_owned().devices;
        assert!(l.iter().all(|d| !d.legacy && d.platform == "linux" && d.logged_in_at.is_set()), "{l:?}");
        let mut l: Vec<_> = l.into_iter().map(|d| (d.label, d.key_id, d.online)).collect();
        l.sort();
        l
    };
    let kept = ("phone".to_string(), device_key_id(&phone.key), true);
    assert_eq!(devices().await, [("laptop".into(), device_key_id(&laptop), false), kept.clone()]);

    // A new password signs out the other device and the agent; the device
    // that changed it and the machines stay.
    let set_login = async |current: &str, new: &str, account: &str, off: bool| {
        let req = SetLoginRequest {
            current_password: current.into(),
            new_password: new.into(),
            account: account.into(),
            off,
            device_key: device_key_id(&phone.key),
            ..Default::default()
        };
        o.set_login(req).await.map(|r| r.into_owned()).map(|r| (r.account, r.signed_out))
    };
    let says_set = async |current, new, account| says(set_login(current, new, account, false).await);
    assert_eq!(says_set("wrong", NEW, "").await, "permission_denied: the current password is wrong");
    assert_eq!(says_set(PASSWORD, "short", "").await, "invalid_argument: the password needs at least 8 characters");
    assert_eq!(set_login(PASSWORD, NEW, "", false).await.unwrap(), ("me".into(), 2));
    assert_eq!(says(p.log_in(log_in(ACCOUNT, PASSWORD, &agent)).await), WRONG);
    log_in_to(&p, ACCOUNT, NEW, &agent).await.unwrap();
    machine.report_status(status).await.unwrap();
    // Renamed, the account is the new name.
    assert_eq!(set_login(NEW, "", " Owner ", false).await.unwrap(), ("owner".into(), 0));
    assert_eq!(
        says_set(NEW, "", "a/b").await,
        "invalid_argument: the account name is at most 64 characters, without spaces or slashes"
    );

    // Signing a device out from another removes its own machine too.
    let (tablet, mut j) = joiner(JoinKind::JOIN_KIND_DEVICE, "tablet");
    let (_, its_machine) = joiner(JoinKind::JOIN_KIND_MACHINE, "tablet");
    j.machine_public_key = its_machine.public_key.clone();
    assert_eq!(log_in_to(&p, "owner", NEW, &j).await.unwrap().machine_name, "tablet");
    let remove =
        async |id: String| says(o.remove_device(RemoveDeviceRequest { key_id: id, ..Default::default() }).await);
    assert_eq!(
        remove(device_key_id(&phone.key)).await,
        "invalid_argument: sign this device out from another of your devices"
    );
    assert_eq!(remove("nothing".into()).await, "not_found: no such device");
    assert_eq!(remove(device_key_id(&tablet)).await, "ok");
    assert_eq!(
        says(p.log_in(log_in("owner", NEW, &its_machine)).await),
        "failed_precondition: this machine was removed by its owner; erase it here (aided erase), then log it in again: it comes back under a new key"
    );
    assert_eq!(devices().await, [kept]);

    // Logging in turned off, and on again.
    set_login(NEW, "", "", true).await.unwrap();
    assert_eq!(login().await, ("owner".into(), false, true));
    assert_eq!(
        says(p.log_in(log_in("owner", NEW, &agent)).await),
        "failed_precondition: logging in is turned off for this account; turn it on from a device that is logged in"
    );
    set_login(NEW, "", "", false).await.unwrap();

    // The password set on the server's own computer (aide-relay password):
    // the devices and agents that logged in are signed out.
    let e = r.server.set_password("owner", "short").await.unwrap_err();
    assert_eq!(e, "the password needs at least 8 characters");
    assert_eq!(r.server.set_password("owner", "a reset password").await.unwrap(), 2);
    log_in_to(&p, "owner", "a reset password", &agent).await.unwrap();
    let a = Store::open(&r.dir.path().join("relay.db")).unwrap().account().unwrap().unwrap();
    assert_eq!((a.time, a.memory_kib, a.threads, a.salt.len(), a.hash.len()), (3, 65536, 4, 16, 32));
    r.stop().await;
}

/// At most 20 logins a minute from one address, and five wrong passwords
/// lock the account for every address.
#[tokio::test(flavor = "multi_thread")]
async fn too_many_logins() {
    let r = Relay::new().await;
    let phone = r.set_up().await;
    let conn = phone.dial().await;
    let o = owner(&conn).await;
    let nobody = LogInRequest { account: ACCOUNT.into(), password: PASSWORD.into(), ..Default::default() };
    let p = public_from(&r.url, "127.0.0.3");
    for _ in 0..20 {
        assert_eq!(says(p.log_in(nobody.clone()).await), "invalid_argument: say what logs in");
    }
    assert_eq!(says(p.log_in(nobody).await), "resource_exhausted: too many attempts; wait a minute");

    let (_, agent) = joiner(JoinKind::JOIN_KIND_AGENT, "");
    let p = public_from(&r.url, "127.0.0.2");
    for _ in 0..5 {
        assert_eq!(says(p.log_in(log_in(ACCOUNT, "guess", &agent)).await), WRONG);
    }
    let locked = "resource_exhausted: too many wrong passwords; try again in 1 minutes";
    let p = public_from(&r.url, "127.0.0.4");
    assert_eq!(says(p.log_in(log_in(ACCOUNT, PASSWORD, &agent)).await), locked);
    let off = SetLoginRequest { current_password: PASSWORD.into(), off: true, ..Default::default() };
    assert_eq!(says(o.set_login(off).await), locked);
}

/// An expired setup code is refused, the next one asked for is new, the old
/// one is refused still; a server set up has none, whatever the time
/// (`TestSetupCodeExpires`).
#[tokio::test(flavor = "multi_thread")]
async fn setup_code_expires() {
    let cfg = Config { setup_code_ttl: Duration::from_secs(3600), ..Default::default() };
    let r = Relay::with(tempfile::tempdir().unwrap(), cfg).await;
    let (stale, until) = r.server.setup_code_until().unwrap();
    let left = until.unwrap().duration_since(SystemTime::now()).unwrap();
    assert!(left > Duration::from_secs(3590) && left <= Duration::from_secs(3600), "{left:?}");
    let db = Connection::open(r.dir.path().join("relay.db")).unwrap();
    let expire = || db.execute("UPDATE meta SET value=? WHERE key='claim_code_until'", [b"1".as_slice()]).unwrap();
    let set_up = async |code: &str| {
        let (_, j) = joiner(JoinKind::JOIN_KIND_DEVICE, "x");
        let req = SetUpRequest {
            setup_code: code.into(),
            account: ACCOUNT.into(),
            password: PASSWORD.into(),
            joiner: j.into(),
            ..Default::default()
        };
        says(r.public().set_up(req).await)
    };
    expire();
    assert_eq!(
        set_up(&stale).await,
        "failed_precondition: the setup code expired: print a new one on the server with aide-relay setup-code"
    );
    let fresh = r.server.setup_code().unwrap();
    assert!(fresh != stale && !fresh.is_empty());
    assert_eq!(set_up(&stale).await, "permission_denied: wrong setup code");
    assert_eq!(set_up(&fresh.to_lowercase()).await, "ok");
    expire();
    assert_eq!(r.server.setup_code().unwrap(), "");
    assert_eq!(set_up(&fresh).await, "already_exists: this server is set up already: log in with its account");
}

/// A server that went from Go's relay to this one: the account, the server's
/// key and the owner's root chain, who is logged in, and what waits.
#[tokio::test(flavor = "multi_thread")]
async fn goes_on_with_go_s_database() {
    let dir = go_database(include_bytes!("golden/go-relay.db.gz"));
    let tables = |dir: &std::path::Path| {
        let db = Connection::open(dir.join("relay.db")).unwrap();
        let mut q = db.prepare("SELECT name || ': ' || COALESCE(sql, '') FROM sqlite_master ORDER BY name").unwrap();
        let all = q.query_map([], |r| r.get::<_, String>(0)).unwrap().map(Result::unwrap).collect::<Vec<_>>();
        (db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0)).unwrap(), all)
    };
    let new = tempfile::tempdir().unwrap();
    drop(Store::open(&new.path().join("relay.db")).unwrap());
    assert_eq!(tables(new.path()), tables(dir.path()), "the tables");
    // What waits in the inboxes came today.
    let db = Connection::open(dir.path().join("relay.db")).unwrap();
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_nanos() as i64;
    db.execute("UPDATE messages SET received_at = ?1, expires_at = ?1 + 86400000000000, state_at = ?1", [now]).unwrap();
    drop(db);

    let r = Relay::with(dir, Config::default()).await;
    let (_, j) = joiner(JoinKind::JOIN_KIND_AGENT, "after");
    assert_eq!(says(r.public().log_in(log_in("owner", PASSWORD, &j)).await), WRONG);
    let after = log_in_to(&r.public(), "Owner", NEW, &j).await.unwrap();
    let owner_id = after.owner_id.clone();
    let t = trust(&owner_id, &after.root_chain);

    let phone = go_peer("device", &r.url);
    let conn = phone.dial().await;
    let o = owner(&conn).await;
    let devices = o.list_devices(ListDevicesRequest::default()).await.unwrap().into_owned().devices;
    let devices: Vec<_> = devices.iter().map(|d| (d.key_id.clone(), d.label.as_str(), d.online)).collect();
    assert_eq!(devices, [(device_key_id(&phone.key), "phone", true)]);
    let cmd = AdminCommand { owner_id: owner_id.clone(), target_machine_id: "m_x".into(), ..Default::default() };
    let signed = o.sign(to_sign(&cmd)).await.unwrap().into_owned().signed;
    let server = &t.root().unwrap().root_keys[0];
    assert_eq!(server.platform, "server");
    let server = aide_identity::parse_public_key(&server.public_key).unwrap();
    assert_eq!(verify_with::<AdminCommand>(&signed[0], &server).unwrap(), cmd);
    let personas = o.list_personas(ListPersonasRequest::default()).await.unwrap().into_owned().personas;
    assert_eq!(personas.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["Left by the Go relay"]);
    let kept = o.get_bot_directions(GetBotDirectionsRequest::default()).await.unwrap().into_owned().bot_directions;
    t.verify_bot_directions(&kept.policy, &kept.device_cert).unwrap();

    // The machine: where its notices go, and its messages.
    let machine = go_peer("machine", &r.url);
    let conn = machine.dial().await;
    let (h, cfg) = control(&conn).await;
    let mut updates = MachineControlServiceClient::new(h.clone(), cfg.clone())
        .watch_updates(WatchUpdatesRequest::default())
        .await
        .unwrap();
    let targets = loop {
        let u = updates.message().await.unwrap().expect("an update").to_owned_message();
        if let Some(machine_update::Update::PushTargets(p)) = u.update {
            break p.targets;
        }
    };
    let reg = unverified::<PushRegistration>(&targets[0].registration).unwrap();
    assert_eq!((targets.len(), reg.token.as_str()), (1, "apns<tok>&1"));
    let mail = MessageServiceClient::new(h, cfg);
    let got = mail.fetch(FetchMessagesRequest { peek: true, ..Default::default() }).await.unwrap().into_owned();
    assert_eq!((got.messages.len(), got.messages[0].message_id.as_str()), (27, "msg_00000000000000000000000004"));

    // The agent: the owner's contacts, and how its messages ended.
    let agent = go_peer("client", &r.url);
    let conn = agent.dial().await;
    let (h, cfg) = control(&conn).await;
    let mail = MessageServiceClient::new(h, cfg);
    let contacts = mail.contacts(ContactsRequest::default()).await.unwrap().into_owned();
    let mut seen: Vec<_> = contacts.contacts.iter().map(|c| t.verify_contact(c).unwrap()).collect();
    seen.retain(|c| !c.takes_messages.is_empty());
    seen.sort_by(|a, b| a.inbox.cmp(&b.inbox));
    let seen: Vec<_> = seen.iter().map(|c| (c.inbox.clone(), c.name.as_str())).collect();
    assert_eq!(seen, [(agent.id(), "周报 bot"), (machine.id(), "")]);
    t.verify_boundary(&contacts.boundary.policy, &contacts.boundary.device_cert).unwrap();
    let ids = (1..5).map(|n| format!("msg_{n:026}")).collect();
    let states = mail.status(MessageStatusRequest { message_ids: ids, ..Default::default() }).await.unwrap();
    let states: Vec<_> = states.into_owned().states.into_iter().map(|s| s.state).collect();
    assert_eq!(states, ["handled", "refused", "handed", "waiting"]);
}

/// A server from before accounts, with a password login, as Go kept it: the
/// first login converts it (`TestAccountFromAnOldPasswordLogin`).
#[tokio::test(flavor = "multi_thread")]
async fn old_password_login_converts() {
    let dir = go_database(include_bytes!("golden/go-old-login.db.gz"));
    let st = Store::open(&dir.path().join("relay.db")).unwrap();
    let id = st.owner_id().unwrap();
    let client = unverified::<Grant>(&st.grants().unwrap()[0]).unwrap().client_id;
    let machine = st.machine_certs().unwrap()[0].0.clone();

    let r = Relay::with(dir, Config::default()).await;
    let p = r.public();
    let (_, j) = joiner(JoinKind::JOIN_KIND_DEVICE, "x");
    assert_eq!(says(p.log_in(log_in(ACCOUNT, "wrong password", &j)).await), WRONG);
    assert_eq!(says(p.log_in(log_in("you", PASSWORD, &j)).await), WRONG);
    let res = log_in_to(&p, "Me", PASSWORD, &j).await.unwrap();
    assert_eq!(res.owner_id, id);
    let t = trust(&id, &res.root_chain);
    let platforms: Vec<_> = t.root().unwrap().root_keys.into_iter().map(|k| k.platform).collect();
    assert_eq!((t.root_version(), platforms), (3, vec!["windows".into(), "server".into()]));
    log_in_to(&p, ACCOUNT, PASSWORD, &j).await.unwrap();

    assert!(st.old_password_login().unwrap().is_none(), "the old record stays");
    assert_eq!(st.account().unwrap().unwrap().account, ACCOUNT);
    // What the password key signed, signed again by the server's key.
    let server = device_key_id(&st.server_key().unwrap().unwrap());
    let grant = st.grant_for_client(&client).unwrap().unwrap();
    let (g, _) = t.verify_grant(&grant, SystemTime::now()).unwrap();
    assert!(g.version == 2 && grant.signer_key_id == server, "the agent's grant: {g:?}");
    let cert = st.machine_cert(&machine).unwrap().unwrap();
    assert_eq!(t.verify_machine_cert(&cert).unwrap().0.machine_id, machine);
    assert_eq!(cert.signer_key_id, server);
}
