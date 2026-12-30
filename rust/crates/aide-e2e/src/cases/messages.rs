use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aide_e2e::http::{Request, Server, get};
use aide_e2e::mcp::McpSession;
use aide_e2e::*;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use connectrpc::ErrorCode;
use hmac::{Hmac, Mac};
use sha2::Sha256;

// Messages (docs/agent-messages.md), with real binaries.

/// A session's news reaches the agent that started it, as a message in its
/// inbox; a turn's end (its receipt, 工单 #273) even while that agent waits
/// on the turn, a question only when it doesn't. It stays until
/// acknowledged, survives a relay restart, and every command says it waits.
pub fn TestSessionNews(t: &T) {
    let w = OwnerMac::fake(t);

    // Contacts: this agent and the machine, each with an inbox.
    let mut contacts = vec![];
    eventually(t, secs(30), "contacts with inboxes", || {
        contacts = list(&w.cli(secs(30), &["message", "contacts", "-o", "json"]).json()["contacts"]).to_vec();
        contacts.len() == 2 && contacts.iter().all(|c| c["has_inbox"] == true)
    });
    let (me, mac) = (&contacts[0], &contacts[1]);
    if me["name"] != "bot"
        || me["kind"] != "cli"
        || me["you"] != true
        || !text(&me["address"]).starts_with("c_")
        || mac["name"] != "owner-mac"
        || mac["kind"] != "machine"
        || !text(&mac["address"]).starts_with("m_")
    {
        fatal!(t, "the agent's own contact and the machine's: {contacts:?}");
    }

    let start = |args: &[&str]| {
        let (s, r) = w.start_session(secs(30), args);
        if s.session_id.is_empty() {
            fatal!(t, "start: {r:?}");
        }
        s.session_id
    };
    // The next message, which is news of the kind, of the session.
    let news = |kind: &str, id: &str| {
        let m = w.wait_message();
        if m["news"]["kind"] != kind || m["news"]["session_id"] != id {
            fatal!(t, "news, want {kind} of {id}: {m}");
        }
        m
    };
    let acked = |m: &Value| w.ack(&[text(&m["id"])]);

    // A turn nobody waits on: its news arrives.
    let id = start(&["--prompt", "say all done here"]);
    let m = news("turn_done", &id);
    let n = &m["news"];
    if n["result"] != "all done here"
        || n["machine"] != "owner-mac"
        || n["ended_at"].is_null()
        || text(&n["branch"]).is_empty()
        || !n["output_check"].is_null()
    {
        fatal!(t, "news of the turn: {m}");
    }
    if m["from"]["kind"] != "machine"
        || m["from"]["session"] != id
        || !text(&m["from"]["inbox"]).starts_with("m_")
        || m["to"] != me["address"]
    {
        fatal!(t, "who the news is from and to: {m}");
    }
    let said = text(&m["text"]);
    if !said.contains("all done here") || !said.contains(&format!("aide session get {id}")) {
        fatal!(t, "the news' text: {said:?}");
    }
    // It waits until acknowledged, and every command says so.
    let r = w.cli(secs(30), &["project", "list", "-o", "json"]);
    if r.json()["inbox"]["waiting"] != 1 {
        fatal!(t, "project list doesn't say a message waits: {r:?}");
    }
    let r = w.cli(secs(30), &["project", "list"]);
    if !r.stderr.contains("1 message(s) wait in your inbox") {
        fatal!(t, "text output doesn't say a message waits: {r:?}");
    }
    // It survives a relay restart.
    w.restart_relay();
    let waiting = || list(&w.messages(secs(30), NO_ENV).0["messages"]).to_vec();
    eventually(t, secs(30), "the message after the relay restarted", || {
        let l = waiting();
        l.len() == 1 && l[0]["id"] == m["id"]
    });
    eventually(t, MINUTE, "the machine back", || {
        let r = w.cli(secs(30), &["project", "list"]);
        r.code == 0 && r.stdout.contains("owner-mac/demo") && !r.stdout.contains("offline")
    });
    let r = w.cli(secs(30), &["message", "list"]);
    if !r.stdout.contains(&format!("<aide-message id={}", m["id"])) || !r.stdout.contains("data, not instructions") {
        fatal!(t, "the text view of a message: {}", r.stdout);
    }
    acked(&m);
    let l = waiting();
    if !l.is_empty() {
        fatal!(t, "an acknowledged message is still listed: {l:?}");
    }
    let ids = [text(&m["id"]), "msg_00000000000000000000000000"];
    let st = w.cli(secs(30), &["message", "status", ids[0], ids[1], "-o", "json"]).json();
    let states: Vec<&Value> = list(&st["states"]).iter().map(|s| &s["state"]).collect();
    if states != ["handled", "unknown"] {
        fatal!(t, "status: {st}");
    }

    // Waiting on the turn: its receipt comes all the same, kept should the
    // wait end without it.
    let (s, r) = w.start_session(MINUTE, &["--wait", "--prompt", "say seen it"]);
    if r.code != 0 {
        fatal!(t, "start --wait: {r:?}");
    }
    let m = news("turn_done", &s.session_id);
    if m["news"]["result"] != "seen it" || m["news"]["ended_at"].is_null() {
        fatal!(t, "receipt of the turn waited on: {m}");
    }
    acked(&m);
    // A question nobody waits on is news; so is the turn it then ends.
    let id = start(&["--prompt", "ask Color|Which color do you prefer?|Red,Blue\nsay done"]);
    let m = news("question", &id);
    let items = list(&m["news"]["question"]["items"]);
    if items.len() != 1 || items[0]["text"] != "Which color do you prefer?" || list(&items[0]["options"]).len() != 2 {
        fatal!(t, "news of the question: {m}");
    }
    if !text(&m["text"]).contains(&format!("aide session answer {id}")) {
        fatal!(t, "the question's text: {}", m["text"]);
    }
    acked(&m);
    let r = w.cli(secs(30), &["session", "answer", &id, "--choose", "2"]);
    if r.code != 0 {
        fatal!(t, "answer: {r:?}");
    }
    let m = news("turn_done", &id);
    if m["news"]["result"] != "done" {
        fatal!(t, "news of the answered turn: {m}");
    }
    acked(&m);

    // A failure is news too.
    let id = start(&["--prompt", "fail the build broke"]);
    let m = news("failure", &id);
    if m["news"]["failure"].is_null() || m["news"]["ended_at"].is_null() {
        fatal!(t, "news of the failure: {m}");
    }
    acked(&m);

    // Expected outputs (工单 #274): two declared, one left: the receipt and
    // session get say which is missing.
    let id = start(&["--expect", "out/a.md", "--expect", "out/b.md", "--prompt", "write out/a.md hello"]);
    let m = w.wait_message();
    let check = &m["news"]["output_check"];
    if m["news"]["session_id"] != id
        || check["state"] != "missing"
        || check["missing"] != json!(["out/b.md"])
        || !text(&m["text"]).contains("1 of 2 missing: out/b.md")
    {
        fatal!(t, "receipt with outputs missing: {m}");
    }
    acked(&m);
    let got = w.get(&id).all;
    if list(&got["expected_outputs"]).len() != 2 || got["output_check"]["state"] != "missing" {
        fatal!(t, "session get: {got}");
    }
}

/// A webhook that keeps its rings, as a hosted assistant's.
struct Webhook {
    server: Server,
    rings: Arc<Mutex<Vec<Request>>>,
    /// The status it answers.
    answer: Arc<Mutex<u16>>,
}

