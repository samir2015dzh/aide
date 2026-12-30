//! The owner's devices on a relay, with machines of the owner's: setting the
//! relay up and logging in, signing out and in, removed and back; what is
//! refused of the machines, agents, rooms and sessions, with Go's words (each
//! was compared with Go's); contacts and bot directions; and erasing
//! everything. Also Go's setup_test (a blocked relay fails before the
//! password goes anywhere). What the end-to-end tests show of these is
//! theirs (aide-e2e).

mod world;

use std::path::Path;
use std::sync::Arc;

use aide_identity::pb::{BotDirection, Persona};
use aide_identity::{SoftwareKey, Trust, client_id, marshal_public_key};
use aide_owner::{Config, Device, Error, Owner};
use aide_proto::aide::local::v1 as lv1;
use aide_proto::aide::machine::v1::CreateRoomMember;
use buffa::MessageField;
use connectrpc::ErrorCode;
use futures_util::future::BoxFuture;
use tokio_util::sync::CancellationToken;
use world::{ACCOUNT, PASSWORD, World, eventually};

/// The erased relay's word to a device of its owner's.
const ERASED: &str = "this relay no longer serves this device's owner (the owner erased everything)";

/// A device running, its data in dir.
struct Dev {
    dev: Arc<Device>,
    stop: CancellationToken,
    ran: tokio::task::JoinHandle<()>,
    dir: tempfile::TempDir,
}

fn open(dir: &Path) -> Arc<Device> {
    let mut cfg = Config::new(dir);
    cfg.log = Arc::new(|_, _, _| {});
    Device::open(cfg).unwrap()
}

impl Dev {
    fn start(dir: tempfile::TempDir) -> Dev {
        let dev = open(dir.path());
        let stop = CancellationToken::new();
        let (d, s) = (dev.clone(), stop.clone());
        Dev { dev, stop, ran: tokio::spawn(async move { d.run(s).await }), dir }
    }

    /// The device that sets w's relay up.
    async fn first(w: &World) -> Dev {
        let d = Dev::start(tempfile::tempdir().unwrap());
        d.dev.owner().setup(&setup_request(&w.url, &w.code)).await.unwrap();
        d.connected(true).await;
        d
    }

    async fn connected(&self, want: bool) {
        let o = self.dev.owner();
        let what = if want { "connected as the owner" } else { "not connected" };
        eventually(what, async || o.status().relay_connected == want).await;
    }

    async fn end(self) -> tempfile::TempDir {
        self.stop.cancel();
        let _ = self.ran.await;
        self.dev.close();
        self.dir
    }
}

fn setup_request(url: &str, code: &str) -> lv1::SetupRequest {
    lv1::SetupRequest {
        relay_url: url.into(),
        setup_code: code.into(),
        account: ACCOUNT.into(),
        password: PASSWORD.into(),
        label: "rust pc".into(),
        platform: "linux".into(),
        ..Default::default()
    }
}

fn log_in_request(url: &str, label: &str) -> lv1::LogInRequest {
    lv1::LogInRequest {
        relay_url: url.into(),
        account: ACCOUNT.into(),
        password: PASSWORD.into(),
        label: label.into(),
        ..Default::default()
    }
}

/// Why it was refused: Go's `err.Error()`, and the reason for the apps, if
/// it has one.
#[track_caller]
fn refused<T>(r: Result<T, Error>) -> String {
    let e = r.err().expect("refused");
    let text = format!("{}: {}", e.code.as_str(), e.message.as_deref().unwrap_or_default());
    match aide_peer::reason::of(&e) {
        r if r.is_empty() => text,
        r => format!("{text} ({r})"),
    }
}

