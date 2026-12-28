//! What the Rust owner asks of a Go machine end to end, through the Go
//! relay (owner.go's features, restart_and_rooms.go, continue.go,
//! todos_and_commands.go): its repositories, custom agents, automations,
//! rooms (with the charter this device signs), the agents' todos, the
//! sessions lists, and where a session could go on, with Go's words for
//! what is refused.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use aide_owner::{Config, Device, Owner};
use aide_proto::aide::local::v1 as lv1;
use aide_proto::aide::machine::v1 as mv1;
use aide_proto::aide::session::v1 as sv1;
use buffa::MessageField;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

const ACCOUNT: &str = "owner";
const PASSWORD: &str = "correct horse battery";

fn helper() -> &'static Path {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| {
        let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let bin = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("aide-owner-goworld-features");
        let st = Command::new("go")
            .current_dir(&repo)
            .args(["build", "-o"])
            .arg(&bin)
            .arg("./rust/crates/aide-owner/tests/testdata/goworld")
            .status()
            .expect("go build");
        assert!(st.success(), "go build of goworld failed");
        bin
    })
}

/// The Go relay, its Go machines (testdata/goworld), and the home folder
/// they search for repositories.
struct GoWorld {
    child: Child,
    stdin: Option<ChildStdin>,
    out: BufReader<ChildStdout>,
    url: String,
    code: String,
    _home: tempfile::TempDir,
}