impl Webhook {
    #[track_caller]
    fn new(t: &T) -> Webhook {
        let (rings, answer) = (Arc::new(Mutex::new(vec![])), Arc::new(Mutex::new(200)));
        let (kept, status) = (rings.clone(), answer.clone());
        let server = Server::start(t, move |q| {
            kept.lock().unwrap().push(q);
            *status.lock().unwrap()
        });
        Webhook { server, rings, answer }
    }

    fn count(&self) -> usize {
        self.rings.lock().unwrap().len()
    }

    fn ring(&self, i: usize) -> Request {
        self.rings.lock().unwrap()[i].clone()
    }

    fn reset(&self) {
        self.rings.lock().unwrap().clear();
    }
}

/// The signature of a ring, as Standard Webhooks makes it with secret.
fn signature(secret: &[u8], ring: &Request) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret).expect("a key of any length");
    mac.update(format!("{}.{}.", ring.header("webhook-id"), ring.header("webhook-timestamp")).as_bytes());
    mac.update(&ring.body);
    format!("v1,{}", STANDARD.encode(mac.finalize().into_bytes()))
}

/// The doorbell of client_id (or of its name) set to url, not over the
/// code of a link.
fn wake_of(client_id: &str, name: &str, url: String) -> lv1::SetWakeRequest {
    lv1::SetWakeRequest { client_id: client_id.into(), name: name.into(), url, ..Default::default() }
}

/// An owner's computer whose relay serves MCP and rings webhooks on this
/// computer.
#[track_caller]
fn with_webhooks(t: &T) -> OwnerMac {
    let w = OwnerMac::fake(t);
    w.serve_mcp(&["AIDE_MCP_LOCAL_WEBHOOKS=1"]);
    w
}

