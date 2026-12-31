//! DSH's own sessions, taken over and written to through the Aide plugin
//! in DSH Desktop (a stand-in here), the plugin's install and its going,
//! and Aide's sessions in DSH Desktop's sidebar.

use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use aide_identity::pb::{Grant, TaskVisibility};
use aide_proto::aide::inbox::v1 as iv1;
use aide_proto::aide::machine::v1::{
    self as mv1, DSHBridge, DSHBridgeInstallState as IS, DSHBridgeOffline as Off, DSHBridgeState as BS,
};
use aide_provider::Provider;
use aide_provider::acp::{self, NativeSessions as _};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _};

use super::*;
use crate::agysessions::TEST_ENV;
use crate::defaults::DSH_AGENT;
use crate::dshattach::{DshAttacher, dsh_attached_key};
use crate::dshbridge::{Bridge, bridge_dir, dial_bridge};
use crate::dshbridgeinstall::{self as inst, InstallRecord};
use crate::dshbridgeoffline::DESKTOP_STARTED;
use crate::dshinstall::{BRIDGE_DIAL, PROMPT_WAIT};
use crate::dshmail::{DSH_OUT_PER_HOUR, dsh_address, dsh_last_key};
use crate::dshtakeover::{DSH_FILES_KEPT, DshSent, MAX_DSH_MESSAGE, dsh_sent_key, prune_dsh_files};
use crate::projectname::AIDE_BRIDGE_PROJECT;
use crate::store::{SessionRow, put_session};

const HOUR: Duration = Duration::from_secs(3600);

/// `fakeBridge`: speaks the Aide bridge plugin's protocol (apps/dsh-bridge)
/// for a DSH home, as the plugin in DSH Desktop would.
#[derive(Default)]
pub(crate) struct Desk {
    pub(crate) live: HashMap<String, bool>,
    /// DSH's word for a live Agent ("running", "idle"); "" as an older DSH says.
    status: HashMap<String, String>,
    prompts: Vec<Value>,
    cancels: Vec<String>,
    /// Never answers a prompt.
    hang: bool,
    /// Takes what it is asked and answers nothing until it is let go.
    mute: bool,
    /// Answers a prompt with this error code.
    refuse: String,
    /// As the plugin's hello lists them; None: an older plugin.
    pub(crate) features: Option<Vec<String>>,
    attached: Vec<Value>,
    /// The code attach, archive and discard answer a session with.
    attach_err: HashMap<String, String>,
    archived: Vec<Value>,
    archive_err: HashMap<String, String>,
    pub(crate) discarded: Vec<String>,
    pub(crate) discard_err: HashMap<String, String>,
    /// What waits in every session.
    queue: Vec<Value>,
    changes: Vec<Value>,
}

pub(crate) struct FakeBridge {
    pub(crate) mu: Arc<StdMutex<Desk>>,
    listening: tokio::task::JoinHandle<()>,
}

impl Drop for FakeBridge {
    fn drop(&mut self) {
        self.listening.abort();
    }
}