impl GoWorld {
    fn start() -> GoWorld {
        let home = tempfile::tempdir().unwrap();
        let repo = home.path().join("code").join("demo");
        std::fs::create_dir_all(&repo).unwrap();
        let st = Command::new("git").arg("init").arg("-q").arg(&repo).status().expect("git init");
        assert!(st.success());
        let mut child = Command::new(helper())
            .env("HOME", home.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("goworld");
        let stdin = child.stdin.take();
        let mut out = BufReader::new(child.stdout.take().unwrap());
        let mut line = String::new();
        out.read_line(&mut line).unwrap();
        let v: Value = serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: {line:?}"));
        GoWorld {
            child,
            stdin,
            out,
            url: v["url"].as_str().unwrap().into(),
            code: v["code"].as_str().unwrap().into(),
            _home: home,
        }
    }

    async fn ask(&mut self, c: Value) -> Value {
        tokio::task::block_in_place(|| {
            writeln!(self.stdin.as_mut().unwrap(), "{c}").unwrap();
            let mut line = String::new();
            self.out.read_line(&mut line).unwrap();
            serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: {line:?}"))
        })
    }

    /// A Go machine of the owner's, named name, online: its id.
    async fn machine(&mut self, name: &str) -> String {
        let got = self.ask(json!({"op": "machine", "account": ACCOUNT, "password": PASSWORD, "name": name})).await;
        assert_eq!(got["err"], "", "{got}");
        got["machineId"].as_str().unwrap().to_string()
    }
}

impl Drop for GoWorld {
    fn drop(&mut self) {
        drop(self.stdin.take());
        let _ = self.child.wait();
    }
}

/// Waits up to 20 s for f to hold.
async fn eventually<F, Fut>(what: &str, mut f: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    for _ in 0..400 {
        if f().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("not within 20 s: {what}");
}

/// Go's `err.Error()` of a Connect error.
fn text(e: &aide_owner::Error) -> String {
    match e.message.as_deref() {
        None | Some("") => e.code.as_str().to_string(),
        Some(m) => format!("{}: {m}", e.code.as_str()),
    }
}

fn reason(e: &aide_owner::Error) -> String {
    aide_peer::reason::of(e)
}

/// Whether the Rust owner lists machine id online (as the replica last
/// polled the relay's list) and it answers: its automations' time zone is
/// listed.
async fn listed_online(o: &Arc<Owner>, id: &str) -> bool {
    o.list_automations("").await.is_ok_and(|r| r.zones.iter().any(|z| z.machine_id == id))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn features_on_a_go_machine() {
    let mut w = GoWorld::start();
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = Config::new(dir.path());
    cfg.log = Arc::new(|_, _, _| {});
    let dev = Device::open(cfg).unwrap();
    let stop = CancellationToken::new();
    let run = {
        let (d, s) = (dev.clone(), stop.clone());
        tokio::spawn(async move { d.run(s).await })
    };
    let o = dev.owner();
    o.setup(&lv1::SetupRequest {
        relay_url: w.url.clone(),
        setup_code: w.code.clone(),
        account: ACCOUNT.into(),
        password: PASSWORD.into(),
        label: "rust pc".into(),
        platform: "linux".into(),
        ..Default::default()
    })
    .await
    .unwrap();

    // No machine yet: rooms have nowhere to be.
    let e = o.create_room(&lv1::CreateRoomRequest { name: "standup".into(), ..Default::default() }).await.unwrap_err();
    assert_eq!(
        (reason(&e).as_str(), text(&e).as_str()),
        ("no_room_host_online", "unavailable: no machine of yours is online to keep the room: start Aide on one")
    );
    let e = o
        .open_direct_room(&lv1::OpenDirectRoomRequest { client_id: "c_x".into(), ..Default::default() })
        .await
        .unwrap_err();
    assert_eq!(reason(&e), "no_host_online");

    let m1 = w.machine("m1").await;
    eventually("the owner lists m1 online", || {
        let (o, m1) = (o.clone(), m1.clone());
        async move { listed_online(&o, &m1).await }
    })
    .await;

    // Repositories under the machine's home folder, end to end.
    let repos = o.machine_repos(&m1).await.unwrap();
    assert!(repos.iter().any(|r| r.path.ends_with("code/demo")), "{repos:?}");

    // A machine nobody has: Go's words.
    let e = o
        .save_automation(&lv1::SaveAutomationRequest { machine_id: "nope".into(), ..Default::default() })
        .await
        .unwrap_err();
    assert_eq!(text(&e), "not_found: no machine \"nope\"");

    // Custom agents: saved, listed, removed; a bad one refused as the
    // machine refuses it.
    let agent = mv1::CustomAgent { name: "my-echo".into(), command: "/bin/echo".into(), ..Default::default() };
    o.save_machine_custom_agent(&m1, agent).await.unwrap();
    let names = |r: mv1::ListCustomAgentsResponse| r.agents.into_iter().map(|a| a.name).collect::<Vec<_>>();
    assert_eq!(names(o.machine_custom_agents(&m1).await.unwrap()), ["my-echo"]);
    o.remove_machine_custom_agent(&m1, "my-echo").await.unwrap();
    assert!(names(o.machine_custom_agents(&m1).await.unwrap()).is_empty());

    // Automations: none, with the machine's time zone; a save without one
    // refused in the machine's words.
    let autos = o.list_automations("").await.unwrap();
    assert!(autos.automations.is_empty() && autos.unreachable.is_empty(), "{autos:?}");
    assert_eq!(autos.zones.len(), 1);
    assert_eq!(autos.zones[0].machine_id, m1);
    let e = o
        .save_automation(&lv1::SaveAutomationRequest { machine_id: "m1".into(), ..Default::default() })
        .await
        .unwrap_err();
    assert_eq!(text(&e), "invalid_argument: no automation");

    // The sessions lists: nothing there, nobody unreachable.
    let dsh = o.list_dsh_sessions("").await.unwrap();
    assert!(dsh.sessions.is_empty() && dsh.unreachable.is_empty(), "{dsh:?}");
    let claude = o.list_claude_sessions(&m1).await.unwrap();
    assert!(claude.unreachable.is_empty(), "{claude:?}");
    let agy = o.list_antigravity_sessions(&m1).await.unwrap();
    assert!(agy.unreachable.is_empty(), "{agy:?}");
    assert!(o.list_exec_log("").await.unwrap().unreachable.is_empty());

    // Rooms: a room with a coding agent of m1, its charter signed here and
    // checked there; listed, seen, deleted.
    let e = o.create_room(&lv1::CreateRoomRequest { name: "standup".into(), ..Default::default() }).await.unwrap_err();
    assert_eq!(
        (reason(&e).as_str(), text(&e).as_str()),
        ("room_members_count", "invalid_argument: a room has 1 to 12 members")
    );
    let member = mv1::CreateRoomMember {
        bot_key: format!("m:{m1}/claude"),
        name: "claude".into(),
        project_id: "p_demo".into(),
        ..Default::default()
    };
    let room = o
        .create_room(&lv1::CreateRoomRequest { name: "standup".into(), members: vec![member], ..Default::default() })
        .await
        .unwrap();
    assert!(room.room_id.starts_with("room_") && room.host_machine_id == m1, "{room:?}");
    assert!(room.charter.is_set(), "a room with a coding agent has its charter");
    let rooms = o.list_rooms().await.unwrap();
    assert_eq!(rooms.rooms.iter().map(|r| r.room_id.as_str()).collect::<Vec<_>>(), [room.room_id.as_str()]);
    let rref = lv1::RoomRef { machine_id: m1.clone(), room_id: room.room_id.clone(), ..Default::default() };
    o.mark_room_seen(&rref).await.unwrap();
    let msgs = o
        .list_room_messages(&lv1::ListRoomMessagesRequest {
            machine_id: m1.clone(),
            room_id: room.room_id.clone(),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(msgs.room.room_id, room.room_id);
    assert!(o.list_room_waiting(&m1).await.unwrap().rooms.is_empty());
    o.delete_room(&rref).await.unwrap();
    assert!(o.list_rooms().await.unwrap().rooms.is_empty());

    // The agents' todos: added on m1, listed there and across the
    // machines, taken off.
    let e = o
        .upsert_agent_todo(&lv1::UpsertAgentTodoRequest {
            todo: MessageField::some(sv1::UpsertAgentTodoRequest { title: "x".into(), ..Default::default() }),
            ..Default::default()
        })
        .await
        .unwrap_err();
    assert_eq!(text(&e), "invalid_argument: machine_id is required");
    let todo = o
        .upsert_agent_todo(&lv1::UpsertAgentTodoRequest {
            machine_id: m1.clone(),
            todo: MessageField::some(sv1::UpsertAgentTodoRequest {
                title: "write the tests".into(),
                ..Default::default()
            }),
            ..Default::default()
        })
        .await
        .unwrap()
        .todo
        .as_option()
        .cloned()
        .unwrap();
    assert_eq!((todo.title.as_str(), todo.machine_id.as_str()), ("write the tests", m1.as_str()));
    let on_m1 =
        o.list_agent_todos(&lv1::ListAgentTodosRequest { machine_id: m1.clone(), ..Default::default() }).await.unwrap();
    assert_eq!(on_m1.todos.len(), 1);
    let all = o.list_agent_todos(&lv1::ListAgentTodosRequest::default()).await.unwrap();
    assert!(all.todos.len() == 1 && all.unreachable.is_empty(), "{all:?}");
    o.delete_agent_todo(&lv1::DeleteAgentTodoRequest {
        machine_id: m1.clone(),
        todo_id: todo.todo_id.clone(),
        ..Default::default()
    })
    .await
    .unwrap();
    assert!(o.list_agent_todos(&lv1::ListAgentTodosRequest::default()).await.unwrap().todos.is_empty());

    // Continue On: Go's refusals, then where a session m1 does not have
    // could go: m2 says why not, in the words m1 refused it with.
    let e = o.list_continue_targets("bad").await.unwrap_err();
    assert_eq!((reason(&e).as_str(), text(&e).as_str()), ("bad_session_id", "invalid_argument: bad session id"));
    let e = o.list_continue_targets("s_zzzz_01").await.unwrap_err();
    assert_eq!(
        (reason(&e).as_str(), text(&e).as_str()),
        ("session_no_machine", "not_found: no machine owns this session")
    );
    let m2 = w.machine("m2").await;
    eventually("the owner lists m2 online", || {
        let (o, m2) = (o.clone(), m2.clone());
        async move { listed_online(&o, &m2).await }
    })
    .await;
    let short = &m1.strip_prefix("m_").unwrap_or(&m1)[..8];
    let sid = format!("s_{short}_01jnotthere");
    let targets = o.list_continue_targets(&sid).await.unwrap();
    assert!(!targets.refused.is_empty() && !targets.refused_code.is_empty(), "{targets:?}");
    assert_eq!(targets.targets.len(), 1, "{targets:?}");
    let t = &targets.targets[0];
    assert!(t.machine_name == "m2" && !t.available && t.reason == targets.refused, "{targets:?}");
    let e = o.continue_session_on(&sid, "m1", false, &|_| {}).await.unwrap_err();
    assert_eq!(
        (reason(&e).as_str(), text(&e).as_str()),
        ("continue_same_machine", "invalid_argument: the session is on that machine already")
    );
    let e = o.continue_session_on(&sid, "nope", false, &|_| {}).await.unwrap_err();
    assert_eq!(text(&e), "not_found: no machine \"nope\"");

    // m2 gone: listed unreachable, offline, and its DSH sessions (none)
    // as last read.
    let got = w.ask(json!({"op": "stopMachine", "machineId": m2})).await;
    assert_eq!(got["err"], "", "{got}");
    eventually("the owner lists m2 offline", || {
        let o = o.clone();
        // Until the relay lists it offline, a call to it fails instead.
        async move { o.list_dsh_sessions("").await.is_ok_and(|r| r.unreachable.iter().any(|u| u.error == "offline")) }
    })
    .await;
    let dsh = o.list_dsh_sessions("").await.unwrap();
    assert_eq!((dsh.unreachable[0].machine_name.as_str(), dsh.unreachable[0].error.as_str()), ("m2", "offline"));

    stop.cancel();
    let _ = run.await;
    dev.close();
}