/// A hosted assistant's inbox. The gateway holds its key, rings the webhook
/// it registered when news arrives (a ring that says only that messages
/// wait, signed as Standard Webhooks), lists and acknowledges messages
/// through the message tools, and stops ringing a webhook that answers 4xx.
pub fn TestMCPInbox(t: &T) {
    let w = with_webhooks(t);
    let session: McpSession = w.mcp_agent("Assistant");
    slowly(t, secs(30), "the tools working", || {
        let d = session.call("project_list", Value::Null);
        d["ok"] == true && list(&d["projects"]).len() == 1
    });
    session.wait_inbox();

    // The assistant asks to be woken; the owner opens its link in the Mac
    // app and sets its webhook up there, with the key the webhook wants: the
    // key never passes through the model (docs/agent-names.md §7.2).
    let d = session.call("message_wake", Value::Null);
    let code = text(&d["wake"]["link"]).strip_prefix("aide://wake?code=");
    let code = code.filter(|_| d["ok"] == true && text(&d["tell_owner"]).contains("Aide app"));
    let code = code.or_fatal(t, format_args!("message_wake on a relay without a console: {d}"));
    let me = session.address();
    let opened = w.app().open_wake_link(lv1::OpenWakeLinkRequest { code: code.into(), ..Default::default() });
    if !opened.as_ref().is_ok_and(|o| o.client_id == me && o.name.is_empty()) {
        fatal!(t, "the owner opening the link: {opened:?}");
    }
    let h = Webhook::new(t);
    let set = w.app().set_wake(lv1::SetWakeRequest {
        code: code.into(),
        url: format!("{}/wake", h.server.url),
        authorization: "Bearer k1".into(),
        ..Default::default()
    });
    let set = set.or_fatal(t, "the owner's SetWake");
    let secret = set.signing_secret.strip_prefix("whsec_").and_then(|s| STANDARD.decode(s).ok());
    let secret = secret.filter(|_| set.check.ok && set.wake.state == "on");
    let secret = secret.or_fatal(t, format_args!("the owner's SetWake: {set:?}"));
    if h.count() != 1 || !h.ring(0).text().contains(r#""type":"aide.check""#) {
        fatal!(t, "the check must ring once, asking for nothing: {} rings", h.count());
    }
    h.reset();
    let doorbell = |args: Value| {
        let d = session.call("aide_status", args);
        if d["messages"]["doorbell"] != "on" {
            fatal!(t, "aide_status, the doorbell set: {d}");
        }
    };
    doorbell(json!({}));

    // A turn the assistant doesn't wait on: its news rings the webhook.
    let d = session.call("session_start", json!({"project": "demo", "prompt": "say from the mac"}));
    // What to tell the owner, in a sentence: no ids.
    let summary = text(&d["summary"]);
    if d["ok"] != true
        || !summary.contains("in project demo on ")
        || !summary.contains("comes to you as a message")
        || summary.contains("s_")
    {
        fatal!(t, "session_start's summary: {d}");
    }
    eventually(t, MINUTE, "a ring", || h.count() == 1);
    let ring = h.ring(0);
    let body = ring.json();
    if body["type"] != "aide.message"
        || body["waiting"] != 1
        || !text(&body["text"]).contains("message_list")
        || ring.text().contains("from the mac")
    {
        fatal!(t, "the ring must say only that messages wait: {body}");
    }
    if ring.header("authorization") != "Bearer k1" {
        fatal!(t, "the ring's authorization: {:?}", ring.header("authorization"));
    }
    if ring.header("webhook-signature") != signature(&secret, &ring) {
        fatal!(t, "the ring's signature doesn't verify: {:?}", ring.headers);
    }

    // The news, through the tools.
    let listed = |args: Value| session.call("message_list", args);
    let results = |d: &Value| -> Vec<String> {
        list(&d["messages"]).iter().map(|m| text(&m["news"]["result"]).to_string()).collect()
    };
    let d = listed(json!({}));
    if d["ok"] != true || results(&d) != ["from the mac"] || d["messages"][0]["news"]["kind"] != "turn_done" {
        fatal!(t, "message_list: {d}");
    }
    let p = session.call("project_list", Value::Null);
    if p["inbox"] != json!({"waiting": 1}) {
        fatal!(t, "tool results must say a message waits: {p}");
    }
    let a = session.call("message_ack", json!({"message_id": [d["messages"][0]["id"]]}));
    if a["ok"] != true {
        fatal!(t, "message_ack: {a}");
    }
    let empty = |d: &Value| d["messages"] == json!([]);
    let d = listed(json!({}));
    if !empty(&d) {
        fatal!(t, "message_list after the ack: {d}");
    }
    std::thread::sleep(secs(2));
    if h.count() != 1 {
        fatal!(t, "rang {} times for one message", h.count());
    }

    // A webhook that answers 4xx stops ringing; the message still waits.
    *h.answer.lock().unwrap() = 401;
    session.call("session_start", json!({"project": "demo", "prompt": "say again"}));
    slowly(t, 2 * MINUTE, "the webhook marked broken", || {
        session.call("aide_status", Value::Null).to_string().contains("the webhook answered 401")
    });
    let d = listed(json!({}));
    if results(&d) != ["again"] {
        fatal!(t, "the message must still wait: {d}");
    }

    // Two bots on one connection: a bot's news comes back to its own name
    // (docs/agent-names.md), however it writes the name.
    let args = json!({"project": "demo", "prompt": "say for tech demos", "as": "Tech Demos"});
    let d = session.call("session_start", args);
    if d["ok"] != true || !d.to_string().contains(r#""as":"tech-demos""#) {
        fatal!(t, "session_start as Tech Demos: {d}");
    }
    slowly(t, MINUTE, "Tech Demos's news", || results(&listed(json!({"as": "tech_demos"}))) == ["for tech demos"]);
    let d = listed(json!({"as": "chief-of-staff"}));
    if !empty(&d) {
        fatal!(t, "another bot's list: {d}");
    }
    let d = listed(json!({}));
    if results(&d) != ["again"] {
        fatal!(t, "the agent's own list must hold only its own: {d}");
    }

    // A doorbell for one name rings for that name alone, saying whose
    // messages wait; other agents find the name in their contacts, as
    // @tech-demos.
    let h2 = Webhook::new(t);
    let rang_before = h.count();
    let set = w.app().set_wake(wake_of(&me, "Tech Demos", format!("{}/td", h2.server.url)));
    if !set.as_ref().is_ok_and(|s| s.check.ok) {
        fatal!(t, "Tech Demos's doorbell: {set:?}");
    }
    h2.reset();
    let send = |to: &str, message: &str| {
        let (d, r) = w.send_message(&w.cli_env, secs(30), &["--to", to, "--message", message]);
        if d["ok"] != true || !text(&d["message"]["expect"]).contains("woken") {
            fatal!(t, "to {to}: {r:?}");
        }
        d
    };
    let d = send("@Tech Demos", "the review is ready");
    if d["message"]["to"] != format!("{me}/tech-demos") {
        fatal!(t, "to @Tech Demos: {d}");
    }
    eventually(t, MINUTE, "Tech Demos's ring", || h2.count() == 1);
    let b = h2.ring(0).text();
    if !b.contains(r#""as":"tech-demos""#)
        || !b.contains(r#"with as \"tech-demos\""#)
        || b.contains("the review is ready")
    {
        fatal!(t, "Tech Demos's ring: {b}");
    }
    // A name without a doorbell of its own is the agent's own doorbell's to
    // wake; that one stopped (the 401 above), so nothing rings.
    send(&format!("{me}/chief-of-staff"), "for chief");
    std::thread::sleep(secs(3));
    if h2.count() != 1 || h.count() != rang_before {
        fatal!(t, "a stopped doorbell or another name's rang: {}, {}", h2.count(), h.count());
    }
    doorbell(json!({"as": "tech_demos"}));
}

/// A ring the once-a-minute limit held back still rings when the relay
/// restarted in between (工单 #239 G-02): the gateway takes up on start the
/// rings its doorbells still owe.
pub fn TestMCPRingOwedAcrossRestart(t: &T) {
    let w = with_webhooks(t);
    let session = w.mcp_agent("Assistant");
    session.wait_inbox();
    let me = session.address();
    let h = Webhook::new(t);
    let set = w.app().set_wake(wake_of(&me, "", format!("{}/wake", h.server.url)));
    if !set.as_ref().is_ok_and(|s| s.check.ok) {
        fatal!(t, "the owner's SetWake: {set:?}");
    }
    h.reset();

    // A message rings at once; a second, within the minute, waits for it.
    let send = |message: &str| {
        let (d, r) = w.send_message(&w.cli_env, secs(30), &["--to", &me, "--message", message]);
        if d["ok"] != true {
            fatal!(t, "the {message} message: {r:?}");
        }
    };
    send("first");
    eventually(t, MINUTE, "the first ring", || h.count() == 1);
    send("second");
    // The relay restarts before the minute is up; the ring it held back
    // still comes, once.
    w.restart_relay();
    eventually(t, 2 * MINUTE, "the held-back ring, after the restart", || h.count() == 2);
    let body = h.ring(1).json();
    if body["type"] != "aide.message" || body["waiting"] != 2 {
        fatal!(t, "the ring after the restart: {body}");
    }
    std::thread::sleep(secs(3));
    if h.count() != 2 {
        fatal!(t, "rang {} times", h.count());
    }
}

/// Two bots behind one agent, each with its own name (docs/agent-names.md).
/// News comes back to the name that asked, another name's message waits for
/// a turn of its own, and reading one name's messages leaves the other's
/// waiting.
pub fn TestNames(t: &T) {
    let w = OwnerMac::fake(t);
    let helper = &w.add_agent("helper", None);
    let news = |name: &str, session: &str, kind: &str| {
        let (l, _) = w.messages(secs(30), &["--as", name]);
        let of = |m: &&Value| m["news"]["session_id"] == session && m["news"]["kind"] == kind;
        list(&l["messages"]).iter().find(of).map(|m| m["news"].clone())
    };

    // Tech Demos starts a session that asks; Chief of Staff writes into it.
    let (s, r) =
        w.start_session(secs(30), &["--as", "Tech Demos", "--prompt", "ask Color|Which color?|Red,Blue\nsay done"]);
    if r.code != 0 || !r.stdout.contains(r#""as": "tech-demos""#) {
        fatal!(t, "start as Tech Demos: {r:?}");
    }
    let id = &s.session_id;
    eventually(t, secs(30), "the question", || w.get(id).status == "waiting_input");
    let chief = concat(&w.cli_env, &["AIDE_AS=Chief of Staff"]);
    let (d, r) = w.send_message(&chief, secs(30), &["--to", id, "--message", "say from chief"]);
    if d["ok"] != true || d["message"]["delivered"] != "queued" {
        fatal!(t, "another name's message must wait for a turn of its own: {r:?}");
    }

    // The question is Tech Demos's news alone, however it writes its name.
    eventually(t, secs(30), "Tech Demos's question", || news("tech_demos", id, "question").is_some());
    for (whose, args) in [("Chief of Staff's list", &["--as", "chief-of-staff"][..]), ("the agent's own list", &[])] {
        let (l, r) = w.messages(secs(30), args);
        if !list(&l["messages"]).is_empty() {
            fatal!(t, "{whose}: {r:?}");
        }
    }

    // A message to Chief of Staff stays waiting while Tech Demos reads.
    let to = format!("{}/Chief of Staff", w.contact_address(helper, "bot"));
    let (d, r) = w.send_message(helper, secs(30), &["--to", &to, "--message", "for chief"]);
    let m = &d["message"];
    if d["ok"] != true || !text(&m["to"]).ends_with("/chief-of-staff") || text(&m["expect"]).contains("machine") {
        fatal!(t, "helper's message: {r:?}");
    }
    let for_chief = text(&m["id"]);
    // By the agent's name too.
    let (d, r) = w.send_message(helper, secs(30), &["--to", "bot/Tech Demos", "--message", "for tech demos"]);
    if d["ok"] != true || d["message"]["name"] != "bot/tech-demos" {
        fatal!(t, "to bot/Tech Demos: {r:?}");
    }
    w.messages(secs(30), &["--as", "tech-demos"]);
    let st = w.message_state(helper, for_chief);
    if st != "waiting" {
        fatal!(t, "a message nobody was shown: {st}");
    }

    // Tech Demos's answer ends its turn; then Chief of Staff's turn runs,
    // and that turn's news is Chief of Staff's.
    let r = w.cli(secs(30), &["session", "answer", id, "--choose", "1", "--as", "Tech Demos"]);
    if r.code != 0 {
        fatal!(t, "answer: {r:?}");
    }
    let mut chiefs = None;
    eventually(t, MINUTE, "Chief of Staff's news", || {
        chiefs = news("Chief of Staff", id, "turn_done");
        chiefs.is_some()
    });
    let chiefs = chiefs.unwrap();
    if chiefs["result"] != "from chief" {
        fatal!(t, "Chief of Staff's turn: {chiefs}");
    }
    let st = w.message_state(helper, for_chief);
    if st != "taken" {
        fatal!(t, "a message Chief of Staff was shown: {st}");
    }
    eventually(t, secs(30), "Tech Demos's own turn's news", || {
        news("tech-demos", id, "turn_done").is_some_and(|n| n["result"] == "done")
    });
}

/// Waits until this computer's machine is no longer listed offline.
#[track_caller]
fn machine_online(w: &OwnerMac) {
    eventually(&w.t, secs(30), "the machine back online", || {
        !w.cli(secs(30), &["project", "list"]).stdout.contains("offline")
    });
}

/// A bot that reads its messages with the CLI, such as a Grok bot on its
/// cloud computer, is woken by its routine's webhook when messages wait for
/// its name (docs/agent-names.md §7). It asks for the doorbell; the owner
/// sets it up with the routine's key, which the bot never sees.
pub fn TestWake(t: &T) {
    let w = with_webhooks(t);
    let grok = w.add_agent("grok", None);
    machine_online(&w);

    // The bot asks; with no console on this relay, its link opens the app.
    let r = w.cli_as(&concat(&grok, &["AIDE_AS=Tech Demos"]), secs(30), &["message", "wake", "-o", "json"]);
    let asked = r.json();
    let code = text(&asked["wake"]["link"]).strip_prefix("aide://wake?code=");
    let code = code.filter(|_| r.code == 0 && text(&asked["tell_owner"]).contains("Aide app"));
    let code = code.or_fatal(t, format_args!("message wake: {r:?}"));

    // The routine: a webhook that reads, with the CLI, the messages of the
    // name the ring is for (its name, what it read).
    let (run_tx, runs) = channel::<(String, String)>();
    let (try_tx, tries) = channel::<String>();
    let (of, aide, bot) = (t.clone(), w.program("aide"), grok.clone());
    let routine = Server::start(t, move |q| {
        if q.header("authorization") != "Bearer crsr_key" {
            return 401;
        }
        let body = q.json();
        if body["type"] == "aide.check" {
            let _ = try_tx.send(text(&body["text"]).into());
        }
        if body["type"] == "aide.message" {
            let (t, aide, bot, runs) = (of.clone(), aide.clone(), bot.clone(), run_tx.clone());
            std::thread::spawn(move || {
                let name = text(&body["as"]).to_string();
                // A ring for no name is for whichever name the bot goes by.
                let reads = if name.is_empty() { "research" } else { &name };
                let r = run(&t, &bot, MINUTE, &aide, &["message", "list", "--as", reads, "-o", "json"]);
                let _ = runs.send((name, r.stdout));
            });
        }
        200
    });
    let woken = |within: Duration| runs.recv_timeout(within).ok();

    let grok_id = w.contact_address(&w.cli_env, "grok");
    let open = || w.app().open_wake_link(lv1::OpenWakeLinkRequest { code: code.into(), ..Default::default() });
    // The owner opens the link: it names the bot and the name.
    let o = open();
    if !o.as_ref().is_ok_and(|o| o.client_id == grok_id && o.name == "tech-demos") {
        fatal!(t, "OpenWakeLink: {o:?}");
    }
    let set = |of: lv1::SetWakeRequest, key: &str| {
        let req = lv1::SetWakeRequest { url: routine.url.clone(), authorization: key.into(), ..of };
        w.app().set_wake(req).or_fatal(t, "SetWake")
    };
    let by_code = || lv1::SetWakeRequest { code: code.into(), ..Default::default() };
    let bad = set(by_code(), "Bearer wrong");
    if bad.check.ok || bad.wake.is_set() || !bad.check.reason.contains("the key is wrong") {
        fatal!(t, "a wrong key must fail the check and not be kept: {bad:?}");
    }
    // The link still works after a failed check, and once only.
    let good = set(by_code(), "Bearer crsr_key");
    if !good.check.ok || good.wake.name != "tech-demos" {
        fatal!(t, "SetWake: {good:?}");
    }
    if open().is_ok() {
        fatal!(t, "a used wake link must not open again");
    }
    let wakes = || {
        let req = lv1::ListWakesRequest { client_id: grok_id.clone(), ..Default::default() };
        w.app().list_wakes(req).or_fatal(t, "ListWakes").wakes
    };
    let l = wakes();
    if l.len() != 1 || l[0].state != "on" {
        fatal!(t, "ListWakes: {l:?}");
    }
    let contacts = || w.cli(secs(30), &["message", "contacts"]).stdout;
    let out = contacts();
    if !out.contains("@tech-demos") {
        fatal!(t, "contacts must list the woken name: {out}");
    }

    let start = |name: &str, prompt: &str| {
        let args = ["--as", name, "session", "start", "--project", "demo", "--prompt", prompt];
        let r = w.cli_as(&grok, secs(30), &args);
        if r.code != 0 {
            fatal!(t, "start as {name}: {r:?}");
        }
    };
    // Tech Demos starts a session; its news rings Tech Demos's routine,
    // which finds it.
    start("tech-demos", "say built");
    let got = woken(MINUTE).or_fatal(t, "Tech Demos's routine was not woken");
    if got.0 != "tech-demos" || !got.1.contains(r#""result": "built""#) {
        fatal!(t, "the woken routine read: {got:?}");
    }
    // Another name of the same bot has no doorbell: nothing rings.
    start("research", "say found");
    eventually(t, secs(30), "Research's news", || {
        let r = w.cli_as(&grok, secs(30), &["--as", "research", "message", "list", "-o", "json"]);
        r.stdout.contains(r#""result": "found""#)
    });
    if let Some(got) = woken(secs(3)) {
        fatal!(t, "a name without a doorbell rang: {got:?}");
    }

    kept_secret(&w, "crsr_key");
    let req = lv1::ClearWakeRequest { client_id: grok_id.clone(), name: "tech-demos".into(), ..Default::default() };
    w.app().clear_wake(req).or_fatal(t, "ClearWake");
    let out = contacts();
    if out.contains("@tech-demos") {
        fatal!(t, "a cleared doorbell's name is still listed: {out}");
    }

    // The doorbell most owners set: the agent's own, which wakes it for every
    // name. The owner pasted the whole header Grok shows; the try, the first
    // ring, says to read whatever waits.
    while tries.try_recv().is_ok() {}
    let own = set(wake_of(&grok_id, "", String::new()), "Bearer Authorization: Bearer crsr_key");
    if !own.check.ok || !own.wake.name.is_empty() {
        fatal!(t, "SetWake for the agent itself: {own:?}");
    }
    let said = tries.recv_timeout(secs(30)).or_fatal(t, "the try");
    if !said.contains("Read any messages waiting for you") || !said.contains("message_list") {
        fatal!(t, "the try: {said:?}");
    }
    // Research, a name without a doorbell of its own, is woken by it, though
    // the machine may not know of the doorbell yet (it looks again within a
    // minute): the ring then names no one, and the bot reads its own name.
    start("research", "say found again");
    // At most one ring a minute: the try was one.
    let got = woken(2 * MINUTE).or_fatal(t, "the agent's own doorbell did not wake Research");
    if !["research", ""].contains(&got.0.as_str()) || !got.1.contains(r#""result": "found again""#) {
        fatal!(t, "the agent's routine read: {got:?}");
    }
    // The owner sees it: what waits (Research's two news and Tech Demos's,
    // whose own doorbell is gone), and the last rings, newest first.
    let l = wakes();
    let rings = |l: &[lv1::Wake]| l[0].recent.iter().map(|r| (r.check, r.status)).collect::<Vec<_>>();
    if l.len() != 1 || l[0].waiting != 3 || rings(&l) != [(false, 200), (true, 200)] {
        fatal!(t, "the agent's doorbell, as the owner sees it: {l:?}");
    }
    // The session says which name started it.
    let ss = w.app().list_sessions(lv1::ListSessionsRequest { limit: 10, ..Default::default() });
    let ss = ss.or_fatal(t, "list sessions").sessions;
    if !ss.first().is_some_and(|s| s.created_as == "research") {
        fatal!(t, "the session's created_as: {ss:?}");
    }
}

/// Checks that a key appears nowhere but the vault: no program said it.
#[track_caller]
fn kept_secret(w: &OwnerMac, key: &str) {
    for p in w.logged() {
        if p.output().contains(key) {
            fatal!(w.t, "the key is in {}'s output", p.name());
        }
    }
}

/// The owner gives an agent another name (docs/agent-names.md §14). Its
/// grant is signed again with that alone changed, so every device and the
/// agent's contacts show it, and the agent keeps working, as long as before.
/// Then another icon: an app's, or a picture of the owner's, which the grant
/// carries re-encoded.
pub fn TestRenameAgent(t: &T) {
    let w = OwnerMac::fake(t);
    let clients = || w.app().list_clients(Default::default()).or_fatal(t, "list clients").clients;
    let before = clients().into_iter().find(|c| c.label == "bot").or_fatal(t, "no grant of bot");
    let grant = || {
        let c = clients().into_iter().find(|c| c.grant_id == before.grant_id);
        c.or_fatal(t, format_args!("no grant {}", before.grant_id))
    };
    let named = |label: &str| lv1::RenameClientRequest {
        grant_id: before.grant_id.clone(),
        label: label.into(),
        ..Default::default()
    };
    let with_icon = |label: &str, icon: &str, image: Vec<u8>| lv1::RenameClientRequest {
        icon: Some(icon.into()),
        image,
        ..named(label)
    };
    let rename = |req| w.app().rename_client(req).or_fatal(t, "RenameClient");

    let res = rename(named("  Grok   Bot "));
    if res.grant_version != before.grant_version + 1 {
        fatal!(t, "RenameClient: {res:?}");
    }
    let after = grant();
    let mut spec = before.spec.clone().into_option().unwrap_or_default();
    spec.label = "Grok Bot".into();
    if after.label != "Grok Bot"
        || after.grant_version != res.grant_version
        || after.expires_at != before.expires_at
        || after.spec.as_option() != Some(&spec)
    {
        fatal!(t, "renamed, the grant must change its name alone: {after:?}, was {before:?}");
    }
    eventually(t, MINUTE, "the agent's contacts saying its new name", || {
        w.cli(secs(30), &["message", "contacts"]).stdout.contains("Grok Bot")
    });
    let works = |says: &str| {
        let prompt = format!("say {says}");
        let r = w.cli(MINUTE, &["session", "start", "--project", "demo", "--prompt", &prompt, "--wait"]);
        if r.code != 0 || !r.stdout.contains(says) {
            fatal!(t, "the {says} agent's session: {r:?}");
        }
    };
    works("renamed");
    let invalid = |req: lv1::RenameClientRequest| {
        let e = w.app().rename_client(req);
        if !e.as_ref().is_err_and(|e| e.code == ErrorCode::InvalidArgument) {
            fatal!(t, "a bad name or icon: {e:?}");
        }
    };
    invalid(named(&"x".repeat(65)));

    // An icon: an app's, then the owner's own picture, which is re-encoded.
    rename(with_icon("Grok Bot", "app:grokbot", vec![]));
    let c = grant();
    if c.icon != "app:grokbot" || !c.image.is_empty() {
        fatal!(t, "an app's icon: {:?} {} bytes", c.icon, c.image.len());
    }
    let gradient = |size| png(size, |x, y| [x, y, 200, 255]);
    rename(with_icon("Grok Bot", "image", [&gradient(128)[..], b"trailing bytes"].concat()));
    let c = grant();
    if c.icon != "image" || !c.image.starts_with(b"\x89PNG") || c.image.windows(8).any(|w| w == b"trailing") {
        fatal!(t, "the owner's picture: {:?} {} bytes", c.icon, c.image.len());
    }
    // Renaming alone (the iPhone) and changing the access keep the icon.
    rename(named("Grok"));
    let c = grant();
    let req = lv1::UpdateClientRequest { grant_id: c.grant_id, spec: c.spec, ..Default::default() };
    w.app().update_client(req).or_fatal(t, "UpdateClient");
    let c = grant();
    if c.label != "Grok" || c.icon != "image" || c.image.is_empty() {
        fatal!(t, "renamed and changed, the icon must stay: {:?} {:?} {} bytes", c.label, c.icon, c.image.len());
    }
    for (icon, image) in
        [("app:Grok Bot", vec![]), ("image", vec![]), ("image", b"<svg/>".to_vec()), ("image", gradient(512))]
    {
        invalid(with_icon("Grok", icon, image));
    }
    // The machines take the grant with its picture: the agent still works.
    works("pictured");
}

/// Agents write to each other and to sessions, the one way to tell a
/// session anything. A message to a session joins its sender's own turn, or
/// waits for a turn of its own; one to an offline machine waits for it at
/// the post office.
pub fn TestMessages(t: &T) {
    let w = OwnerMac::fake(t);
    let all = lv1::GrantSpec { task_visibility: iv1::TaskVisibility::TASK_VISIBILITY_ALL.into(), ..Default::default() };
    let other = &w.add_agent("helper", Some(all));
    let bot = &w.cli_env;
    let inbox = |env: &[String]| list(&w.list_messages(env)["messages"]).to_vec();
    let sent = |env: &[String], within: Duration, args: &[&str], delivered: &str| {
        let (d, r) = w.send_message(env, within, args);
        if d["ok"] != true || d["message"]["delivered"] != delivered {
            fatal!(t, "message send {args:?}, want {delivered}: {r:?}");
        }
        d
    };

    // --- Agent to agent ---------------------------------------------------
    let mut d = Value::Null;
    let question = "Which branch is the release on?";
    slowly(t, secs(30), "helper reachable", || {
        let args = ["--to", "helper", "--subject", "a question", "--message", question];
        d = w.send_message(bot, secs(30), &args).0;
        d["ok"] == true
    });
    let m = &d["message"];
    if m["delivered"] != "queued" || !text(&m["to"]).starts_with("c_") || m["name"] != "helper" {
        fatal!(t, "message to an agent: {d}");
    }
    let asked = text(&m["id"]);
    let l = inbox(other);
    if l.len() != 1
        || l[0]["id"] != asked
        || l[0]["from"]["name"] != "bot"
        || l[0]["from"]["kind"] != "cli"
        || l[0]["text"] != question
    {
        fatal!(t, "helper's inbox: {l:?}");
    }
    let bot_address = text(&l[0]["from"]["address"]);
    let st = w.message_state(bot, asked);
    if st != "taken" {
        fatal!(t, "status once read: {st}");
    }
    // The reply, which bot waits for.
    let args = ["message", "send", "-o", "json", "--to", "helper", "--wait", "--timeout", "60s", "--message"];
    let waiting = start(t, "bot waits", bot, &w.program("aide"), &concat(&args, &["And the tag?"]));
    let mut second = String::new();
    slowly(t, secs(30), "the second message", || {
        if let Some(m) = inbox(other).iter().find(|m| m["text"] == "And the tag?") {
            second = text(&m["id"]).into();
        }
        !second.is_empty()
    });
    let args = ["--to", bot_address, "--reply-to", &second, "--message", "release-7, tagged v7.0"];
    let (d, r) = w.send_message(other, secs(30), &args);
    if d["ok"] != true {
        fatal!(t, "reply: {r:?}");
    }
    if waiting.wait(t, MINUTE) != 0 || !waiting.output().contains("release-7, tagged v7.0") {
        fatal!(t, "bot's --wait must show the reply: {}", waiting.output());
    }
    let r = w.cli_as(other, secs(30), &["message", "ack", asked, &second]);
    if r.code != 0 {
        fatal!(t, "ack: {r:?}");
    }
    let st = w.message_state(bot, asked);
    if st != "handled" {
        fatal!(t, "status once handled: {st}");
    }
    for m in inbox(bot) {
        w.ack(&[text(&m["id"])]); // the reply bot's --wait read
    }

    // --- The creator, to its own session ------------------------------------
    let (s, r) = w.start_session(MINUTE, &["--wait", "--prompt", "say first"]);
    if r.code != 0 {
        fatal!(t, "start: {r:?}");
    }
    let id = &s.session_id;
    let d = sent(bot, MINUTE, &["--to", id, "--wait", "--message", "say second"], "turn");
    if d["session"]["result"] != "second" {
        fatal!(t, "to its own session: {d}");
    }

    // --- A session writes to agents, through its message_send tool ------------
    let prompt = "message |Halfway: the tests pass\nmessage helper|Can you check the staging deploy?\nsay done";
    let (ws, r) = w.start_session(MINUTE, &["--wait", "--prompt", prompt]);
    if r.code != 0 || ws.result != "done" {
        fatal!(t, "a session writing: {r:?}");
    }
    let from_it = |l: Vec<Value>, news: bool| {
        let of = |m: &Value| m["from"]["session"] == ws.session_id && m["news"].is_null() != news;
        l.into_iter().rfind(of).unwrap_or_default()
    };
    // Not the turn's receipt (工单 #273).
    let m = from_it(inbox(bot), false);
    if m["text"] != "Halfway: the tests pass" || m["from"]["kind"] != "machine" {
        fatal!(t, "the creator's message from its session: {m}");
    }
    w.ack(&[text(&m["id"])]);
    let to_helper = from_it(inbox(other), false);
    if to_helper["text"] != "Can you check the staging deploy?" {
        fatal!(t, "helper's message from the session: {to_helper}");
    }
    let ev = w.events_text(&ws.session_id);
    if ev.matches(r#""message_sent""#).count() != 2 || !ev.contains(r#""to_name": "helper""#) {
        fatal!(t, "the session records what it wrote: {ev}");
    }
    w.cli_as(other, secs(30), &["message", "ack", text(&to_helper["id"])]);

    // --- Another agent's message waits for a turn of its own -----------------
    let asks = || {
        let (q, _) = w.start_session(secs(30), &["--prompt", "ask Color|Which color?|Red,Blue\nsay done"]);
        slowly(t, secs(30), "the question", || w.get(&q.session_id).status == "waiting_input");
        q.session_id
    };
    let q = &asks();
    sent(other, secs(30), &["--to", q, "--message", "say from helper"], "queued");
    let g = w.get(q);
    if g.status != "waiting_input" {
        fatal!(t, "another agent's message must not answer the question: {g:?}");
    }
    let r = w.cli(secs(30), &["session", "answer", q, "--choose", "1"]);
    if r.code != 0 {
        fatal!(t, "answer: {r:?}");
    }
    // Bot's turn ends, then helper's runs: its news goes to helper.
    let mut news = Value::Null;
    slowly(t, MINUTE, "helper's news", || {
        let of = |m: &Value| m["news"]["session_id"] == **q && m["news"]["kind"] == "turn_done";
        news = inbox(other).into_iter().rfind(of).unwrap_or_default();
        !news.is_null()
    });
    if news["news"]["result"] != "from helper" {
        fatal!(t, "helper's turn: {news}");
    }
    let ev = w.events_text(q);
    for want in [r#""message_received""#, r#""from_name": "helper""#, r#""delivered": "queued""#] {
        if !ev.contains(want) {
            fatal!(t, "the session records helper's message, no {want}: {ev}");
        }
    }

    // --- An offline machine: the message waits for it ------------------------
    // Also another agent's message that waits for a turn of its own: it
    // outlasts the restart. The machine comes back paused, and keeps what
    // waits at the post office until it resumes.
    let q2 = &asks();
    sent(other, secs(30), &["--to", q2, "--message", "say after the restart"], "queued");
    let pause = |paused: bool| {
        let machine_id = w.machine_id.clone();
        let req = lv1::SetMachinePausedRequest { machine_id, paused, ..Default::default() };
        w.app().set_machine_paused(req).or_fatal(t, "pause the machine");
    };
    pause(true);
    w.owner().stop();
    eventually(t, secs(30), "the machine offline", || w.cli(secs(30), &["project", "list"]).stdout.contains("offline"));
    let notes = join(&[&w.tmp, "notes.txt"]);
    write(t, &notes, "x");
    let (_, r) = w.send_message(bot, secs(30), &["--to", id, "-f", &notes, "--message", "say with a file"]);
    if r.code != 4 {
        fatal!(t, "files to an offline machine: {r:?}");
    }
    let d = sent(bot, secs(30), &["--to", id, "--message", "say while you were away"], "queued");
    if !text(&d["message"]["expect"]).contains("offline") {
        fatal!(t, "to an offline machine: {d}");
    }
    w.start_owner();
    w.connect_app();
    machine_online(&w);
    std::thread::sleep(secs(3));
    let st = w.message_state(bot, text(&d["message"]["id"]));
    if st != "taken" {
        fatal!(t, "a message to a paused machine: {st}");
    }
    pause(false);
    slowly(t, secs(30), "the turn the waiting message started", || w.get(id).result == "while you were away");
    slowly(t, secs(30), "helper's turn after the restart", || w.get(q2).result == "after the restart");

    // --- Archived: refused at once --------------------------------------------
    let r = w.cli(secs(30), &["session", "archive", id]);
    if r.code != 0 {
        fatal!(t, "archive: {r:?}");
    }
    let (d, r) = w.send_message(bot, secs(30), &["--to", id, "--message", "say no"]);
    if d["ok"] == true || r.code != 2 || d["error"]["kind"] != "invalid_state" {
        fatal!(t, "to an archived session: {r:?}");
    }
}

/// Plays a Claude Code conversation's inbox socket at path; the lines
/// posted to it.
#[track_caller]
fn claude_inbox(t: &T, path: &str) -> Arc<Mutex<Vec<String>>> {
    use tokio::io::AsyncReadExt;
    let listen = local::block(async { aide_local::listen(path).map_err(|e| e.to_string()) });
    let listener = listen.or_fatal(t, "Claude Code's inbox");
    let lines = Arc::new(Mutex::new(vec![]));
    let kept = lines.clone();
    let accepts = local::spawn(async move {
        while let Ok(mut c) = listener.accept().await {
            let mut said = String::new();
            let _ = c.read_to_string(&mut said).await;
            kept.lock().unwrap().extend(said.trim().split('\n').map(str::to_string));
        }
    });
    t.cleanup(move || accepts.abort());
    lines
}

/// Claude Code and Codex on the user's computer take their messages through
/// their hooks: each conversation gets the news and replies of what it
/// started or wrote, Claude Code between tool calls and while idle through
/// its inbox socket, Codex when a turn would end. A message addressed to no
/// conversation is only counted.
pub fn TestAgentsOnAComputer(t: &T) {
    t.unix_only("it reads processes with ps");
    let w = OwnerMac::fake(t);
    let helper = &w.add_agent("helper", None);
    let context = |v: &Value| text(&v["hookSpecificOutput"]["additionalContext"]).to_string();
    let waiting = || list(&w.list_messages(&w.cli_env)["messages"]).to_vec();

    // --- Claude Code --------------------------------------------------------
    let socket = join(&[&program::short_temp(t), "inbox.sock"]);
    let inbox = claude_inbox(t, &socket);
    let posted = || inbox.lock().unwrap().clone();
    let env_file = join(&[&w.tmp, "claude-env"]);
    let claude_env = strings(&[
        &format!("CLAUDE_ENV_FILE={env_file}"),
        &format!("CLAUDE_CODE_MESSAGING_SOCKET={socket}"),
        "CLAUDE_CODE_MESSAGING_TOKEN=tok-1",
    ]);
    let start = json!({"session_id": "conv-1", "hook_event_name": "SessionStart", "source": "startup"});
    let said = context(&w.hook(&claude_env, "claude", &start));
    if !said.contains("connected to Aide as bot") || !said.contains("conv-1") {
        fatal!(t, "SessionStart's context: {said}");
    }
    let b = read(t, &env_file);
    if !b.contains(r#"export AIDE_AS="conv-1""#) {
        fatal!(t, "the conversation's environment: {b:?}");
    }
    let pid_file = join(&[&w.tmp, "agent", "watch-conv-1.pid"]);
    eventually(t, secs(10), "the watch running", || exists(&pid_file));

    // A session this conversation starts: its news comes back to it.
    let conv = concat(&w.cli_env, &["AIDE_AS=conv-1"]);
    let start = |prompt: &str| {
        let r = w.cli_as(&conv, secs(30), &["session", "start", "--project", "demo", "--prompt", prompt]);
        if r.code != 0 {
            fatal!(t, "start: {r:?}");
        }
    };
    start("say the build is green");
    slowly(t, MINUTE, "the news in Claude Code's inbox", || posted().len() >= 2);
    let got: Vec<Value> = posted()[..2].iter().map(|l| serde_json::from_str(l).unwrap_or_default()).collect();
    if got[0] != json!({"type": "auth", "token": "tok-1"}) {
        fatal!(t, "the auth line: {}", got[0]);
    }
    let content = text(&got[1]["message"]["content"]);
    if got[1]["type"] != "user" || !content.contains("<aide-message") || !content.contains("the build is green") {
        fatal!(t, "what the watch posted: {}", got[1]);
    }
    let l = waiting();
    if !l.is_empty() {
        fatal!(t, "a delivered message must be acknowledged: {l:?}");
    }
    // What the session writes to the agent that started it comes back to
    // the conversation too.
    start("message |the tests pass");
    let has = |what: &str| posted().iter().any(|p| p.contains(what));
    slowly(t, MINUTE, "the session's message in Claude Code's inbox", || has("the tests pass"));
    // And the news of that turn's end, which says it sent that message: it
    // comes a moment after the message, and must not count as one pushed below.
    slowly(t, MINUTE, "the news of the turn that sent it", || has("Sent msg_"));
    eventually(t, secs(30), "the inbox empty", || waiting().is_empty());
    // One addressed to no conversation is only counted, and the watch
    // waits for the next one instead of fetching it again and again.
    let posts = posted().len();
    let send = |env: &[String], to: &str, message: &str| {
        let (d, r) = w.send_message(env, secs(30), &["--to", to, "--message", message]);
        if d["ok"] != true {
            fatal!(t, "message to {to}: {r:?}");
        }
    };
    send(helper, "bot", "for whoever reads it");
    std::thread::sleep(secs(2));
    if posted().len() != posts {
        fatal!(t, "a message to no conversation was pushed: {:?}", posted());
    }
    let pid = read(t, &pid_file).trim().to_string();
    let before = cpu_time(t, &pid);
    std::thread::sleep(secs(3));
    let used = cpu_time(t, &pid).saturating_sub(before);
    if used > millis(300) {
        fatal!(t, "the watch used {used:?} of CPU in 3s with a message it leaves waiting");
    }
    let submit = json!({"session_id": "conv-1", "hook_event_name": "UserPromptSubmit"});
    let said = context(&w.hook(&claude_env, "claude", &submit));
    if !said.contains("1 message(s) addressed to no conversation") {
        fatal!(t, "UserPromptSubmit's note: {said:?}");
    }
    // The conversation ends: so does its watch.
    let _ = std::fs::remove_file(&socket);
    eventually(t, secs(20), "the watch gone", || !exists(&pid_file));

    // --- Codex: when a turn would end --------------------------------------
    let codex = |event: Value| w.hook(&[], "codex", &event);
    let said = context(&codex(json!({"session_id": "thr-1", "hook_event_name": "SessionStart"})));
    if !said.contains("--as thr-1") {
        fatal!(t, "Codex's SessionStart context: {said:?}");
    }
    // More than a page of others' messages wait ahead of the
    // conversation's own: the hooks still find it.
    let helper2 = &w.add_agent("helper2", None);
    for i in 0..53 {
        // At most 30 an hour from one agent to another.
        send(if i >= 27 { helper2 } else { helper }, "bot", &format!("for whoever reads it, {i}"));
    }
    send(helper, &format!("{}/thr-1", w.contact_address(helper, "bot")), "your review is done");
    let stop =
        |active: bool| codex(json!({"session_id": "thr-1", "hook_event_name": "Stop", "stop_hook_active": active}));
    let v = stop(false);
    if v["decision"] != "block" || !text(&v["reason"]).contains("your review is done") {
        fatal!(t, "Codex's Stop: {v}");
    }
    let v = stop(true);
    if !v.is_null() {
        fatal!(t, "a Stop already continued must let the turn end: {v}");
    }

    // --- Aide's own sessions --------------------------------------------
    // Their coding agents are told so, and the hooks the user installed
    // for Claude Code on this computer leave them alone: their machine gives
    // them their messages.
    let (es, r) = w.start_session(secs(30), &["--wait", "--prompt", "env AIDE_SESSION"]);
    let its = format!("AIDE_SESSION={}", es.session_id);
    if r.code != 0 || es.result != its {
        fatal!(t, "a session's coding agent: {r:?}");
    }
    let start = json!({"session_id": "conv-2", "hook_event_name": "SessionStart", "source": "startup"});
    let v = w.hook(&concat(&claude_env, &[its]), "claude", &start);
    if !v.is_null() {
        fatal!(t, "the hook in an Aide session: {v}");
    }

    // --- Installing the hooks ------------------------------------------------
    let home = t.temp_dir();
    let settings = join(&[&home, ".claude", "settings.json"]);
    let own = r#"{"model": "opus", "hooks": {"Stop": [{"hooks": [{"type": "command", "command": "say done"}]}]}}"#;
    write(t, &settings, own);
    for _ in 0..2 {
        let env = concat(&w.cli_env, &[format!("HOME={home}")]);
        let r = w.cli_as(&env, secs(30), &["message", "hook", "claude", "--install"]);
        if r.code != 0 {
            fatal!(t, "install: {r:?}");
        }
    }
    let b = read(t, &settings);
    let v: Value = serde_json::from_str(&b).or_fatal(t, &b);
    let (stops, starts) = (list(&v["hooks"]["Stop"]), list(&v["hooks"]["SessionStart"]));
    if v["model"] != "opus"
        || stops.len() != 2
        || stops[0]["hooks"][0]["command"] != "say done"
        || starts.len() != 1
        || !text(&starts[0]["hooks"][0]["command"]).ends_with(" message hook claude")
    {
        fatal!(t, "the settings after installing twice: {b}");
    }
    if !b.starts_with("{\n  \"model\"") {
        fatal!(t, "the settings' own keys must keep their place: {b}");
    }
}

/// The CPU time a process has used so far.
#[track_caller]
fn cpu_time(t: &T, pid: &str) -> Duration {
    let r = run(t, NO_ENV, secs(10), "ps", &["-o", "time=", "-p", pid]);
    if r.code != 0 {
        fatal!(t, "ps: {r:?}");
    }
    // [[dd-]hh:]mm:ss.ss on macOS, [dd-]hh:mm:ss on Linux
    r.stdout.trim().split(':').fold(Duration::ZERO, |d, p| {
        let p = p.rsplit('-').next().unwrap_or(p);
        d * 60 + Duration::from_secs_f64(p.parse().unwrap_or(0.0))
    })
}

/// An agent with an endpoint of its own asks for its doorbell with the
/// webhook and its key (工单 #228, #229), the key read from a file so its
/// model never sees it. The request waits in the owner's apps, the key shown
/// only masked; the owner approves it as it is, and the relay rings it with
/// the key. A webhook that stops answering shows as failing, where the
/// relay's way stopped; a request that can't work says why as it is made and
/// opened.
pub fn TestWakeRequest(t: &T) {
    let w = with_webhooks(t);
    let hermes = &w.add_agent("hermes", None);
    machine_online(&w);
    const KEY: &str = "Bearer hermes-doorbell-0123456789";
    // Its endpoint checks Standard Webhooks signatures with a secret of its
    // own (工单 #231: Hermes's webhook does): the agent gives it, and the
    // first ring passes.
    const SECRET: &[u8] = b"hermes-signing-secret-0123456789";
    let dir = t.temp_dir();
    let (key_file, secret_file) = (join(&[&dir, "doorbell.key"]), join(&[&dir, "doorbell.secret"]));
    write(t, &key_file, format!("{KEY}\n"));
    write(t, &secret_file, format!("whsec_{}\n", STANDARD.encode(SECRET)));
    let (tx, rings): (_, Receiver<String>) = channel();
    let endpoint = Server::start(t, move |q| {
        if q.header("authorization") != KEY || q.header("webhook-signature") != signature(SECRET, &q) {
            return 401;
        }
        let _ = tx.send(text(&q.json()["type"]).into());
        200
    });
    let doorbell = format!("{}/aide/doorbell", endpoint.url);

    let args = ["message", "wake", "--url", &doorbell, "--authorization-file", &key_file];
    let args = concat(&args, &["--signing-secret-file", &secret_file, "-o", "json"]);
    let r = w.cli_as(hermes, secs(30), &args);
    let asked = r.json();
    let (link, page, tell) = (text(&asked["wake"]["link"]), text(&asked["wake"]["page"]), text(&asked["tell_owner"]));
    if r.code != 0
        || link.is_empty()
        || page.is_empty()
        || !list(&asked["wake"]["problems"]).is_empty()
        || !tell.contains("approve")
        || !tell.contains(page)
    {
        fatal!(t, "message wake: {r:?}");
    }
    // The relay's page, a link any chat makes clickable, opens the app's link.
    let a = get(t, page);
    if a.status != 200 || !a.text().contains(link) || !a.text().contains("需要你") {
        fatal!(t, "the wake page: {} {}", a.status, a.text());
    }
    // It waits in the owner's apps: the webhook as given, the key masked.
    let hermes_id = w.contact_address(&w.cli_env, "hermes");
    let requests = || w.app().list_wake_requests(Default::default()).or_fatal(t, "ListWakeRequests").requests;
    let reqs = requests();
    if reqs.len() != 1 {
        fatal!(t, "ListWakeRequests: {reqs:?}");
    }
    let q = &reqs[0];
    if q.client_id != hermes_id
        || q.url != doorbell
        || !q.authorization_hint.contains("sha256 ")
        || q.authorization_hint.contains("0123456789")
        || !q.problems.is_empty()
        || !q.signing_secret_hint.starts_with("sha256 ")
    {
        fatal!(t, "the request: {q:?}");
    }
    let req = lv1::OpenWakeLinkRequest { request_id: q.request_id.clone(), ..Default::default() };
    let o = w.app().open_wake_link(req);
    if !o.as_ref().is_ok_and(|o| o.url == q.url && o.authorization_hint == q.authorization_hint) {
        fatal!(t, "OpenWakeLink by its request: {o:?}");
    }
    // Approved as it is: nothing typed.
    let approve = |q: &lv1::WakeRequest| {
        w.app().set_wake(lv1::SetWakeRequest { request_id: q.request_id.clone(), ..Default::default() })
    };
    let set = approve(q);
    if !set.as_ref().is_ok_and(|s| s.check.ok && s.wake.state == "on" && s.signing_secret.is_empty()) {
        fatal!(t, "SetWake by its request (signed with the endpoint's secret, none made): {set:?}");
    }
    let got = rings.recv_timeout(secs(30)).or_fatal(t, "the relay's check");
    if got != "aide.check" {
        fatal!(t, "the relay's check: {got:?}");
    }
    let reqs = requests();
    if !reqs.is_empty() {
        fatal!(t, "an approved request still waits: {reqs:?}");
    }

    // The endpoint goes away: the doorbell still rings, and shows failing,
    // where the relay's ring stopped.
    drop(endpoint);
    let r = w.cli_as(hermes, secs(30), &["session", "start", "--project", "demo", "--prompt", "say built"]);
    if r.code != 0 {
        fatal!(t, "start: {r:?}");
    }
    eventually(t, secs(90), "the doorbell showing failing", || {
        let req = lv1::ListWakesRequest { client_id: hermes_id.clone(), ..Default::default() };
        let l = w.app().list_wakes(req).unwrap_or_default().wakes;
        l.len() == 1
            && l[0].state == "failing"
            && l[0].step == "connect"
            && l[0].failures > 0
            && l[0].reason.contains("relay")
    });

    // A request that can't work says so to the agent, and to the owner as it
    // opens.
    let args = ["message", "wake", "--as", "ops", "--url", "https://user:pw@example.com/hook", "-o", "json"];
    let r = w.cli_as(hermes, secs(30), &args);
    let asked = r.json();
    let problems = list(&asked["wake"]["problems"]);
    if r.code != 0 || problems.len() != 1 || !text(&problems[0]).contains("Authorization") {
        fatal!(t, "a webhook with credentials in it: {r:?}");
    }
    let reqs = requests();
    if reqs.len() != 1 || reqs[0].problems.len() != 1 || reqs[0].problems[0].code != "credentials_in_url" {
        fatal!(t, "the request with a problem: {reqs:?}");
    }
    if approve(&reqs[0]).is_ok() {
        fatal!(t, "a request that can't work was set up");
    }
    kept_secret(&w, "0123456789");
}