fn strings(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

fn codes(v: &[(&str, &str)]) -> HashMap<String, String> {
    v.iter().map(|(k, c)| (k.to_string(), c.to_string())).collect()
}

/// `startFakeBridge`.
pub(crate) fn start_fake_bridge(home: &Path) -> FakeBridge {
    let dir = PathBuf::from(bridge_dir(&home.to_string_lossy()));
    std::fs::create_dir_all(&dir).unwrap();
    let at = dir.join("bridge.sock");
    let ln = aide_local::listen(&at).unwrap();
    // On Windows the file holds the pipe's name.
    let endpoint = if cfg!(windows) {
        std::fs::read_to_string(&at).unwrap().trim().to_string()
    } else {
        at.to_string_lossy().into_owned()
    };
    let rv = json!({"protocol": 1, "endpoint": endpoint, "token": "tok", "pid": 1, "version": "0.1.0"});
    std::fs::write(dir.join("bridge.json"), rv.to_string()).unwrap();
    let mu =
        Arc::new(StdMutex::new(Desk { features: Some(strings(&["options", "selections"])), ..Default::default() }));
    let desk = mu.clone();
    let listening = tokio::spawn(async move {
        while let Ok(c) = ln.accept().await {
            tokio::spawn(serve(desk.clone(), c));
        }
    });
    FakeBridge { mu, listening }
}

async fn serve(desk: Arc<StdMutex<Desk>>, c: aide_local::Conn) {
    let (r, mut w) = tokio::io::split(c);
    let mut lines = tokio::io::BufReader::new(r).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        while desk.lock().unwrap().mute {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let req: Value = serde_json::from_str(&line).unwrap();
        if req["method"] == "outbox" {
            let ms = req["params"]["waitMs"].as_u64().unwrap_or(0);
            tokio::time::sleep(Duration::from_millis(ms)).await;
        }
        let Some(mut body) = answer_to(&mut desk.lock().unwrap(), &req) else { continue };
        body["id"] = req["id"].clone();
        if w.write_all(format!("{body}\n").as_bytes()).await.is_err() || body["error"]["code"] == "unauthorized" {
            return;
        }
    }
}

/// What the plugin answers req (None: nothing).
fn answer_to(d: &mut Desk, req: &Value) -> Option<Value> {
    if req["token"] != "tok" {
        return Some(json!({"error": {"code": "unauthorized", "message": "wrong token"}}));
    }
    let p = req["params"].clone();
    let id = p["sessionId"].as_str().unwrap_or_default().to_string();
    let refused = |m: &HashMap<String, String>| m.get(&id).map(|c| json!({"error": {"code": c, "message": c}}));
    Some(match req["method"].as_str().unwrap() {
        "hello" => json!({"result": {"protocol": 1, "version": "0.1.0",
            "services": {"sessionController": true, "agents": true}, "features": d.features}}),
        "state" => json!({"result": {"live": d.live.get(&id).copied().unwrap_or(false),
            "status": d.status.get(&id).cloned().unwrap_or_default()}}),
        "options" => json!({"result": {
            "models": [{"provider": "deepseek", "providerName": "DeepSeek", "model": "v4", "modelName": "V4", "efforts": ["high"]}],
            "permissions": [{"id": "ask", "name": "Ask", "description": ""}, {"id": "auto", "name": "Auto", "description": "reviewed"}],
            "current": {"model": {"provider": "deepseek", "model": "v4"}, "permission": "ask"}}}),
        "prompt" if d.hang => return None,
        "prompt" if !d.refuse.is_empty() => {
            json!({"error": {"code": d.refuse, "message": "session/agent-busy"}})
        }
        "prompt" => {
            let mode = p["mode"].as_str().unwrap_or("queue").to_string();
            d.prompts.push(p);
            json!({"result": {"accepted": true, "mode": mode}})
        }
        "queue" => json!({"result": {"items": d.queue, "running": true}}),
        "queueChange" => {
            let Some(i) = d.queue.iter().position(|q| q["id"] == p["itemId"]) else {
                return Some(json!({"error": {"code": "not-found", "message": "session/queue-item-not-found"}}));
            };
            match p["action"].as_str().unwrap() {
                "edit" => d.queue[i]["text"] = p["text"].clone(),
                "send" => d.queue[i]["steering"] = true.into(),
                _ => _ = d.queue.remove(i),
            }
            d.changes.push(p);
            json!({"result": {"items": d.queue, "running": true}})
        }
        "attach" => refused(&d.attach_err).unwrap_or_else(|| {
            d.attached.push(p);
            json!({"result": {"workspaceId": format!("w_{id}"), "path": "/work", "title": "", "created": true, "added": true}})
        }),
        "outbox" => json!({"result": {"sends": []}}),
        "archive" => refused(&d.archive_err).unwrap_or_else(|| {
            let to = p["archived"].clone();
            d.archived.push(p);
            json!({"result": {"archived": to, "changed": true}})
        }),
        "discard" => refused(&d.discard_err).unwrap_or_else(|| {
            d.discarded.push(id.clone());
            json!({"result": {"discarded": true}})
        }),
        "cancel" => {
            let ok = d.live.get(&id).copied().unwrap_or(false);
            if ok {
                d.cancels.push(id);
            }
            json!({"result": {"cancelled": ok}})
        }
        m => panic!("the plugin was asked {m}"),
    })
}

impl FakeBridge {
    pub(crate) fn set(&self, f: impl FnOnce(&mut Desk)) {
        f(&mut self.mu.lock().unwrap());
    }

    fn prompts(&self) -> Vec<Value> {
        self.mu.lock().unwrap().prompts.clone()
    }

    fn features(&self, v: &[&str]) {
        self.set(|d| d.features = Some(strings(v)));
    }

    /// The plugin goes: DSH Desktop quit.
    async fn quit(&mut self) {
        self.listening.abort();
        let _ = (&mut self.listening).await;
    }
}

/// DSH's home of the machine n is home (`t.Setenv("DSH_HOME", home)`).
pub(crate) fn dsh_home_is(n: &Machine, home: &Path) {
    let env = vec![format!("DSH_HOME={}", home.display())];
    TEST_ENV.lock().unwrap().push((n.sessions.data_dir.clone(), env));
}

/// A harness whose DSH home is a folder of its own.
fn dsh_harness(extra: Vec<(&str, Arc<dyn Provider>)>) -> (Harness, PathBuf) {
    let h = harness_with(Limits::default_limits(), extra);
    let home = h._dir.path().join("dsh");
    std::fs::create_dir_all(&home).unwrap();
    dsh_home_is(&h.n, &home);
    (h, home)
}

fn session_dir(home: &Path, id: &str, cwd: &str) -> PathBuf {
    let key = cwd.replace(['/', '\\', ':'], "-");
    home.join("sessions").join(format!("--{}--", key.trim_matches('-'))).join(id)
}

fn json_lines(v: &[Value]) -> String {
    v.iter().map(|l| format!("{l}\n")).collect()
}

/// `writeDSHSession`: an uncompressed DSH session log with n turns of two
/// events each (seq 0 to 2n-1).
fn write_dsh_session(home: &Path, id: &str, cwd: &str, turns: u64) {
    let dir = session_dir(home, id, cwd);
    std::fs::create_dir_all(&dir).unwrap();
    let mut lines = vec![json!({"type": "session", "version": 4, "id": id, "createdAt": 1, "cwd": cwd,
        "isSeeded": false, "delegationDepth": 0})];
    for i in 0..turns {
        lines.push(json!({"type": "turn/start", "seq": 2 * i, "time": 2, "data": {"turn": i + 1}}));
        lines.push(json!({"type": "turn/end", "seq": 2 * i + 1, "time": 3,
            "data": {"turn": i + 1, "reason": {"kind": "completed"}}}));
    }
    std::fs::write(dir.join("session.v4.jsonl"), json_lines(&lines)).unwrap();
}

/// `appendDSHPrompts`: adds a turn per prompt ({request id, text}) to a
/// session's log, as DSH logs them: the request id as the source's rpcId
/// ("" for one typed in DSH).
fn append_dsh_prompts(home: &Path, id: &str, cwd: &str, prompts: &[(&str, &str)]) {
    use std::io::Write as _;
    let f = session_dir(home, id, cwd).join("session.v4.jsonl");
    let mut f = std::fs::OpenOptions::new().append(true).open(f).unwrap();
    for (i, (rpc, text)) in prompts.iter().enumerate() {
        let seq = 100 + 3 * i;
        let mut src = json!({"kind": "user"});
        if !rpc.is_empty() {
            src["rpcId"] = (*rpc).into();
        }
        let lines = [
            json!({"type": "turn/start", "seq": seq, "time": 10, "data": {"turn": seq}}),
            json!({"type": "user/message", "seq": seq + 1, "time": 10, "surfaceOp": "append", "data": {
                "id": format!("m{seq}"), "role": "user", "content": [{"type": "text", "text": text}], "source": src}}),
            json!({"type": "turn/end", "seq": seq + 2, "time": 10,
                "data": {"turn": seq, "reason": {"kind": "completed"}}}),
        ];
        f.write_all(json_lines(&lines).as_bytes()).unwrap();
    }
}

fn refused<T: std::fmt::Debug>(r: Result<T>, code: ErrorCode, says: &str) {
    let e = r.expect_err(&format!("not refused ({code:?} {says:?})"));
    assert!(e.code == code && format!("{e}").contains(says), "{e:?}, want {code:?} {says:?}");
}

fn takeover(h: &Harness, id: &str, on: bool) -> Result<mv1::SetDSHTakeoverResponse> {
    h.n.set_dsh_takeover(&mv1::SetDSHTakeoverRequest { session_id: id.into(), on, ..Default::default() })
}

/// A message to the session "owners".
fn dsh_msg(text: &str, request_id: &str) -> mv1::SendDSHMessageRequest {
    mv1::SendDSHMessageRequest {
        session_id: "owners".into(),
        text: text.into(),
        request_id: request_id.into(),
        ..Default::default()
    }
}

async fn owner_sends(h: &Harness, text: &str, request_id: &str) -> Result<mv1::SendDSHMessageResponse> {
    h.n.send_dsh_message(&dsh_msg(text, request_id), &Principal::owner()).await
}

async fn stop_turn(h: &Harness) -> bool {
    let req = mv1::InterruptDSHSessionRequest { session_id: "owners".into(), ..Default::default() };
    h.n.interrupt_dsh_session(&req).await.unwrap().interrupted
}

/// TestDSHTakeover: taking over a DSH session: off until the owner turns it
/// on; then the message goes to the bridge in queue mode under an aide-
/// request id; every way it can't go says so, with nothing sent.
#[tokio::test]
async fn takeover_of_a_dsh_session() {
    let (h, home) = dsh_harness(vec![]);
    write_dsh_session(&home, "owners", "/home/alex/app", 1);

    // Off by default, for each session, and in the list.
    refused(owner_sends(&h, "hi", "").await, ErrorCode::FailedPrecondition, "turn on takeover");
    let list = h.n.dsh_sessions_owner().await.unwrap();
    assert!(!list.sessions[0].takeover, "{list:?}");
    assert_eq!(list.bridge.state, BS::DSH_BRIDGE_STATE_NOT_INSTALLED, "bridge before it ran");
    assert!(takeover(&h, "owners", true).unwrap().session.takeover);
    refused(takeover(&h, "nope", true), ErrorCode::NotFound, "");

    // No bridge yet: what to do.
    refused(owner_sends(&h, "hi", "").await, ErrorCode::FailedPrecondition, "install it");

    let mut b = start_fake_bridge(&home);
    let l = h.n.dsh_sessions_owner().await.unwrap();
    assert!(
        l.bridge.state == BS::DSH_BRIDGE_STATE_RUNNING && l.bridge.version == "0.1.0" && l.sessions[0].takeover,
        "listed with the bridge: {l:?}"
    );
    let r = owner_sends(&h, "继续", "").await.unwrap();
    assert!(r.request_id.starts_with("aide-"), "{r:?}");
    let got = b.prompts();
    assert!(
        got.len() == 1
            && got[0]["text"] == "继续"
            && got[0]["requestId"] == r.request_id
            && got[0]["sessionId"] == "owners"
            && got[0]["model"].is_null(),
        "the bridge got {got:?}"
    );
    // A retry names the same message.
    assert_eq!(owner_sends(&h, "继续", &r.request_id).await.unwrap().request_id, r.request_id);
    for bad in ["other-1", "aide-UPPER", &format!("aide-{}", "a".repeat(65))] {
        refused(owner_sends(&h, "x", bad).await, ErrorCode::InvalidArgument, "");
    }
    refused(owner_sends(&h, "  ", "").await, ErrorCode::InvalidArgument, "");
    refused(owner_sends(&h, &"x".repeat((100 << 10) + 1), "").await, ErrorCode::InvalidArgument, "");

    // DSH's refusal, and a DSH that never takes it: said, not left pending.
    b.set(|d| d.refuse = "busy".into());
    refused(owner_sends(&h, "x", "").await, ErrorCode::FailedPrecondition, "not taking messages");
    b.set(|d| (d.refuse, d.hang) = (String::new(), true));
    PROMPT_WAIT.set(Some(Duration::from_millis(300)));
    let t0 = Instant::now();
    refused(owner_sends(&h, "x", "").await, ErrorCode::DeadlineExceeded, "not sent twice");
    assert!(t0.elapsed() < Duration::from_secs(15), "waited {:?}", t0.elapsed());
    PROMPT_WAIT.set(None);
    b.set(|d| d.hang = false);

    // Interrupt: only a turn running in DSH Desktop.
    assert!(!stop_turn(&h).await, "a session DSH Desktop doesn't run");
    let desk = b.mu.clone();
    let cancels = || desk.lock().unwrap().cancels.len();
    b.set(|d| _ = d.live.insert("owners".into(), true));
    assert!(stop_turn(&h).await && cancels() == 1);
    // Its turn already ended (stopped in DSH, 工单 #171): not stopped again, and said so.
    b.set(|d| _ = d.status.insert("owners".into(), "idle".into()));
    assert!(!stop_turn(&h).await && cancels() == 1, "a turn that ended");
    b.set(|d| _ = d.status.insert("owners".into(), "running".into()));
    assert!(stop_turn(&h).await && cancels() == 2, "a running turn");

    // Off again: refused, the bridge untouched.
    takeover(&h, "owners", false).unwrap();
    let before = b.prompts().len();
    refused(owner_sends(&h, "x", "").await, ErrorCode::FailedPrecondition, "");
    assert_eq!(b.prompts().len(), before);

    // The bridge closed (DSH Desktop quit): not running.
    b.quit().await;
    let l = h.n.dsh_sessions_owner().await.unwrap();
    assert_eq!(l.bridge.state, BS::DSH_BRIDGE_STATE_NOT_RUNNING, "after the bridge went: {:?}", l.bridge);
}

fn queued(id: &str, request_id: &str, text: &str, parts: &[&str]) -> Value {
    json!({"id": id, "requestId": request_id, "text": text, "parts": parts, "steering": false})
}

/// A message steered into the turn that runs, and what waits: listed as it
/// was written, changed, sent now, taken back; a plugin that can't is said.
#[tokio::test]
async fn steering_and_the_queue_of_a_taken_over_session() {
    let (h, home) = dsh_harness(vec![]);
    write_dsh_session(&home, "owners", "/home/alex/app", 1);
    takeover(&h, "owners", true).unwrap();
    let b = start_fake_bridge(&home);
    let ask = mv1::DSHSessionQueueRequest { session_id: "owners".into(), ..Default::default() };
    let steer = |text: &str| mv1::SendDSHMessageRequest { steer: true, ..dsh_msg(text, "") };
    let owner = Principal::owner();

    // An older plugin: it waits, and the answer says so; its queue is not shown.
    assert!(!h.n.dsh_sessions_owner().await.unwrap().bridge.queue);
    assert!(!h.n.send_dsh_message(&steer("a"), &owner).await.unwrap().steered);
    assert!(b.prompts()[0]["mode"].is_null(), "{:?}", b.prompts());
    let e = h.n.dsh_session_queue(&ask).await.unwrap_err();
    assert!(aide_peer::reason::of(&e) == "dsh_queue_unsupported" && e.code == ErrorCode::FailedPrecondition, "{e:?}");

    b.features(&["options", "selections", "queue"]);
    assert!(h.n.dsh_sessions_owner().await.unwrap().bridge.queue);
    assert!(h.n.send_dsh_message(&steer("b"), &owner).await.unwrap().steered);
    assert!(!owner_sends(&h, "c", "").await.unwrap().steered);
    assert!(b.prompts()[1]["mode"] == "steer" && b.prompts()[2]["mode"].is_null(), "{:?}", b.prompts());

    let mine = owner_sends(&h, "mine", "").await.unwrap().request_id;
    let bots = "aide-bots";
    let rec = DshSent { from: "c_bot".into(), name: "Bot".into(), ..Default::default() };
    h.n.st.set(&dsh_sent_key(bots), &serde_json::to_vec(&rec).unwrap()).unwrap();
    let list = format!("{}\n- /tmp/a.png (image/png, 3 bytes, shown as an image)", aide_provider::ATTACHED_LIST);
    let mut long = queued("m6", "", "long", &[]);
    long["cut"] = true.into();
    b.set(|d| {
        d.queue = vec![
            queued("m1", &mine, "mine", &[]),
            queued("m2", bots, "[Aide] A message from the agent Bot (c_bot), through the owner's Aide.\n\nhi", &[]),
            queued("m3", "", "typed in DSH", &[]),
            queued("m4", &mine, &format!("look\n\n{list}"), &["image"]),
            queued("m5", "", "", &["image"]),
            long,
        ]
    });
    let q = h.n.dsh_session_queue(&ask).await.unwrap();
    let shown: Vec<_> = q.items.iter().map(|i| (i.text.as_str(), i.from.as_str(), i.editable)).collect();
    assert!(q.running && q.items[1].from_name == "Bot" && q.items[0].request_id == mine, "{q:?}");
    assert_eq!(shown[..3], [("mine", "owner", true), ("hi", "c_bot", false), ("typed in DSH", "", true)]);
    assert!(q.items[3].attachments.len() == 1 && !q.items[3].editable && !q.items[3].text.contains("[image]"), "{q:?}");
    assert_eq!(shown[4..], [("[image]", "", false), ("long", "", false)]);

    use mv1::DSHQueueAction as Act;
    let change = async |id: &str, action: Act, text: &str| {
        let req = mv1::UpdateDSHQueueRequest {
            session_id: "owners".into(),
            item_id: id.into(),
            action: action.into(),
            text: text.into(),
            ..Default::default()
        };
        h.n.update_dsh_queue(&req).await
    };
    let q = change("m1", Act::DSH_QUEUE_ACTION_EDIT, "mine, better").await.unwrap();
    assert_eq!(q.items[0].text, "mine, better");
    let q = change("m2", Act::DSH_QUEUE_ACTION_SEND_NOW, "").await.unwrap();
    assert!(q.items[1].steering && !q.items[0].steering, "{q:?}");
    assert_eq!(change("m2", Act::DSH_QUEUE_ACTION_REMOVE, "").await.unwrap().items.len(), 5);
    let e = change("m2", Act::DSH_QUEUE_ACTION_REMOVE, "").await.unwrap_err();
    assert!(aide_peer::reason::of(&e) == "dsh_queue_item_gone" && e.code == ErrorCode::NotFound, "{e:?}");
    // What would lose its files, or is another's; nothing written, or nothing asked.
    refused(change("m4", Act::DSH_QUEUE_ACTION_EDIT, "x").await, ErrorCode::FailedPrecondition, "with files");
    refused(change("m1", Act::DSH_QUEUE_ACTION_EDIT, " ").await, ErrorCode::InvalidArgument, "empty");
    refused(change("m1", Act::DSH_QUEUE_ACTION_UNSPECIFIED, "").await, ErrorCode::InvalidArgument, "");
    let sent: Vec<_> = b.mu.lock().unwrap().changes.iter().map(|c| c["action"].clone()).collect();
    assert_eq!(sent, ["edit", "send", "remove"]);

    let bot = Principal::client("c_bot", Grant::default());
    refused(h.n.rpc_dsh_session_queue(bot.clone(), ask.clone()).await, ErrorCode::PermissionDenied, "");
    refused(h.n.rpc_update_dsh_queue(bot, Default::default()).await, ErrorCode::PermissionDenied, "");
    takeover(&h, "owners", false).unwrap();
    refused(h.n.dsh_session_queue(&ask).await, ErrorCode::FailedPrecondition, "turn on takeover");
}

/// TestDSHTakeoverNotOfAideSessions: a session Aide started is not taken
/// over: it takes messages as any of Aide's sessions do.
#[tokio::test]
async fn takeover_not_of_aide_sessions() {
    let (h, home) = dsh_harness(vec![]);
    let id = h.start("hello").await;
    let r = h.wait(&id, IDLE).await.provider_session_ref;
    write_dsh_session(&home, &r, "/somewhere", 1);
    refused(takeover(&h, &r, true), ErrorCode::FailedPrecondition, "");
}

/// TestDSHTakeoverOwnerOnly: only the owner takes over.
#[tokio::test]
async fn takeover_owner_only() {
    let h = harness(Limits::default_limits());
    let bot = Principal::client("c_bot", Grant::default());
    let on = mv1::SetDSHTakeoverRequest { session_id: "x".into(), on: true, ..Default::default() };
    refused(h.n.rpc_set_dsh_takeover(bot.clone(), on).await, ErrorCode::PermissionDenied, "");
    refused(h.n.rpc_send_dsh_message(bot.clone(), dsh_msg("x", "")).await, ErrorCode::PermissionDenied, "");
    let stop = mv1::InterruptDSHSessionRequest { session_id: "x".into(), ..Default::default() };
    refused(h.n.rpc_interrupt_dsh_session(bot, stop).await, ErrorCode::PermissionDenied, "");
}

/// An agent of the owner's that sees sessions as vis says.
fn agent(id: &str, label: &str, vis: TaskVisibility, projects: &[&str]) -> Principal {
    Principal::client(
        id,
        Grant {
            grant_id: format!("g_{id}"),
            client_id: id.into(),
            client_label: label.into(),
            task_visibility: vis.into(),
            machine_ids: strings(&["*"]),
            project_ids: strings(projects),
            agents: strings(&["*"]),
            ..Default::default()
        },
    )
}

const ALL: TaskVisibility = TaskVisibility::TASK_VISIBILITY_ALL;
const OWN: TaskVisibility = TaskVisibility::TASK_VISIBILITY_OWN;

/// TestDSHTakeoverByAgentAndSelections: an agent sends to a DSH session
/// only one it may read that the owner took over; its message is recorded
/// as its own, and read back so. A message may set the session's model and
/// permission preset first (the bridge's options say which), and an older
/// plugin that can't is refused before anything goes.
#[tokio::test]
async fn takeover_by_agent_and_selections() {
    let (h, home) = dsh_harness(vec![]);
    write_dsh_session(&home, "owners", "/home/alex/app", 1);
    let b = start_fake_bridge(&home);
    let muse = agent("c_muse", "Muse", ALL, &["*"]);
    let send = async |req: mv1::SendDSHMessageRequest| h.n.rpc_machine_send_dsh_message(muse.clone(), req).await;

    // Not taken over: read only, for the agent too.
    refused(send(dsh_msg("hi", "")).await, ErrorCode::FailedPrecondition, "has not taken over");
    takeover(&h, "owners", true).unwrap();
    // An agent that sees only its own sessions sees no DSH session.
    let own = agent("c_muse", "Muse", OWN, &["*"]);
    refused(h.n.rpc_machine_send_dsh_message(own, dsh_msg("hi", "")).await, ErrorCode::NotFound, "");

    // Its options, then an agent message that sets the model (permission override is owner-only).
    let which = mv1::DSHSessionOptionsRequest { session_id: "owners".into(), ..Default::default() };
    let o = h.n.rpc_machine_dsh_session_options(muse.clone(), which.clone()).await.unwrap();
    assert!(
        o.models.len() == 1
            && o.models[0].model == "v4"
            && o.permissions.len() == 2
            && o.current_permission == "ask"
            && o.current_model.model == "v4",
        "options: {o:?}"
    );
    let escalate = mv1::SendDSHMessageRequest { permission: "auto".into(), ..dsh_msg("escalate", "") };
    refused(send(escalate).await, ErrorCode::PermissionDenied, "");
    let model =
        mv1::DSHModel { provider: "deepseek".into(), model: "v4".into(), effort: "high".into(), ..Default::default() };
    let r =
        send(mv1::SendDSHMessageRequest { model: MessageField::some(model), ..dsh_msg("接着做", "") }).await.unwrap();
    let got = b.prompts().pop().unwrap();
    assert!(
        got["requestId"] == r.request_id
            && got["model"] == json!({"provider": "deepseek", "model": "v4", "effort": "high"}),
        "the bridge got {got}"
    );
    // Half a model: refused here.
    let half = mv1::DSHModel { model: "v4".into(), ..Default::default() };
    refused(
        send(mv1::SendDSHMessageRequest { model: MessageField::some(half), ..dsh_msg("x", "") }).await,
        ErrorCode::InvalidArgument,
        "",
    );
    // Another agent can't reuse its request id.
    let other = agent("c_other", "", ALL, &["*"]);
    refused(h.n.rpc_machine_send_dsh_message(other, dsh_msg("x", &r.request_id)).await, ErrorCode::InvalidArgument, "");

    // DSH writes the messages with their request ids: the agent's reads as
    // its own, the owner's as the owner's. The owner may also change the
    // permission preset.
    let auto = |text| mv1::SendDSHMessageRequest { permission: "auto".into(), ..dsh_msg(text, "") };
    let owner = h.n.rpc_send_dsh_message(Principal::owner(), auto("我也说一句")).await.unwrap();
    assert_eq!(b.prompts().pop().unwrap()["permission"], "auto");
    append_dsh_prompts(
        &home,
        "owners",
        "/home/alex/app",
        &[(&r.request_id, "接着做"), (&owner.request_id, "我也说一句"), ("", "在 DSH 里打的")],
    );
    let who: Vec<String> = read_all(&h).iter().map(|u| format!("{} ← {}/{}", u.text, u.from, u.from_name)).collect();
    assert_eq!(who, ["接着做 ← c_muse/Muse", "我也说一句 ← owner/", "在 DSH 里打的 ← /"]);

    // An older plugin: options and selections refused, nothing sent; a plain message still goes.
    b.set(|d| d.features = None);
    let before = b.prompts().len();
    refused(h.n.rpc_send_dsh_message(Principal::owner(), auto("x")).await, ErrorCode::FailedPrecondition, "older");
    assert_eq!(b.prompts().len(), before);
    refused(h.n.rpc_machine_dsh_session_options(muse.clone(), which).await, ErrorCode::FailedPrecondition, "");
    send(dsh_msg("plain", "")).await.unwrap();
}

/// The user's messages of the session "owners".
fn read_all(h: &Harness) -> Vec<aide_proto::aide::session::v1::UserMessage> {
    let req = mv1::ReadDSHSessionRequest { session_id: "owners".into(), limit: 100, ..Default::default() };
    let evs = h.n.read_dsh_session(&req, None).unwrap().events;
    evs.into_iter()
        .filter_map(|e| match e.kind {
            Some(Kind::UserMessage(u)) => Some(*u),
            _ => None,
        })
        .collect()
}

fn file(name: &str, media_type: &str, data: &[u8]) -> Attachment {
    Attachment { name: name.into(), media_type: media_type.into(), data: data.into(), ..Default::default() }
}

fn files_in(dir: &Path) -> usize {
    let Ok(rd) = std::fs::read_dir(dir) else { return 0 };
    rd.flatten().map(|e| if e.path().is_dir() { files_in(&e.path()) } else { 1 }).sum()
}

/// TestDSHTakeoverAttachments: files with a message to a taken-over session
/// (工单 #315): saved on this machine and listed by path after the words,
/// the pictures handed to the plugin for the model to see; a retry is the
/// same message. What does not go leaves nothing, and an older plugin is
/// refused whole, before the words go.
#[tokio::test]
async fn takeover_attachments() {
    use aide_provider::{ATTACHED_LIST, attached_files};
    let (h, home) = dsh_harness(vec![]);
    write_dsh_session(&home, "owners", "/home/alex/app", 1);
    let b = start_fake_bridge(&home);
    takeover(&h, "owners", true).unwrap();
    let files = [
        file("截图 1.png", "image/png", &png()),
        file("notes.txt", "", b"two"),
        file("fake.png", "image/png", b"no picture"),
    ];
    let send = async |text: &str, id: &str, atts: &[Attachment]| {
        let req = mv1::SendDSHMessageRequest { attachments: atts.to_vec(), ..dsh_msg(text, id) };
        h.n.send_dsh_message(&req, &Principal::owner()).await
    };
    let root = h.n.cfg.data_dir.join("dsh-attachments");
    let saved = || files_in(&root);

    // The plugin of before: said, with the reason the apps know, and not even the words go.
    assert!(!h.n.dsh_sessions_owner().await.unwrap().bridge.attachments, "an older plugin said to take files");
    let e = send("看看", "", &files).await.unwrap_err();
    assert!(
        aide_peer::reason::of(&e) == "dsh_attachments_unsupported" && e.code == ErrorCode::FailedPrecondition,
        "{e:?}"
    );
    assert!(b.prompts().is_empty() && saved() == 0, "it got {:?}; {} files left", b.prompts(), saved());
    b.features(&["options", "selections", "from", "images"]);
    assert!(h.n.dsh_sessions_owner().await.unwrap().bridge.attachments, "the list does not say it takes files");

    let res = send("看看", "", &files).await.unwrap();
    let got = b.prompts().remove(0);
    let text = got["text"].as_str().unwrap().to_string();
    let infos = attached_files(&text);
    assert!(
        infos.len() == 3
            && text.starts_with(&format!("看看\n\n{ATTACHED_LIST}"))
            && infos[0].name == "截图 1.png"
            && infos.iter().map(|f| f.image).collect::<Vec<_>>() == [true, false, false],
        "the session was sent {text:?} ({infos:?})"
    );
    for (f, want) in infos.iter().zip(&files) {
        assert_eq!(std::fs::read(&f.path).unwrap(), want.data.to_vec(), "{}", f.path);
    }
    assert_eq!(got["images"], json!([{"path": infos[0].path, "mediaType": "image/png"}]));

    // The same message again: the same words, and no second copy of the files.
    send("看看", &res.request_id, &files).await.unwrap();
    assert!(b.prompts()[1]["text"] == text && saved() == 3, "a retry: {} files", saved());
    // Refused on a retry: the first may be in, so its files stay. Refused outright: nothing stays.
    b.set(|d| d.refuse = "busy".into());
    assert!(send("看看", &res.request_id, &files).await.is_err() && saved() == 3, "{} files", saved());
    assert!(send("再看", "", &files[1..2]).await.is_err() && saved() == 3, "{} files", saved());
    // Out of time, DSH may have it yet: its files stay for it.
    b.set(|d| (d.refuse, d.hang) = (String::new(), true));
    PROMPT_WAIT.set(Some(Duration::from_millis(300)));
    refused(send("还在吗", "aide-slow", &files[1..2]).await, ErrorCode::DeadlineExceeded, "");
    assert_eq!(saved(), 4, "files of a message DSH was slow to take");
    PROMPT_WAIT.set(None);
    b.set(|d| d.hang = false);
    std::fs::remove_dir_all(root.join("owners").join("aide-slow")).unwrap();

    // Files alone; and the limits of any message, said before anything is saved.
    send("", "", &files[1..2]).await.unwrap();
    assert!(b.prompts()[2]["text"].as_str().unwrap().starts_with(ATTACHED_LIST));
    let many = vec![file("f", "", b"x"); crate::message::MAX_ATTACHMENTS + 1];
    let big = vec![file("big.bin", "", &vec![0; crate::message::MAX_ATTACHMENT_BYTES + 1])];
    for atts in [many, big] {
        refused(send("x", "", &atts).await, ErrorCode::InvalidArgument, "");
        assert_eq!(saved(), 4, "files over the limits");
    }

    // Read back: the words with their files, not the list of them, as any session's.
    append_dsh_prompts(&home, "owners", "/home/alex/app", &[(&res.request_id, &text)]);
    let last = read_all(&h).pop().unwrap();
    let a = &last.attachments;
    assert!(
        a.len() == 3 && a[1].name == "notes.txt" && a[1].size == 3 && a[1].media_type == "text/plain",
        "read back: {last:?}"
    );

    // Kept while DSH has the session; gone a while after it has it no more.
    let old = SystemTime::now() - DSH_FILES_KEPT - HOUR;
    for id in ["owners", "gone"] {
        std::fs::create_dir_all(root.join(id)).unwrap();
        folder_changed(&root.join(id), old);
    }
    prune_dsh_files(&root, &home.to_string_lossy());
    assert!(!root.join("gone").exists() && saved() == 4, "after pruning: {} files", saved());
}

/// TestDSHTakeoverHeldElsewhere: a session another DSH process holds (it
/// flocks session.lock, as DSH does), and DSH Desktop does not run: nothing
/// is sent, and the owner is told where it is open. Held by DSH Desktop
/// itself, it goes.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn takeover_held_elsewhere() {
    let (h, home) = dsh_harness(vec![]);
    write_dsh_session(&home, "owners", "/home/alex/app", 1);
    let lock = session_dir(&home, "owners", "/home/alex/app").join("session.lock");
    // By a program of its own: this one's children would keep it.
    let mut held = std::process::Command::new("flock")
        .arg(&lock)
        .args(["sh", "-c", "echo held; exec cat"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut word = [0; 5];
    std::io::Read::read_exact(held.stdout.as_mut().unwrap(), &mut word).unwrap();
    let b = start_fake_bridge(&home);
    takeover(&h, "owners", true).unwrap();
    let got = owner_sends(&h, "hi", "").await;
    let sent = b.prompts().len();
    b.set(|d| _ = d.live.insert("owners".into(), true)); // DSH Desktop is the holder
    let by_desktop = owner_sends(&h, "hi", "").await;
    drop(held.stdin.take());
    held.wait().unwrap();
    refused(got, ErrorCode::FailedPrecondition, "another DSH program");
    assert_eq!(sent, 0, "sent, held elsewhere");
    assert!(by_desktop.is_ok() && b.prompts().len() == 1, "held by DSH Desktop: {by_desktop:?}");
}

/// TestDSHSessions: the DSH sessions listed are the owner's own: not those
/// of this machine's sessions, by the id Aide recorded or by their worktree.
#[tokio::test]
async fn dsh_sessions_are_the_owners_own() {
    let (h, home) = dsh_harness(vec![]);
    let id = h.start("hello").await;
    let r = h.wait(&id, IDLE).await.provider_session_ref;
    write_dsh_session(&home, &r, "/somewhere", 1);
    write_dsh_session(&home, "earlier-start", &h.s().ws().path(&id), 1);
    write_dsh_session(&home, "owners", "/home/alex/app", 30);
    let list = h.n.dsh_sessions_owner().await.unwrap();
    let ids: Vec<&str> = list.sessions.iter().map(|s| s.session_id.as_str()).collect();
    assert_eq!(ids, ["owners"]);

    for (after, before, limit, want) in [
        (0, 0, 0, "11-60 true false"),
        (0, 0, 100, "1-60 false false"),
        (5, 0, 10, "6-15 true true"),
        (50, 0, 0, "51-60 true false"),
        (0, 11, 4, "7-10 true true"),
        (0, 3, 0, "1-2 false true"),
    ] {
        let req = mv1::ReadDSHSessionRequest {
            session_id: "owners".into(),
            after_seq: after,
            before_seq: before,
            limit,
            ..Default::default()
        };
        let r = h.n.read_dsh_session(&req, None).unwrap();
        let (first, last) = (r.events[0].seq, r.events.last().unwrap().seq);
        let got = format!("{first}-{last} {} {}", r.has_more_before, r.has_more_after);
        assert_eq!(got, want, "after {after}, before {before}, limit {limit}");
    }
    let read = |id: &str, after_seq, before_seq| {
        let req = mv1::ReadDSHSessionRequest { session_id: id.into(), after_seq, before_seq, ..Default::default() };
        h.n.read_dsh_session(&req, None)
    };
    refused(read("nope", 0, 0), ErrorCode::NotFound, "");
    refused(read("owners", 1, 9), ErrorCode::InvalidArgument, "");
}

/// TestDSHSessionsForAgents: an agent sees the DSH sessions as it sees
/// sessions it did not start: with a grant that sees all of them, in the
/// projects it covers (every folder with all projects); none with one that
/// sees its own. Never those Aide started.
#[tokio::test]
async fn dsh_sessions_for_agents() {
    let (h, home) = dsh_harness(vec![]);
    let id = h.start("hello").await;
    let r = h.wait(&id, IDLE).await.provider_session_ref;
    let demo = h.n.st.project("demo").unwrap().unwrap().path;
    write_dsh_session(&home, &r, &demo, 1);
    write_dsh_session(&home, "in-demo", &format!("{demo}/web"), 1);
    write_dsh_session(&home, "elsewhere", "/home/alex/app", 1);
    for (vis, projects, want) in [
        (OWN, "*", vec![]),
        (ALL, "*", vec!["elsewhere", "in-demo"]),
        (ALL, "demo", vec!["in-demo"]),
        (ALL, "other", vec![]),
    ] {
        let p = agent("c_agent", "", vis, &[projects]);
        let list = h.n.rpc_machine_list_dsh_sessions(p.clone(), Default::default()).await.unwrap();
        let mut got: Vec<String> = list.sessions.iter().map(|s| s.session_id.clone()).collect();
        got.sort();
        assert_eq!(got, want, "{vis:?} {projects}");
        for id in [r.as_str(), "in-demo", "elsewhere"] {
            let req = mv1::ReadDSHSessionRequest { session_id: id.into(), ..Default::default() };
            let read = h.n.rpc_machine_read_dsh_session(p.clone(), req).await;
            if want.contains(&id) {
                read.unwrap_or_else(|e| panic!("{vis:?} {projects}: read {id}: {e:?}"));
            } else {
                refused(read, ErrorCode::NotFound, "");
            }
        }
    }
}

/// TestDSHLetters: a message from an agent to m_…/dsh_… goes into the DSH
/// session the owner took over through the plugin, prefaced for the model
/// with who wrote it (a plugin with "from"), under the message's own
/// request id, and the machine keeps who wrote it, for the session's
/// answer. Not taken over, it is refused; while DSH Desktop does not run it
/// waits (unavailable: the post office keeps it); files, a message for
/// information only, another machine's DSH session, refused.
#[tokio::test]
async fn dsh_letters() {
    let (h, home) = dsh_harness(vec![]);
    write_dsh_session(&home, "owners", "/home/alex/app", 1);
    let muse = agent("c_muse", "Muse", ALL, &["*"]);
    let to = dsh_address(&h.n.machine_id, "owners");
    assert_eq!(h.n.dsh_of(&to), "owners");
    assert!(h.n.dsh_of("dsh_otherone_owners").is_empty() && h.n.dsh_of("s_x").is_empty());
    let letter = |id: &str, text: &str| {
        let from = iv1::Address { inbox: "c_muse".into(), session: "conv1".into(), ..Default::default() };
        let to = iv1::Address { inbox: h.n.machine_id.clone(), session: to.clone(), ..Default::default() };
        iv1::Message {
            message_id: id.into(),
            from: MessageField::some(from),
            to: MessageField::some(to),
            text: text.into(),
            trace_id: "tr_1".into(),
            hop: 1,
            ..Default::default()
        }
    };
    let deliver =
        async |m: iv1::Message, atts: &[Attachment]| h.n.deliver_letter(&muse, &m, "Muse", atts).await.map(|(_, d)| d);

    // No plugin running: the gate comes first, then it waits.
    refused(deliver(letter("msg_01aaa", "hi"), &[]).await, ErrorCode::FailedPrecondition, "has not taken over");
    takeover(&h, "owners", true).unwrap();
    refused(deliver(letter("msg_01aaa", "hi"), &[]).await, ErrorCode::Unavailable, "");
    assert!(h.n.dsh.mu.lock().unwrap().pending, "not noted as waiting for DSH Desktop");

    let b = start_fake_bridge(&home);
    b.features(&["options", "selections", "from", "outbox"]);
    assert_eq!(deliver(letter("msg_01aaa", "how far?"), &[]).await.unwrap(), "handed");
    let got = b.prompts().pop().unwrap();
    assert!(
        got["requestId"] == "aide-01aaa"
            && got["text"] == "how far?"
            && got["messageId"] == "msg_01aaa"
            && got["from"] == json!({"address": "c_muse/conv1", "name": "Muse"}),
        "the plugin got {got}"
    );
    let rec: DshSent = serde_json::from_slice(&h.n.st.get(&dsh_sent_key("aide-01aaa")).unwrap().unwrap()).unwrap();
    assert_eq!([rec.from, rec.name, rec.address, rec.message_id], ["c_muse", "Muse", "c_muse/conv1", "msg_01aaa"]);
    assert_eq!(h.n.st.get(&dsh_last_key("owners")).unwrap().unwrap(), b"aide-01aaa");
    // A plugin without "from" gets the text alone.
    b.features(&["options", "selections"]);
    deliver(letter("msg_01bbb", "plain"), &[]).await.unwrap();
    let got = b.prompts().pop().unwrap();
    assert!(got["from"].is_null() && got["text"] == "plain", "to an older plugin: {got}");

    // Refused.
    let fyi = iv1::Message { fyi: true, ..letter("msg_01ccc", "x") };
    let mut anothers = letter("msg_01ddd", "x");
    anothers.to.get_or_insert_default().session = "dsh_otherone_owners".into();
    let long = letter("msg_01eee", &"x".repeat(MAX_DSH_MESSAGE + 1));
    for (what, m) in [("fyi", fyi), ("another's", anothers), ("too long", long)] {
        let e = deliver(m, &[]).await.expect_err(what);
        assert_ne!(e.code, ErrorCode::Unavailable, "{what}: {e:?}");
    }
    refused(deliver(letter("msg_01fff", "x"), &[file("a.txt", "", b"")]).await, ErrorCode::InvalidArgument, "");
    // An agent that can't read the session doesn't reach it.
    let own = agent("c_own", "Own", OWN, &["*"]);
    refused(h.n.deliver_letter(&own, &letter("msg_01ggg", "x"), "Own", &[]).await, ErrorCode::NotFound, "");
    // DSH busy: it waits, and is not sent twice (DSH drops the same id).
    b.set(|d| d.refuse = "busy".into());
    refused(deliver(letter("msg_01hhh", "x"), &[]).await, ErrorCode::Unavailable, "");
    b.set(|d| d.refuse.clear());

    // The session's answers: only once taken over, only to an agent this
    // machine knows, by default to the last that wrote.
    let send = async |session: &str, text: &str, to: &str| {
        let s = crate::dshbridge::Send {
            session_id: session.into(),
            text: text.into(),
            to: to.into(),
            ..Default::default()
        };
        h.n.dsh_send(&s).await.2.map(|e| e.to_string()).unwrap_or_default()
    };
    for (session, text, to, want) in [
        ("owners", "to a session", format!("{}/s_x", h.n.machine_id), "not to sessions"),
        ("owners", "to another DSH session", "dsh_k3j9_x".into(), "not to sessions"),
        ("owners", "to a stranger", "c_stranger".into(), "not an agent"),
        ("owners", " ", String::new(), "empty"),
        ("nosuch", "x", String::new(), "no session"),
    ] {
        let got = send(session, text, &to).await;
        assert!(got.contains(want), "{text}: {got:?}, want {want:?}");
    }
    // More than 30 in an hour: held for the owner; the hour before is forgotten.
    let now = SystemTime::now();
    let sent = (0..DSH_OUT_PER_HOUR as u32).map(|i| now - i * Duration::from_secs(60)).collect();
    h.n.dsh.mu.lock().unwrap().out = HashMap::from([("owners".to_string(), sent)]);
    let got = send("owners", "x", "c_stranger").await;
    assert!(got.contains("held for the owner"), "the 31st in an hour: {got:?}");
    assert_eq!(h.n.dsh_sent_last_hour("owners", now + Duration::from_secs(61 * 60)), 0, "counted an hour on");
    takeover(&h, "owners", false).unwrap();
    let got = send("owners", "x", "").await;
    assert!(got.contains("not taken over"), "takeover off: {got:?}");
}

fn profile_says(home: &Path, deps: &str) {
    let profile = home.join("profiles").join("desktop");
    std::fs::create_dir_all(&profile).unwrap();
    std::fs::write(profile.join("package.json"), format!(r#"{{"dependencies":{{{deps}}}}}"#)).unwrap();
}

const WITH_PLUGIN: &str = r#""@aide/dsh-bridge":"file:x.tgz""#;

/// TestDSHNative (工单 #303): where the plugin is in DSH Desktop's profile a
/// DSH session runs there, in a workspace named for its project, and by a
/// DSH of Aide's own, knowing why, while it can't (所有者 2026-12-31), if no
/// DSH has the session open; one of Aide's own runs where the plugin never
/// was, its install, and a one-off turn.
#[tokio::test]
async fn dsh_native() {
    let (h, home) = dsh_harness(vec![]);
    let path = |s: &str| h._dir.path().join(s).to_string_lossy().into_owned();
    let proj = path("app");
    h.n.st
        .put_project(&Project { id: "app".into(), path: proj.clone(), name: "demo-app".into(), ..Default::default() })
        .unwrap();
    let native = crate::dshnative::DshNative::new();
    native.set(&h.n);
    let spec = |project: &str, dir: &str, ephemeral| aide_provider::StartSpec {
        project: project.into(),
        work_dir: dir.into(),
        ephemeral,
        ..Default::default()
    };
    let worktree = spec("app", &path("wt"), false);
    assert_eq!(native.native(&worktree).await.unwrap(), acp::DshRun::Own, "never installed");
    // Its sessions take a message mid-turn only where DSH Desktop runs them (工单 #302).
    let mut dsh = acp::Provider::default();
    dsh.native = Some(native.clone());
    let steer = || h.n.truthful_capabilities(DSH_AGENT, Some(&dsh), &Default::default()).0.steer;
    assert!(!steer(), "over ACP, DSH takes nothing mid-turn");

    profile_says(&home, WITH_PLUGIN);
    assert!(steer(), "in DSH Desktop, DSH takes a message mid-turn");
    let fails = async || match native.native(&worktree).await.unwrap() {
        acp::DshRun::Instead(why) => why,
        run => panic!("not by a DSH of Aide's own instead: {run:?}"),
    };
    let there = async |spec: &aide_provider::StartSpec| match native.native(spec).await.unwrap() {
        acp::DshRun::Desktop(n) => n,
        run => panic!("not in DSH Desktop: {run:?}"),
    };
    DESKTOP_STARTED.set(Some((None, false)));
    let e = fails().await;
    assert!(e.contains("does not answer") && e.contains("reinstall the plugin"), "DSH Desktop closed: {e}");
    let b = start_fake_bridge(&home);
    let e = fails().await;
    assert!(e.contains(crate::dshbridge::ERR_NO_NATIVE), "an older plugin: {e}");
    b.features(&["native"]);
    let n = there(&worktree).await;
    assert_eq!(n.command[1..], ["dsh-bridge", "acp", "--home", &home.to_string_lossy()]);
    assert_eq!(n.workspace_title, "demo-app · Aide");
    let n = there(&spec("app", &proj, false)).await;
    assert_eq!(n.workspace_title, "", "in the project's folder");
    let install = spec(AIDE_BRIDGE_PROJECT, &bridge_dir(&home.to_string_lossy()), false);
    assert_eq!(native.native(&install).await.unwrap(), acp::DshRun::Own, "the plugin's install");
    let once = aide_provider::StartSpec { ephemeral: true, ..worktree.clone() };
    assert_eq!(native.native(&once).await.unwrap(), acp::DshRun::Own, "a one-off turn");
}

/// Says the folder at p was last changed at at.
fn folder_changed(p: &Path, at: SystemTime) {
    let mut o = std::fs::File::options();
    #[cfg(unix)]
    o.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_BACKUP_SEMANTICS, FILE_WRITE_ATTRIBUTES};
        o.access_mode(FILE_WRITE_ATTRIBUTES).custom_flags(FILE_FLAG_BACKUP_SEMANTICS);
    }
    o.open(p).unwrap().set_modified(at).unwrap();
}

/// `putDSHPlugin`: the plugin at version in DSH Desktop's profile, as its
/// package manager puts it there, at at.
fn put_dsh_plugin(home: &Path, version: &str, at: SystemTime) {
    profile_says(home, WITH_PLUGIN);
    let scope = home.join("profiles").join("desktop").join("node_modules").join("@aide");
    let dir = scope.join("dsh-bridge");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("package.json"), format!(r#"{{"name":"@aide/dsh-bridge","version":"{version}"}}"#))
        .unwrap();
    for d in [&dir, &scope] {
        folder_changed(d, at);
    }
}

struct OfflineCase {
    name: &'static str,
    /// The plugin on disk ("": none) and how long ago it was put there.
    version: &'static str,
    put: Duration,
    /// How long DSH Desktop has run (None: it doesn't), and whether that can be told.
    runs: Option<Duration>,
    known: bool,
    /// The install handed to DSH, an hour before its report (3 hours ago with none).
    handed: bool,
    /// (ok, reason, how long ago).
    report: Option<(bool, &'static str, Duration)>,
    heard: Option<Duration>,
    state: BS,
    offline: Off,
    install: IS,
    detail: &'static str,
}

/// TestDSHBridgeOffline (工单 #307): why an installed plugin does not answer
/// is worked out from what there is to see, and a restart is asked for only
/// when the plugin is newer than the DSH Desktop that runs. The ticket's own
/// case is "an old one": 0.3.0, reported installed weeks ago, DSH Desktop
/// restarted since, and silent: it was said to wait for a restart, for good.
#[tokio::test]
async fn dsh_bridge_offline() {
    use IS::{
        DSH_BRIDGE_INSTALL_STATE_DONE as DONE, DSH_BRIDGE_INSTALL_STATE_FAILED as FAILED,
        DSH_BRIDGE_INSTALL_STATE_RESTART as RESTART, DSH_BRIDGE_INSTALL_STATE_UNSPECIFIED as NONE,
    };
    use Off::{
        DSH_BRIDGE_OFFLINE_DSH_CLOSED as CLOSED, DSH_BRIDGE_OFFLINE_RESTART as WAITS,
        DSH_BRIDGE_OFFLINE_SILENT as SILENT, DSH_BRIDGE_OFFLINE_STARTING as STARTING,
        DSH_BRIDGE_OFFLINE_UNKNOWN as UNKNOWN, DSH_BRIDGE_OFFLINE_UNSPECIFIED as UNSAID,
    };
    const NOT_RUNNING: BS = BS::DSH_BRIDGE_STATE_NOT_RUNNING;
    let shipped: &'static str = Box::leak(inst::shipped_version().into_boxed_str());
    let min = |n: u32| n * Duration::from_secs(60);
    let hours = |n: u32| n * HOUR;
    let base = || OfflineCase {
        name: "",
        version: shipped,
        put: min(5),
        runs: Some(hours(3)),
        known: true,
        handed: false,
        report: None,
        heard: None,
        state: NOT_RUNNING,
        offline: UNSAID,
        install: NONE,
        detail: "",
    };
    let old = || OfflineCase { version: "0.3.0", put: hours(600), ..base() };
    let ok = |ago| Some((true, "", ago));
    #[rustfmt::skip]
    let cases = [
        OfflineCase { name: "an old one, installed long ago, DSH Desktop restarted since", handed: true, report: ok(hours(600)), offline: SILENT, install: FAILED, detail: "too old", ..old() },
        OfflineCase { name: "an old one put in by hand", offline: SILENT, ..old() },
        OfflineCase { name: "installed while DSH Desktop runs", handed: true, report: Some((true, "没能重启 DSH Desktop", min(4))), offline: WAITS, install: RESTART, detail: "restart DSH Desktop", ..base() },
        OfflineCase { name: "put in by hand while DSH Desktop runs", offline: WAITS, ..base() },
        OfflineCase { name: "DSH Desktop restarted, the plugin silent all the same", put: hours(1), runs: Some(min(30)), handed: true, report: ok(min(29)), offline: SILENT, install: FAILED, ..base() },
        OfflineCase { name: "DSH Desktop just started", put: hours(1), runs: Some(min(1)), handed: true, report: ok(min(1)), offline: STARTING, install: DONE, ..base() },
        OfflineCase { name: "it answered a moment ago", put: hours(9), heard: Some(min(1)), offline: STARTING, ..base() },
        OfflineCase { name: "it answered an hour ago", put: hours(9), heard: Some(hours(1)), offline: SILENT, ..base() },
        OfflineCase { name: "DSH Desktop closed", runs: None, handed: true, report: ok(min(4)), offline: CLOSED, install: DONE, detail: "open it", ..base() },
        OfflineCase { name: "whether DSH Desktop runs can't be told", runs: None, known: false, handed: true, report: ok(hours(600)), offline: UNKNOWN, install: DONE, ..old() },
        OfflineCase { name: "that can't be told, installed just now", runs: None, known: false, handed: true, report: ok(min(4)), offline: WAITS, install: RESTART, ..base() },
        OfflineCase { name: "the new one failed to install, the old one still there", handed: true, report: Some((false, "uv.exe 占着", min(4))), offline: UNSAID, install: FAILED, ..old() },
        OfflineCase { name: "DSH failed, then put in by hand", handed: true, report: Some((false, "uv.exe 占着", hours(1))), offline: WAITS, install: RESTART, ..base() },
        OfflineCase { name: "the task installed it and ended without a report", handed: true, offline: WAITS, install: RESTART, ..base() },
        OfflineCase { name: "removed since", version: "", handed: true, report: ok(hours(600)), state: BS::DSH_BRIDGE_STATE_NOT_INSTALLED, install: DONE, ..base() },
    ];
    for c in cases {
        let (h, home) = dsh_harness(vec![(DSH_AGENT, Arc::new(Recorder::default()))]);
        let at = home.to_string_lossy();
        let now = SystemTime::now();
        if c.version.is_empty() {
            profile_says(&home, "");
        } else {
            put_dsh_plugin(&home, c.version, now - c.put);
        }
        DESKTOP_STARTED.set(Some((c.runs.map(|d| now - d), c.known)));
        if c.handed {
            let began = now - c.report.map_or(hours(3), |r| r.2 + HOUR);
            let rec = InstallRecord {
                session_id: "s_gone".into(),
                started_at: crate::go_time_json(began),
                ..Default::default()
            };
            inst::start_install(&at, &rec).unwrap();
        }
        if let Some((ok, reason, ago)) = c.report {
            inst::report(&at, ok, reason, now - ago).unwrap();
        }
        if let Some(d) = c.heard {
            h.n.dsh_answered(now - d);
        }
        let b = h.n.dsh_bridge_state(&at).await;
        assert!(
            b.state == c.state && b.offline == c.offline && b.install.state == c.install && b.detail.contains(c.detail),
            "{}: got {b:?}",
            c.name
        );
        if b.state == NOT_RUNNING {
            assert_eq!(b.installed_version, c.version, "{}", c.name);
        }
        if let Some((false, reason, _)) = c.report
            && c.offline == UNSAID
        {
            assert_eq!(b.install.reason, reason, "{}: DSH's reason lost", c.name);
        }
        if c.offline == WAITS {
            assert!(!b.install.reason.contains("uv.exe"), "{}: an old failure's reason: {:?}", c.name, b.install);
        }
    }
}

/// TestDSHBridgeSilentThenAnswers: a plugin that takes the connection and
/// never says a word is silent, not "incompatible" (工单 #307); answering
/// ends it, and its going is followed without the owner checking.
#[tokio::test]
async fn dsh_bridge_silent_then_answers() {
    BRIDGE_DIAL.set(Some(Duration::from_millis(300)));
    let (h, home) = dsh_harness(vec![(DSH_AGENT, Arc::new(Recorder::default()))]);
    let at = home.to_string_lossy();
    put_dsh_plugin(&home, "0.3.0", SystemTime::now() - 600 * HOUR);
    DESKTOP_STARTED.set(Some((Some(SystemTime::now() - 3 * HOUR), true)));
    let mut fb = start_fake_bridge(&home);
    fb.set(|d| d.mute = true); // it takes the greeting and hangs
    let b = h.n.dsh_bridge_state(&at).await;
    assert!(
        b.state == BS::DSH_BRIDGE_STATE_NOT_RUNNING
            && b.offline == Off::DSH_BRIDGE_OFFLINE_SILENT
            && b.installed_version == "0.3.0"
            && !b.outdated,
        "silent: {b:?}"
    );
    // What a session told to start there fails with says the same.
    let native = crate::dshnative::DshNative::new();
    native.set(&h.n);
    let spec = aide_provider::StartSpec { work_dir: at.clone().into_owned(), ..Default::default() };
    let acp::DshRun::Instead(e) = native.native(&spec).await.unwrap() else { panic!("not instead") };
    assert!(e.contains("does not come up") && e.contains("reinstall it"), "a session's start: {e}");
    fb.set(|d| d.mute = false);
    BRIDGE_DIAL.set(Some(Duration::from_secs(20)));
    let b = h.n.dsh_bridge_state(&at).await;
    assert!(
        b.state == BS::DSH_BRIDGE_STATE_RUNNING
            && b.offline == Off::DSH_BRIDGE_OFFLINE_UNSPECIFIED
            && b.installed_version.is_empty(),
        "answering: {b:?}"
    );

    h.n.dsh.mu.lock().unwrap().bridge = Some(b);
    let shown = async || {
        h.n.look_dsh_offline(&at).await;
        h.n.dsh.mu.lock().unwrap().bridge.clone().unwrap()
    };
    fb.quit().await;
    let b = shown().await;
    assert_eq!(b.offline, Off::DSH_BRIDGE_OFFLINE_STARTING, "just gone: {b:?}");
    DESKTOP_STARTED.set(Some((None, true)));
    let b = shown().await;
    assert_eq!(b.offline, Off::DSH_BRIDGE_OFFLINE_DSH_CLOSED, "DSH Desktop closed: {b:?}");
}

/// TestDSHBridgeOutdatedEdge (工单 #283): the plugin out of date is said on
/// the bridge, and the moment it went so is kept, once: looked at again,
/// with DSH Desktop closed in between, or after aided starts again, it is
/// the same moment (the owner's one reminder); only a plugin up to date
/// again ends it, and falling behind after that is a new one.
#[tokio::test]
async fn dsh_bridge_outdated_edge() {
    let dir = tempfile::tempdir().unwrap();
    let open = || {
        let (n, stop) = open_at(dir.path(), Limits::default_limits(), Arc::new(Recorder::default()), vec![]);
        n.audit.open(&dir.path().join("audit"), Some(n.key.clone())).unwrap();
        (n, stop)
    };
    let bridge = |state: BS, version: &str| DSHBridge {
        state: state.into(),
        version: version.into(),
        latest_version: "0.4.0".into(),
        ..Default::default()
    };
    let running = |v: &str| bridge(BS::DSH_BRIDGE_STATE_RUNNING, v);
    let t0 = UNIX_EPOCH + Duration::from_secs(1_797_408_000);
    let min = Duration::from_secs(60);
    // (out of date, since when)
    let look = |n: &Machine, mut b: DSHBridge, at: Duration| {
        n.note_dsh_bridge_outdated(&mut b, t0 + at);
        (b.outdated, b.outdated_since.as_option().map(|t| crate::feed::as_time(t).duration_since(t0).unwrap()))
    };
    let edges = || {
        let mut c = 0;
        for f in std::fs::read_dir(dir.path().join("audit")).unwrap().flatten() {
            let s = std::fs::read_to_string(f.path()).unwrap_or_default();
            c += s
                .lines()
                .filter(|l| l.contains(r#""kind":"dsh.bridge.outdated""#) && l.contains("outdated version="))
                .count();
        }
        c
    };

    let (n, stop) = open();
    assert_eq!(look(&n, running("0.4.0"), Duration::ZERO), (false, None), "up to date");
    assert_eq!(look(&n, running("0.3.0"), min), (true, Some(min)), "fell behind");
    assert_eq!(look(&n, running("0.3.0"), HOUR), (true, Some(min)), "looked at again: a new moment");
    // DSH Desktop closed: not out of date now, nor up to date; the moment stays.
    let closed = bridge(BS::DSH_BRIDGE_STATE_NOT_RUNNING, "");
    assert_eq!(look(&n, closed, 2 * HOUR), (false, None), "not answering");
    assert_eq!(look(&n, running("0.3.0"), 3 * HOUR).1, Some(min), "answering again, still old");
    // aided starts again: the same moment, never a second reminder.
    stop.cancel();
    n.shutdown().await;
    drop(n);
    let (n, stop) = open();
    assert_eq!(look(&n, running("0.3.0"), 4 * HOUR).1, Some(min), "after a restart");
    assert_eq!(edges(), 1, "reminders for one moment");
    // Installed: up to date, the reminder over.
    assert_eq!(look(&n, running("0.4.0"), 5 * HOUR), (false, None), "up to date again");
    // Behind again later: a new moment, a new reminder.
    assert_eq!(look(&n, running("0.3.9"), 6 * HOUR), (true, Some(6 * HOUR)), "behind again");
    assert_eq!(edges(), 2, "reminders for two moments");
    // A plugin this aided can't use is out of date too (as the owner's devices tell it).
    let incompatible = bridge(BS::DSH_BRIDGE_STATE_INCOMPATIBLE, "");
    assert_eq!(look(&n, incompatible, 7 * HOUR), (true, Some(6 * HOUR)), "incompatible");
    stop.cancel();
    n.close();
}

/// TestInstallDSHBridge (工单 #59): one Install hands the plugin to DSH — a
/// DSH session in the plugin's folder, with the package prepared — and the
/// bridge's install state follows: at it, ended without a report (failed,
/// with why), reported failed (DSH's reason), reported installed but not
/// answering (restart DSH Desktop), installed and answering.
#[tokio::test]
async fn install_handed_to_dsh() {
    DESKTOP_STARTED.set(Some((None, false)));
    let dsh = Arc::new(Recorder::default());
    let (mut h, home) = dsh_harness(vec![(DSH_AGENT, dsh.clone())]);
    let at = home.to_string_lossy().into_owned();
    h.p = Principal::owner();
    // DSH at it until let go: an install that ended has its project let go
    // by the check install_dsh_bridge starts (工单 #283, #305).
    let held = dsh.hold();
    let res = h.n.install_dsh_bridge().await.unwrap();
    assert!(!res.package_path.is_empty() && res.package_path == inst::prepared_package(&at), "{res:?}");
    crate::wait_checked(h.n.check_agents(false, crate::AGENTS_ONCE)).await; // that check, done
    let state = async || h.n.dsh_bridge_state(&at).await.install;
    assert_eq!(state().await.state, IS::DSH_BRIDGE_INSTALL_STATE_RUNNING, "DSH at it");
    let proj = h.n.st.project(AIDE_BRIDGE_PROJECT).unwrap().unwrap();
    assert!(
        proj.path == bridge_dir(&at)
            && proj.workspace == aide_identity::pb::Workspace::WORKSPACE_IN_PLACE
            && proj.allows_agent(DSH_AGENT)
            && !proj.allows_agent("fake"),
        "its project: {proj:?}"
    );
    let s = h.s().get(&h.p, &res.session_id).unwrap();
    assert!(
        s.agent == DSH_AGENT && s.project_id == AIDE_BRIDGE_PROJECT && s.created_by == "owner",
        "the DSH session: {s:?}"
    );
    held.send_replace(true);
    h.wait(&res.session_id, IDLE).await;
    let spec = dsh.spec(-1);
    assert!(
        spec.work_dir == bridge_dir(&at)
            && spec.prompt.contains(&res.package_path)
            && spec.prompt.contains("dsh-bridge report"),
        "DSH was asked in {:?}: {}",
        spec.work_dir,
        spec.prompt
    );

    // Its turn ended, nothing reported: failed, and it says to look at the task.
    let i = state().await;
    assert!(
        i.state == IS::DSH_BRIDGE_INSTALL_STATE_FAILED
            && i.reason.contains("没有回报")
            && i.session_id == res.session_id,
        "ended without a report: {i:?}"
    );
    let now = SystemTime::now();
    inst::report(&at, false, "别的插件的常驻连接器正在运行 profile 里的 uv.exe，替换不了", now).unwrap();
    let i = state().await;
    assert!(
        i.state == IS::DSH_BRIDGE_INSTALL_STATE_FAILED && i.reason.contains("uv.exe") && i.reported_at.is_set(),
        "reported failed: {i:?}"
    );
    inst::report(&at, true, "", now + Duration::from_secs(1)).unwrap();
    assert_eq!(state().await.state, IS::DSH_BRIDGE_INSTALL_STATE_RESTART, "installed, not answering yet");
    let _b = start_fake_bridge(&home);
    let b = h.n.dsh_bridge_state(&at).await;
    assert!(
        b.state == BS::DSH_BRIDGE_STATE_RUNNING && b.install.state == IS::DSH_BRIDGE_INSTALL_STATE_DONE,
        "installed and answering: {b:?}"
    );
}

/// TestDSHBridgeInstallProject (工单 #283): the install's project is in no
/// list of projects, the owner's included; once its install ended it is let
/// go, its folder and session kept; a later turn of that session registers
/// it again for the turn, and so does the next install. An agent that sees
/// every project never sees the install's DSH session, its project let go
/// or not.
#[tokio::test]
async fn dsh_bridge_install_project() {
    DESKTOP_STARTED.set(Some((None, false)));
    let dsh = Arc::new(Recorder::default());
    let lim = limits(|l| l.idle_process_ttl = Duration::from_millis(50));
    let mut h = harness_with(lim, vec![(DSH_AGENT, dsh.clone())]);
    let home = h._dir.path().join("dsh");
    std::fs::create_dir_all(&home).unwrap();
    dsh_home_is(&h.n, &home);
    let at = home.to_string_lossy().into_owned();
    let owner = Principal::owner();
    let client = std::mem::replace(&mut h.p, owner.clone());
    let listed = async |p: &Principal| {
        let res = h.n.projects(p, false).await.unwrap();
        res.projects.into_iter().map(|p| p.project_id).collect::<Vec<_>>()
    };
    let hidden = |ids: &[String]| !ids.iter().any(|p| p == AIDE_BRIDGE_PROJECT);
    let registered = || h.n.st.project(AIDE_BRIDGE_PROJECT).unwrap().is_some();

    // DSH at it until let go, as above.
    let held = dsh.hold();
    let res = h.n.install_dsh_bridge().await.unwrap();
    crate::wait_checked(h.n.check_agents(false, crate::AGENTS_ONCE)).await;
    assert!(registered(), "not registered for its install");
    let ids = listed(&owner).await;
    assert!(hidden(&ids) && ids.iter().any(|p| p == "demo"), "the owner's projects: {ids:?}");
    assert!(hidden(&listed(&client).await), "an agent's projects");
    // Not let go while DSH is at it.
    h.n.release_bridge_project();
    let s = h.s().get(&owner, &res.session_id).unwrap();
    assert!(crate::dshinstall::installing(&s) && registered(), "let go while its install works: {s:?}");
    held.send_replace(true);
    h.wait(&res.session_id, IDLE).await;
    let dir = PathBuf::from(bridge_dir(&at));
    let keep = dir.join("bridge.json");
    std::fs::write(&keep, "{}").unwrap();

    // Its install ended (no report: failed): let go as the bridge is looked at.
    let b = h.n.dsh_bridge_state(&at).await;
    assert!(!registered(), "still registered once its install ended");
    assert!(
        b.install.state == IS::DSH_BRIDGE_INSTALL_STATE_FAILED && b.install.session_id == res.session_id,
        "the install, its project let go: {:?}",
        b.install
    );
    for f in [&keep, Path::new(&res.package_path), &dir.join("install.json")] {
        assert!(f.exists(), "the plugin's folder lost {f:?}");
    }
    assert_eq!(h.s().get(&owner, &res.session_id).unwrap().project_id, AIDE_BRIDGE_PROJECT);
    // An agent with every project never sees the install session's folder.
    let visible = h.n.dsh_visible(&agent("c_all", "", ALL, &["*"])).unwrap().unwrap();
    assert!(
        !visible(&dir.to_string_lossy()) && visible(&home.join("work").to_string_lossy()),
        "an agent with every project sees the install's folder, its project let go"
    );

    // The owner asks the session something after: its agent long let go,
    // the turn starts in the project registered again.
    let l = h.s().live(&res.session_id).unwrap();
    wait_for("its agent let go", || l.mu.lock().unwrap().sess.is_none()).await;
    let starts = dsh.count();
    h.send(&res.session_id, "装到哪一步了？").await;
    h.wait(&res.session_id, IDLE).await;
    assert!(dsh.count() == starts + 1 && dsh.spec(-1).work_dir == dir.to_string_lossy(), "the turn after");
    assert!(registered() && hidden(&listed(&owner).await), "registered again for the turn, and still in no list");
    h.n.release_bridge_project();
    assert!(!registered(), "not let go after that turn");

    // Installing again registers it again.
    let held = dsh.hold();
    let again = h.n.install_dsh_bridge().await.unwrap();
    crate::wait_checked(h.n.check_agents(false, crate::AGENTS_ONCE)).await;
    assert!(registered() && again.session_id != res.session_id, "installed again: {again:?}");
    held.send_replace(true);
    h.wait(&again.session_id, IDLE).await;
    h.n.release_bridge_project();
    assert!(!registered(), "not let go after the second install");
}

async fn dial(home: &Path) -> Bridge {
    dial_bridge(&home.to_string_lossy(), Duration::from_secs(20)).await.unwrap()
}

/// TestAttachDSHSessions (工单 #279): aided asks the plugin in DSH Desktop
/// to put each DSH session Aide started in DSH Desktop's sidebar, the ones
/// from before as the new ones, once each: a worktree's with a workspace
/// title naming its project, one in the project's folder without; not the
/// plugin's own install session, not another agent's; a session DSH has not
/// written yet again soon, one whose folder is gone never again.
#[tokio::test]
async fn attached_to_dsh_desktops_sidebar() {
    let (h, home) = dsh_harness(vec![]);
    let fb = start_fake_bridge(&home);
    fb.set(|d| d.attach_err = codes(&[("r_new", "not-found"), ("r_gone", "gone")]));
    let proj = h._dir.path().join("app").to_string_lossy().into_owned();
    let wt = h._dir.path().join("wts").join("s_wt").to_string_lossy().into_owned();
    let bridge = bridge_dir(&home.to_string_lossy());
    for (id, path, name) in [("app", &proj, "demo-app"), (AIDE_BRIDGE_PROJECT, &bridge, "")] {
        let p = Project { id: id.into(), path: path.clone(), name: name.into(), ..Default::default() };
        h.n.st.put_project(&p).unwrap();
    }
    for (i, (id, project, agent, r, worktree)) in [
        ("s_wt", "app", DSH_AGENT, "r_wt", &wt),
        ("s_ip", "app", DSH_AGENT, "r_ip", &proj),
        ("s_inst", AIDE_BRIDGE_PROJECT, DSH_AGENT, "r_inst", &bridge),
        ("s_fake", "app", "fake", "r_fake", &proj),
        ("s_none", "app", DSH_AGENT, "", &proj),
        ("s_new", "app", DSH_AGENT, "r_new", &proj),
        ("s_gone", "app", DSH_AGENT, "r_gone", &proj),
    ]
    .into_iter()
    .enumerate()
    {
        let row = SessionRow {
            id: id.into(),
            project_id: project.into(),
            agent: agent.into(),
            provider_ref: r.into(),
            worktree: worktree.clone(),
            created_at: UNIX_EPOCH + Duration::from_secs(1000 + i as u64),
            ..Default::default()
        };
        h.n.st.with_db(|db| put_session(db, &row)).unwrap();
    }
    let asked = || -> Vec<String> {
        let d = fb.mu.lock().unwrap();
        d.attached
            .iter()
            .map(|p| format!("{}|{}", p["sessionId"].as_str().unwrap(), p["title"].as_str().unwrap()))
            .collect()
    };
    let left = || h.n.st.dsh_unplaced().unwrap().into_iter().map(|u| u.r#ref).collect::<Vec<_>>();
    let mut a = DshAttacher::default();

    // A plugin from before attach: nothing asked.
    h.n.attach_dsh_sessions(&mut dial(&home).await, &mut a).await;
    assert!(asked().is_empty(), "an older plugin was asked: {:?}", asked());

    fb.features(&["options", "selections", "from", "outbox", "attach"]);
    let mut b = dial(&home).await;
    h.n.attach_dsh_sessions(&mut b, &mut a).await;
    assert_eq!(asked(), ["r_wt|demo-app · Aide", "r_ip|"]);
    assert_eq!(h.n.st.get(&dsh_attached_key("r_gone")).unwrap().unwrap(), b"gone", "a gone one not set aside");
    // Again: each once; the unwritten one waits.
    h.n.attach_dsh_sessions(&mut b, &mut a).await;
    assert_eq!(asked().len(), 2, "asked twice: {:?}", asked());
    assert_eq!(left(), ["r_new"]);
    // Once DSH wrote it, a minute later, it goes too.
    fb.set(|d| _ = d.attach_err.remove("r_new"));
    assert!(a.later.insert("r_new".into(), Instant::now()).is_some(), "not to be asked again later");
    h.n.attach_dsh_sessions(&mut b, &mut a).await;
    assert_eq!(asked()[2..], ["r_new|"], "after DSH wrote it");
    assert!(left().is_empty(), "left to place: {:?}", left());
}

/// TestArchiveDSHSessions (工单 #67): archiving a DSH session in Aide never
/// writes DSH's workspace file; it is noted, the latest of an archive and an
/// unarchive winning, and the plugin in DSH Desktop is asked when it next
/// answers: an older plugin leaves the notes waiting; done, or a session DSH
/// does not know, the note goes; a busy session is asked again a minute later.
#[tokio::test]
async fn archived_in_dsh_desktops_sidebar() {
    let (h, home) = dsh_harness(vec![]);
    let fb = start_fake_bridge(&home);
    fb.set(|d| d.archive_err = codes(&[("r_unknown", "not-found"), ("r_busy", "busy")]));
    // DSH Desktop's own file, which only DSH writes.
    let ws = home.join("storages").join("workspace.json");
    std::fs::create_dir_all(ws.parent().unwrap()).unwrap();
    const FILE: &str = r#"{"global":{"archivedSessionIds":["old"]},"workspaces":[]}"#;
    std::fs::write(&ws, FILE).unwrap();
    for (id, r, archived) in [
        ("s1", "r1", true),
        ("s2", "r2", true),
        ("s2", "r2", false), // the owner changed their mind
        ("s3", "r_unknown", true),
        ("s4", "r_busy", true),
        ("s5", "", true), // never started in DSH
    ] {
        let row = SessionRow { id: id.into(), agent: DSH_AGENT.into(), provider_ref: r.into(), ..Default::default() };
        h.s().archive_in_agent(&row, archived).await;
    }
    let untouched = || assert_eq!(std::fs::read_to_string(&ws).unwrap(), FILE, "aided wrote DSH's workspace file");
    untouched();
    let notes = || {
        let kv = h.n.st.with_prefix(crate::dsharchive::DSH_ARCHIVE_PREFIX).unwrap();
        let mut out: Vec<String> =
            kv.into_iter().map(|(k, v)| format!("{k}={}", String::from_utf8_lossy(&v))).collect();
        out.sort();
        out
    };
    assert_eq!(notes(), ["dsh-archive/r1=1", "dsh-archive/r2=0", "dsh-archive/r_busy=1", "dsh-archive/r_unknown=1"]);
    let asked = || {
        let d = fb.mu.lock().unwrap();
        let mut out: Vec<String> =
            d.archived.iter().map(|p| format!("{}|{}", p["sessionId"].as_str().unwrap(), p["archived"])).collect();
        out.sort();
        out
    };
    let mut a = DshAttacher::default();

    // A plugin from before archive: nothing asked, the notes wait.
    h.n.archive_dsh_sessions(&mut dial(&home).await, &mut a).await;
    assert!(asked().is_empty() && notes().len() == 4, "an older plugin: asked {:?}, notes {:?}", asked(), notes());

    fb.features(&["options", "selections", "from", "outbox", "attach", "archive"]);
    let mut b = dial(&home).await;
    h.n.archive_dsh_sessions(&mut b, &mut a).await;
    assert_eq!(asked(), ["r1|true", "r2|false"]);
    assert_eq!(notes(), ["dsh-archive/r_busy=1"]);
    // Again: the busy one waits its minute.
    h.n.archive_dsh_sessions(&mut b, &mut a).await;
    assert_eq!(asked().len(), 2, "asked before the minute: {:?}", asked());
    // Once it is at rest, a minute later, it goes too.
    fb.set(|d| _ = d.archive_err.remove("r_busy"));
    a.archive_later.insert("r_busy".into(), Instant::now());
    h.n.archive_dsh_sessions(&mut b, &mut a).await;
    assert_eq!(asked(), ["r1|true", "r2|false", "r_busy|true"], "after it came to rest");
    assert!(notes().is_empty(), "left {:?}", notes());

    // A note the owner changed while the plugin was asked stays for the next time.
    let key = crate::dsharchive::dsh_archive_key("r9");
    h.n.st.set(&key, b"0").unwrap();
    h.n.st.delete_if(&key, b"1").unwrap();
    assert_eq!(h.n.st.get(&key).unwrap().unwrap(), b"0", "a newer note went");
    h.n.st.delete_if(&key, b"0").unwrap();
    assert!(h.n.st.get(&key).unwrap().is_none(), "a carried-out note stayed");
    untouched();
}

/// DSH's log of a session (its folder's name is what counts), as DSH writes
/// it: a turn per (request id, prompt, reply, how it ended); no end: it is
/// at work.
fn write_dsh_turns(home: &Path, id: &str, turns: &[(&str, &str, &str, &str)]) {
    let dir = session_dir(home, id, "/work");
    std::fs::create_dir_all(&dir).unwrap();
    let mut lines = vec![json!({"type": "session", "version": 4, "id": id, "createdAt": 1, "cwd": "/work",
        "isSeeded": false, "delegationDepth": 0})];
    for (i, (rpc, prompt, reply, end)) in turns.iter().enumerate() {
        let (turn, mut seq) = (i + 1, 10 * i);
        let mut log = |kind: &str, data: Value| {
            lines.push(json!({"type": kind, "seq": seq, "time": 10, "surfaceOp": "append", "data": data}));
            seq += 1;
        };
        log("turn/start", json!({"turn": turn}));
        let mut src = json!({"kind": if prompt.is_empty() { "session-auto-resume" } else { "user" }});
        if !rpc.is_empty() {
            src["rpcId"] = (*rpc).into();
        }
        let prompt = if prompt.is_empty() { "The Harness was restarted" } else { prompt };
        log(
            "user/message",
            json!({"id": "m", "role": "user", "content": [{"type": "text", "text": prompt}], "source": src}),
        );
        if !reply.is_empty() {
            let message = json!({"role": "assistant", "content": [{"type": "text", "text": reply}]});
            log("assistant/message", json!({"turn": turn, "message": message}));
        }
        if !end.is_empty() {
            log("turn/end", json!({"turn": turn, "reason": {"kind": end}}));
        }
    }
    std::fs::write(dir.join("session.v4.jsonl"), json_lines(&lines)).unwrap();
}

/// A turn DSH went away under (工单 #323): what its running call did is said
/// to be unknown; and once DSH's log shows it went on with the session by
/// itself, those turns are the session's, once, when the last is over.
#[tokio::test]
async fn a_dsh_turn_cut_short_and_gone_on_with() {
    let (h, home) = dsh_harness(vec![(DSH_AGENT, Arc::new(aide_provider::fake::Provider))]);
    let at = home.to_string_lossy().into_owned();
    let id = h.start_agent(DSH_AGENT, "say one").await;
    let dsh = h.wait(&id, IDLE).await.provider_session_ref;
    let cut = async |turn: u32| {
        let calls = || h.count(&id, |e| matches!(e.kind, Some(Kind::ToolCall(_))));
        let before = calls();
        h.send(&id, "tool-sleep 60s").await;
        wait_for("the tool running", || calls() > before).await;
        let ps = h.s().live(&id).unwrap().mu.lock().unwrap().sess.clone().unwrap();
        ps.close().await.unwrap();
        h.wait(&id, CRASHED).await;
        let tc = h.last_turn(&id);
        assert_eq!((tc.turn, kind_of(&tc.failure)), (turn, FailureKind::FAILURE_KIND_AGENT_CRASHED));
        let says = message_of(&tc.failure);
        assert!(says.contains("1 tool call(s) had not answered yet") && says.contains("unknown: "), "{says}");
    };
    cut(2).await;

    let mut seen = DshAttacher::default();
    let ours = ("aide-1", "go", "", "interrupted");
    // Only cut short; at work again; cut short again: nothing yet.
    for more in [vec![], vec![("", "", "half", "")], vec![("", "", "half", "interrupted")]] {
        write_dsh_turns(&home, &dsh, &[vec![ours], more].concat());
        seen.logs_read.clear(); // the file's time may be the same
        h.s().catch_up_dsh(&at, &mut seen).await;
        assert_eq!(h.last_turn(&id).turn, 2);
    }
    write_dsh_turns(&home, &dsh, &[ours, ("", "", "went on", "completed"), ("", "and this", "that too", "completed")]);
    seen.logs_read.clear();
    h.s().catch_up_dsh(&at, &mut seen).await;
    let sess = h.wait(&id, IDLE).await;
    let p = sess.progress.as_option().unwrap();
    assert!(p.last_failure.is_unset(), "done: {p:?}");
    assert_eq!(h.last_turn(&id).result, "that too");
    let woken: Vec<(u32, String)> = h
        .events(&id)
        .iter()
        .filter_map(|e| match &e.kind {
            Some(Kind::TurnStarted(t)) if t.woken => Some((t.turn, t.woken_by.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(woken, [(3, "DSH Desktop".to_string()), (4, "DSH Desktop: and this".to_string())]);
    seen.logs_read.clear();
    h.s().catch_up_dsh(&at, &mut seen).await;
    assert_eq!(h.last_turn(&id).turn, 4, "taken once");

    // DSH ended the turn, and Aide never heard: what it said at last.
    cut(5).await;
    write_dsh_turns(&home, &dsh, &[ours, ("aide-2", "again", "all done", "completed")]);
    seen.logs_read.clear();
    h.s().catch_up_dsh(&at, &mut seen).await;
    h.wait(&id, IDLE).await;
    assert_eq!((h.last_turn(&id).turn, h.last_turn(&id).result.as_str()), (6, "all done"));
}