/// The devices o lists, after a change (the local API has the replica
/// brought up to date so): label, platform and key.
async fn devices(o: &Arc<Owner>) -> Vec<(String, String, String)> {
    o.wrote(true, true, &[]).await;
    let ds = o.list_devices().await.unwrap();
    ds.iter().map(|d| (d.label.clone(), d.platform.clone(), d.key_id.clone())).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn devices_come_and_go() {
    let w = World::start().await;
    let r = Dev::start(tempfile::tempdir().unwrap());
    let o = r.dev.owner();
    // A wrong code: the relay's own words.
    let e = o.setup(&setup_request(&w.url, "WRONG-CODE")).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::PermissionDenied, "{e:?}");
    assert!(!o.initialized());

    // Set up: the relay's owner, admitted as the owner.
    let res = o.setup(&setup_request(&w.url, &w.code)).await.unwrap();
    assert!(res.owner_id.starts_with("o_"), "owner id {:?}", res.owner_id);
    r.connected(true).await;
    let st = o.status();
    assert!(st.initialized && !st.removed && !st.signed_out && !st.machine_only && st.state_limits.is_set());
    assert_eq!((&st.owner_id, &st.relay_url, st.account.as_str()), (&res.owner_id, &w.url, ACCOUNT));
    assert_eq!(o.get_login().await.unwrap().account, ACCOUNT);
    assert_eq!(
        refused(o.setup(&setup_request(&w.url, &w.code)).await),
        "already_exists: this device already belongs to an owner"
    );

    // A second device logs in and sees the first.
    let r2 = Dev::start(tempfile::tempdir().unwrap());
    let o2 = r2.dev.owner();
    o2.log_in(&log_in_request(&w.url, "laptop")).await.unwrap();
    r2.connected(true).await;
    let ds = devices(&o2).await;
    assert_eq!(ds.len(), 2, "{ds:?}");
    let first = ("rust pc".into(), "linux".into(), st.device_key_id.clone());
    assert!(ds.contains(&first), "{ds:?}");

    // A push registration, and a contact card for the CLI logged in through
    // this device, as the relay keeps them.
    let push = |key: usize| lv1::RegisterPushRequest {
        token: "abcd".into(),
        environment: "development".into(),
        notice_public_key: vec![7; key],
        ..Default::default()
    };
    o.register_push(&push(32)).await.unwrap();
    assert_eq!(refused(o.register_push(&push(1)).await), "invalid_argument: a notice key is 32 bytes (X25519)");
    let kept = aide_relay::store::Store::open(&w.dir.path().join("relay/relay.db")).unwrap();
    assert_eq!(kept.push_targets().unwrap().keys().collect::<Vec<_>>(), [&st.device_key_id]);
    let cli = marshal_public_key(&aide_identity::Signer::public(&SoftwareKey::generate()));
    let issued = o.issue_local_client(&cli, "  my \t cli ").await.unwrap();
    assert!(issued.grant.is_set() && issued.root_chain.is_set() && issued.owner_id == res.owner_id);
    r.dev.reconnect();
    eventually("the card", async || kept.cards().unwrap().contains_key(&client_id(&cli))).await;
    let card = kept.cards().unwrap().remove(&client_id(&cli)).unwrap();
    let trust = Trust::new(res.owner_id.clone());
    trust.accept_root_chain(&kept.root_chain(&res.owner_id).unwrap().unwrap()).unwrap();
    let (card, _) = trust.verify_card(&card.card, &card.device_cert.unwrap()).unwrap();
    assert_eq!((card.name.as_str(), card.kind.as_str()), ("my cli", "cli"));

    // Signed out: notifications stopped, not connected, until signed in.
    r.connected(true).await;
    r.dev.sign_out().await.unwrap();
    assert!(o.status().signed_out && o.status().initialized);
    r.connected(false).await;
    assert!(kept.push_targets().unwrap().is_empty(), "signing out stops the notifications");
    assert_eq!(
        refused(r.dev.leave().await),
        "failed_precondition: this device is still one of the owner's; remove it from another device first"
    );
    r.dev.sign_in(&Default::default()).await.unwrap();
    r.connected(true).await;

    // Removed from the second device: the relay refuses it, it says so, and
    // it may leave; then it can log in again, a new device.
    o2.remove_device(&st.device_key_id, false).await.unwrap();
    eventually("removed", async || o.status().removed).await;
    r.dev.leave().await.unwrap();
    let st = o.status();
    assert!(!st.initialized && !st.removed && st.owner_id.is_empty(), "{st:?}");
    let again = o.log_in(&log_in_request(&w.url, "rust pc again")).await.unwrap();
    assert_eq!(again.owner_id, res.owner_id);
    r.connected(true).await;
    let mut labels: Vec<_> = devices(&o2).await.into_iter().map(|d| d.0).collect();
    labels.sort();
    assert_eq!(labels, ["laptop", "rust pc again"]);

    // Stopped and opened again: the same owner, connected again.
    let r = Dev::start(r.end().await);
    assert_eq!(r.dev.owner().status().owner_id, res.owner_id);
    r.connected(true).await;
    r.end().await;
    r2.end().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn machines_agents_and_what_is_refused() {
    let w = World::start().await;
    let r = Dev::first(&w).await;
    let o = r.dev.owner();

    // No machine yet: rooms have nowhere to be.
    let standup = |members| lv1::CreateRoomRequest { name: "standup".into(), members, ..Default::default() };
    assert_eq!(
        refused(o.create_room(&standup(vec![])).await),
        "unavailable: no machine of yours is online to keep the room: start Aide on one (no_room_host_online)"
    );
    let direct = lv1::OpenDirectRoomRequest { client_id: "c_x".into(), ..Default::default() };
    assert!(refused(o.open_direct_room(&direct).await).ends_with(" (no_host_online)"));

    let build_box = w.machine("build-box", &["claude", "codex"]).await;
    let lab_pc = w.machine("lab-pc", &["claude"]).await;
    let (build, lab) = (build_box.id(), lab_pc.id());
    let zones = async || o.list_automations("").await.map_or(0, |r| r.zones.len());
    eventually("both machines answer", async || zones().await == 2).await;

    // Names, as a machine name goes.
    o.rename_machine(&build, "Build Box 2").await.unwrap();
    o.rename_machine("lab-pc", "lab").await.unwrap(); // by its name too
    let names = (build_box.machine.name(), lab_pc.machine.name());
    assert_eq!((names.0.as_str(), names.1.as_str()), ("build-box-2", "lab"));
    o.wrote(true, true, &[]).await;
    assert_eq!(refused(o.rename_machine("nope", "x").await), "not_found: no machine \"nope\"");
    assert_eq!(
        refused(o.rename_machine(&lab, "build-box-2").await),
        "already_exists: a machine named \"build-box-2\" already exists"
    );
    o.recheck_agents(&build, false, "").await.unwrap();

    // One folder, one project (工单 #297): a folder added for one agent,
    // then for another under another id, is one project for both, and
    // AddProject says which.
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().to_str().unwrap();
    let add = |id: &str, path: &str, agent: &str| lv1::AddProjectRequest {
        machine_id: build.clone(),
        project_id: id.into(),
        path: path.into(),
        agents: vec![agent.into()],
        ..Default::default()
    };
    assert_eq!(o.add_project(&add("acme", path, "claude")).await.unwrap(), "acme");
    assert_eq!(o.add_project(&add("acme-2", &format!("{path}/"), "codex")).await.unwrap(), "acme");
    o.wrote(true, false, std::slice::from_ref(&build)).await;
    let ps = o.list_projects("").await.unwrap();
    assert!(ps.unreachable.is_empty() && ps.projects.len() == 1, "{ps:?}");
    assert_eq!(ps.projects[0].agents, ["claude", "codex"]);

    // An agent's name, icon and kind.
    let agent = async |label: &str| {
        let key = marshal_public_key(&aide_identity::Signer::public(&SoftwareKey::generate()));
        let issued = o.issue_local_client(&key, label).await.unwrap();
        aide_identity::unverified::<aide_identity::pb::Grant>(&issued.grant).unwrap().grant_id
    };
    let grant = agent("my cli").await;
    o.wrote(true, true, &[]).await;
    assert_eq!(o.rename_client(&grant, " renamed \t cli ", Some("letter"), &[]).await.unwrap(), 2);
    for (name, icon, why) in [
        (" \t ", None, "a name is 1 to 64 bytes (name_length)"),
        ("x", Some("nope"), "unknown icon \"nope\""),
        ("x", Some("image"), "the icon \"image\" needs a picture (icon_needs_picture)"),
    ] {
        assert_eq!(refused(o.rename_client(&grant, name, icon, &[]).await), format!("invalid_argument: {why}"));
    }
    assert_eq!(o.set_client_category(&grant, "local", &build).await.unwrap(), 3);
    assert_eq!(o.set_client_category(&grant, "local", &build).await.unwrap(), 3, "unchanged: no new version");
    assert_eq!(
        refused(o.set_client_category(&grant, "robot", "").await),
        "invalid_argument: unknown kind \"robot\": personal, local or none"
    );
    assert_eq!(refused(o.update_client("g_nope", &Default::default()).await), "not_found: no agent with grant g_nope");
    let held = o.list_held_messages().await.unwrap();
    assert!(held.messages.is_empty() && held.unreachable.is_empty(), "{held:?}");

    // The devices: this one, signed out from no other.
    let me = devices(&o).await.remove(0).2;
    assert_eq!(
        refused(o.remove_device(&me, false).await),
        "invalid_argument: sign this device out from another of your devices"
    );
    assert_eq!(
        refused(o.remove_device("nope", true).await),
        "invalid_argument: that device has no machine of its own, where Her's data would be"
    );

    // Automations: a machine nobody has; a save without one, refused in the
    // machine's words.
    for (machine, why) in [("nope", "not_found: no machine \"nope\""), ("lab", "invalid_argument: no automation")] {
        let req = lv1::SaveAutomationRequest { machine_id: machine.into(), ..Default::default() };
        assert_eq!(refused(o.save_automation(&req).await), why);
    }

    // Rooms: one with a coding agent, its charter signed here and checked
    // there; seen, and nobody in it waits.
    assert_eq!(
        refused(o.create_room(&standup(vec![])).await),
        "invalid_argument: a room has 1 to 12 members (room_members_count)"
    );
    let member = CreateRoomMember {
        bot_key: format!("m:{build}/claude"),
        name: "claude".into(),
        project_id: "acme".into(),
        ..Default::default()
    };
    let room = o.create_room(&standup(vec![member])).await.unwrap();
    assert!(room.charter.is_set(), "a room with a coding agent has its charter");
    let host = room.host_machine_id.clone();
    let room = lv1::RoomRef { machine_id: host.clone(), room_id: room.room_id, ..Default::default() };
    o.mark_room_seen(&room).await.unwrap();
    assert!(o.list_room_waiting(&host).await.unwrap().rooms.is_empty());

    // The agents' todos: of a machine; taken off.
    let mut todo = lv1::UpsertAgentTodoRequest::default();
    todo.todo.get_or_insert_default().title = "write the tests".into();
    assert_eq!(refused(o.upsert_agent_todo(&todo).await), "invalid_argument: machine_id is required");
    todo.machine_id = build.clone();
    let todo_id = o.upsert_agent_todo(&todo).await.unwrap().todo.todo_id.clone();
    let delete = lv1::DeleteAgentTodoRequest { machine_id: build.clone(), todo_id, ..Default::default() };
    o.delete_agent_todo(&delete).await.unwrap();
    assert!(o.list_agent_todos(&Default::default()).await.unwrap().todos.is_empty());

    // Continue On, of a session the build box does not have: the lab says
    // why not, in the words the build box refused it with.
    assert_eq!(refused(o.list_continue_targets("bad").await), "invalid_argument: bad session id (bad_session_id)");
    assert_eq!(
        refused(o.list_continue_targets("s_zzzz_01").await),
        "not_found: no machine owns this session (session_no_machine)"
    );
    let session = format!("s_{}_01jnotthere", &build["m_".len()..][..8]);
    let to = o.list_continue_targets(&session).await.unwrap();
    assert!(!to.refused.is_empty() && !to.refused_code.is_empty() && to.targets.len() == 1, "{to:?}");
    let t = &to.targets[0];
    assert!(t.machine_name == "lab" && !t.available && t.reason == to.refused, "{to:?}");
    assert_eq!(
        refused(o.continue_session_on(&session, "build-box-2", false, &|_| {}).await),
        "invalid_argument: the session is on that machine already (continue_same_machine)"
    );
    assert_eq!(
        refused(o.continue_session_on(&session, "nope", false, &|_| {}).await),
        "not_found: no machine \"nope\""
    );

    // The lab goes offline: listed so, unreachable, told when it comes back.
    lab_pc.stop().await;
    let lab_now = async || o.list_machines().await.unwrap().into_iter().find(|m| m.machine_id == lab).unwrap();
    eventually("the lab offline", async || !lab_now().await.online).await;
    assert!(lab_now().await.last_seen.is_set());
    o.wrote(true, true, &[]).await; // the replica as the relay lists it now
    let offline = [("lab".to_string(), "offline".to_string())];
    let of = |l: Vec<lv1::Unreachable>| -> Vec<_> { l.into_iter().map(|u| (u.machine_name, u.error)).collect() };
    assert_eq!(of(o.list_projects("").await.unwrap().unreachable), offline);
    assert_eq!(of(o.list_dsh_sessions("").await.unwrap().unreachable), offline);
    let mut acks = o.revoke_client(&grant).await.unwrap();
    acks.sort_by_key(|a| a.ok);
    let acks: Vec<_> = acks.iter().map(|a| (a.machine_id.as_str(), a.ok, a.error.as_str())).collect();
    let later = "offline; it will apply the change when it reconnects";
    assert_eq!(acks, [(lab.as_str(), false, later), (build.as_str(), true, "")]);

    r.end().await;
    build_box.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn contacts_bot_directions_and_erasing_everything() {
    let w = World::start().await;
    let r = Dev::first(&w).await;
    let o = r.dev.owner();

    // Contacts, kept on the relay.
    let persona = Persona {
        name: "Reviewer".into(),
        machine_id: "m_x".into(),
        project_id: "p_x".into(),
        agent: "claude".into(),
        ..Default::default()
    };
    let save = lv1::SavePersonaRequest { persona: MessageField::some(persona), ..Default::default() };
    let persona_id = o.save_persona(&save).await.unwrap().persona.persona_id.clone();
    let talk = lv1::TalkToPersonaRequest { persona_id: "nobody".into(), text: "hi".into(), ..Default::default() };
    assert_eq!(refused(o.talk_to_persona(&talk).await), "not_found: no such contact");
    o.delete_persona(&lv1::DeletePersonaRequest { persona_id, ..Default::default() }).await.unwrap();
    assert!(o.list_personas().await.unwrap().personas.is_empty());

    // Bot directions: signed by this device, published, read back as the
    // relay holds them.
    let dir = |f: &str, t: &str| BotDirection { from_bot_key: f.into(), to_bot_key: t.into(), ..Default::default() };
    let keys =
        |d: &[BotDirection]| -> Vec<_> { d.iter().map(|d| format!("{}->{}", d.from_bot_key, d.to_bot_key)).collect() };
    let disable = vec![dir("m:m_b/codex", "m:m_a/claude"), dir(" c_x ", "m:m_a/claude"), dir("", "m:m_a/x")];
    let req = lv1::SetBotDirectionsRequest { disable, ..Default::default() };
    let set = o.set_bot_directions(&req).await.unwrap();
    assert_eq!(keys(&set.disabled), ["c:c_x->m:m_a/claude", "m:m_b/codex->m:m_a/claude"]);
    assert_eq!(keys(&o.get_bot_directions().await.unwrap().disabled), keys(&set.disabled));
    let req = lv1::SetBotDirectionsRequest { enable: vec![dir("c:c_x", "m:m_a/claude")], ..Default::default() };
    assert_eq!(keys(&o.set_bot_directions(&req).await.unwrap().disabled), ["m:m_b/codex->m:m_a/claude"]);
    assert!(o.list_bot_comms(&Default::default()).await.unwrap().entries.is_empty());

    // Everything erased, from this device; asked again meanwhile, refused.
    let erase_id = r.dev.erase_everything().await.unwrap();
    assert_eq!(erase_id.len(), 32, "{erase_id}");
    assert_eq!(
        refused(r.dev.erase_everything().await),
        "failed_precondition: this device is already erasing everything"
    );
    assert_eq!(refused(o.erase_status("not-this-one").await), "not_found: no erase in progress with this id");
    // The relay refuses this device now (calls made before the refusal is
    // known fail with the connection).
    eventually("the relay says it was erased", async || {
        o.get_login().await.is_err_and(|e| aide_owner::text(&e).contains(ERASED))
    })
    .await;

    // This device erases itself last, and opens empty, saying what was done:
    // the empty profile is the current one, on disk too.
    let id = r.dev.current();
    r.dev.finish_erase().await.unwrap();
    assert!(!r.dir.path().join("profiles").join(&id).exists(), "this device kept its profile");
    assert_ne!(r.dev.current(), id);
    let st = r.dev.owner().status();
    assert!(!st.initialized && st.owner_id.is_empty(), "{st:?}");
    assert!(st.erased.erase_id == erase_id && st.erased.pending.is_empty() && st.erased.by.is_empty(), "{st:?}");
    assert_eq!(std::fs::read_to_string(r.dir.path().join("current")).unwrap(), r.dev.current());
    assert_eq!(refused(r.dev.finish_erase().await), "failed_precondition: no erase in progress");
    r.end().await;
}

/// Machines that open and do not start.
struct Broken(aide_machine::Host);

impl aide_owner::MachineHost for Broken {
    fn open(&self, cfg: &aide_owner::MachineConfig) -> Result<Box<dyn aide_owner::MachineFiles>, Error> {
        self.0.open(cfg)
    }

    fn start(
        &self,
        _: &aide_owner::MachineConfig,
        _: CancellationToken,
    ) -> Result<(Arc<dyn aide_owner::LocalMachine>, BoxFuture<'static, aide_owner::MachineEnd>), Error> {
        Err(Error::new(ErrorCode::Unavailable, "it does not start"))
    }

    fn retire(&self, cfg: &aide_owner::MachineConfig) -> Result<(), Error> {
        self.0.retire(cfg)
    }
}

/// Logged in, with this device's own machine asked for, which then does not
/// start: the login stands, and the status shows no machine (工单 #239).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_login_stands_when_its_machine_does_not_start() {
    let w = World::start().await;
    let first = Dev::first(&w).await;
    let dir = tempfile::tempdir().unwrap();
    let said = Arc::new(std::sync::Mutex::new(String::new()));
    let mut cfg = Config::new(dir.path());
    let log = said.clone();
    cfg.log = Arc::new(move |_, msg, args| *log.lock().unwrap() += &format!("{msg} {args:?}\n"));
    cfg.machine = Some(Arc::new(Broken(Default::default())));
    let dev = Device::open(cfg).unwrap();
    let o = dev.owner();
    let req = lv1::LogInRequest { local_machine_name: "box".into(), ..log_in_request(&w.url, "pc") };
    let res = o.log_in(&req).await.expect("logged in, and told it did not");
    assert!(said.lock().unwrap().contains("it does not start"), "{}", said.lock().unwrap());
    let st = o.status();
    assert!(st.initialized && st.owner_id == res.owner_id && !st.local_machine_enabled, "{st:?}");
    dev.close();
    first.end().await;
}

/// Go's TestBlockedRelayFailsFirst: a network that blocks the relay (a
/// proxy answering 403, to every request or only to the WebSocket) fails
/// setting up and logging in before the password is sent anywhere, and
/// says so in the form the apps recognise.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn blocked_relay_fails_first() {
    for (name, passes, detail) in [
        ("everything blocked", "", "403 Forbidden"),
        ("WebSocket blocked", "/aide.relay.v1.RelayPublicService/GetInfo", "403"),
    ] {
        let ln = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let host = ln.local_addr().unwrap().to_string();
        let proxy = tokio::spawn(blocking_proxy(ln, passes));
        let dir = tempfile::tempdir().unwrap();
        let dev = open(dir.path());
        let o = dev.owner();
        let url = format!("http://{host}");
        let errs = [
            o.setup(&setup_request(&url, "ABCD")).await.unwrap_err(),
            o.log_in(&log_in_request(&url, "pc")).await.unwrap_err(),
        ];
        for e in errs {
            let msg = e.message.clone().unwrap_or_default();
            assert!(
                e.code == ErrorCode::Unavailable
                    && msg.starts_with(&format!("relay unreachable ({host}): "))
                    && msg.contains(detail),
                "{name}: got {e:?}, want relay unreachable ({host}): …{detail}"
            );
        }
        dev.close();
        proxy.abort();
    }
}

/// A proxy answering 403 with a page to everything but the path passes,
/// to which it answers an empty GetInfoResponse.
async fn blocking_proxy(ln: tokio::net::TcpListener, passes: &'static str) {
    use http_body_util::Full;
    use hyper::body::Bytes;
    loop {
        let Ok((conn, _)) = ln.accept().await else {
            return;
        };
        tokio::spawn(async move {
            let svc = hyper::service::service_fn(move |req: hyper::Request<hyper::body::Incoming>| async move {
                let res = if req.uri().path() == passes {
                    hyper::Response::builder().header("Content-Type", "application/proto").body(Full::new(Bytes::new()))
                } else {
                    hyper::Response::builder()
                        .status(403)
                        .header("Content-Type", "text/html")
                        .body(Full::new(Bytes::from_static(b"<html>Blocked by policy</html>")))
                };
                Ok::<_, std::convert::Infallible>(res.unwrap())
            });
            let _ = hyper::server::conn::http1::Builder::new()
                .serve_connection(hyper_util::rt::TokioIo::new(conn), svc)
                .with_upgrades()
                .await;
        });
    }
}
