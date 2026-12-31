//! Aide with the real DeepSeek Harness: AIDE_REAL_DSH names its dsh command
//! (`npm install @deepseek-ai/dsh`). It runs in a DSH home of its own, and a
//! stand-in answers for DeepSeek's API. CI runs these daily on DSH's latest
//! release (ci.yml, dsh-latest).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

use aide_e2e::dsh::{bridge_file, dsh_home};
use aide_e2e::http::{Answer, Request, Server};
use aide_e2e::*;
use aide_machine::dshbridge::{Bridge, BridgeErr, Queue, Selections, dial_bridge};
use aide_provider::acp::dshnative;

use super::dshmodels::lists;

struct Dsh {
    host: Option<Arc<Proc>>,
    /// Its dsh command.
    dsh: String,
    home: String,
    /// What aided, and DSH, have in their environment for it.
    env: Vec<String>,
}

impl Dsh {
    /// It with a home of its own; the end of a test that has none.
    fn new(t: &T) -> Dsh {
        let Some(dsh) = env("AIDE_REAL_DSH") else {
            t.skip("real DeepSeek Harness only: AIDE_REAL_DSH=<its dsh command>")
        };
        let home = dsh_home(t);
        let env = vec![format!("DSH_HOME={home}"), "DSH_TELEMETRY_DISABLED=1".into()];
        Dsh { host: None, dsh, home, env }
    }

    /// `new`, with api answering for DeepSeek.
    fn asking(t: &T, api: &Server) -> Dsh {
        let mut d = Dsh::new(t);
        d.env.push(format!("DEEPSEEK_BASE_URL={}", api.url));
        d
    }

    fn with(mut self, env: &[&str]) -> Dsh {
        self.env.extend(strings(env));
        self
    }

    /// Has DSH keep these keys where its app keeps those its owner types in:
    /// its credentials store, not the environment.
    fn stores(&self, t: &T, keys: &[(&str, &str)]) {
        let refs: String = keys.iter().map(|(name, key)| format!("  {name}: {key}\n")).collect();
        let store = join(&[&self.home, ".credentials.yaml"]);
        write(t, &store, format!("version: 1\nrefs:\n{refs}"));
        #[cfg(unix)] // DSH reads none that others can read
        std::fs::set_permissions(&store, std::os::unix::fs::PermissionsExt::from_mode(0o600)).or_fatal(t, &store);
    }

    fn mac(&self, t: &T) -> OwnerMac {
        let own = [format!("AIDE_DEEPSEEK_BIN={}", self.dsh), format!("PATH={}", env("PATH").unwrap_or_default())];
        OwnerMac::with_agents(t, &concat(&self.env, &own), &["deepseek"])
    }

    /// Its Host running, with the Aide plugin as aided packs it, and a Mac
    /// whose DSH sessions run there. The Host is DSH's web profile: the
    /// desktop one runs only in DSH Desktop.
    fn hosted(self, t: &T) -> (Dsh, OwnerMac) {
        let d = self.with(&["DEEPSEEK_API_KEY=sk-test"]);
        let pkg = join(&[&d.home, "aide-dsh-bridge.tgz"]);
        write(t, &pkg, aide_machine::dshbridgeinstall::tarball().or_fatal(t, "the plugin"));
        let r = run(t, &d.env, 2 * MINUTE, &d.dsh, &["plugin", "--profile", "web", "add", &pkg]);
        r.must(t, "DSH installs the plugin", 0, &[]);
        let host = start(t, "DSH", &d.env, &d.dsh, &["--profile", "web", "--no-open", "--port", "0"]);
        host.told_on_failure(t);
        eventually(t, secs(30), "the plugin answering", || exists(&bridge_file(&d.home)));
        let mut d = d.with(&["AIDE_DSH_DESKTOP_APP=DSH Desktop e2e none"]);
        d.host = Some(host);
        let w = d.mac(t);
        (d, w)
    }

    /// What the user, and whether each turn ended, in DSH's own record of a
    /// session.
    fn record(&self, id: &str) -> (mv1::DSHSession, Vec<EventKind>) {
        let (s, events) = dshnative::read(&self.home, id).unwrap_or_default();
        (s, events.unwrap_or_default().into_iter().filter_map(|e| e.kind).collect())
    }

    /// The permission preset DSH records for a session (its projection
    /// cache).
    fn preset(&self, t: &T, id: &str) -> String {
        let file = join(&[&self.home, "storages", "session_projcache", "sessions", &format!("{id}.json")]);
        let c: Value = serde_json::from_str(&read(t, &file)).or_fatal(t, &file);
        text(&c["record"]["rows"]["permissions"]["val"]["preset"]).into()
    }
}

/// The Aide plugin in the real DSH: DSH's plugin manager takes it (its
/// engines.dsh allows this DSH), its Host loads it, a session of Aide's runs
/// in that Host and goes on there, what DSH wrote of it reads back, and
/// archived in Aide it is archived in DSH.
pub fn TestRealDSHBridge(t: &T) {
    let api = Server::start(t, deepseek);
    let (d, w) = Dsh::asking(t, &api).hosted(t);
    let s = w.run_session(MINUTE, &["--agent", "deepseek", "--title", "In the real one", "--prompt", "hello"]);
    if s.result.is_empty() {
        fatal!(t, "a session in DSH's Host: {s:?}");
    }
    w.turn(&s.session_id, "and again");
    eventually(t, secs(20), "DSH's own record of both turns, read back", || {
        let (kept, events) = d.record(&s.agent_session_id);
        let turns = events.iter().filter(|e| matches!(e, EventKind::TurnCompleted(_))).count();
        kept.error.is_empty() && kept.title == "In the real one" && turns == 2
    });
    w.cli_ok(MINUTE, &["session", "archive", &s.session_id]);
    eventually(t, secs(40), "it archived in DSH", || {
        dshnative::archived_state(&d.home).is_some_and(|a| a.contains_key(&s.agent_session_id))
    });
}

/// A session's queue in DSH, as aided asks the plugin for it.
struct Waiting<'a> {
    t: &'a T,
    b: Bridge,
    id: String,
    sent: usize,
}

impl Waiting<'_> {
    fn now(&mut self) -> Queue {
        block(self.b.queue(secs(30), &self.id)).or_fatal(self.t, "the queue")
    }

    fn send(&mut self, steer: bool, text: &str) {
        self.sent += 1;
        let (id, sel) = (format!("aide-queue-{}", self.sent), Selections::default());
        let steered = block(self.b.prompt(secs(30), &self.id, &id, text, &sel, &[], steer));
        if steered.or_fatal(self.t, text) != steer {
            fatal!(self.t, "{text:?}, sent to steer: {steer}, went elsewhere");
        }
    }

    fn change(&mut self, id: &str, action: &str, words: &str) -> Result<Queue, BridgeErr> {
        block(self.b.change_queue(secs(30), &self.id, id, action, words))
    }

    /// The id of what waits with these words.
    fn id_of(&mut self, text: &str) -> String {
        let q = self.now();
        q.items.iter().find(|i| i.text == text).or_fatal(self.t, format_args!("{text:?} does not wait")).id.clone()
    }

    fn check(&self, when: &str, q: &Queue, steering: &[&str], waiting: &[&str], running: bool) {
        let texts = |in_turn| -> Vec<&str> {
            q.items.iter().filter(|i| i.steering == in_turn).map(|i| i.text.as_str()).collect()
        };
        if texts(true) != steering || texts(false) != waiting || q.running != running {
            fatal!(self.t, "{when}: {q:?}, want {steering:?} in the turn, {waiting:?} waiting, running {running}");
        }
    }
}

/// A message steered into a turn that runs in the real DSH, and what waits
/// there listed, changed, sent now, taken back, and kept over a stop, as the
/// plugin does each for aided (docs/dsh-takeover.md, section 7.7).
pub fn TestRealDSHQueue(t: &T) {
    let hold = Arc::new(AtomicBool::new(false));
    let held = hold.clone();
    let api = Server::start(t, move |q| {
        while held.load(Ordering::SeqCst) {
            std::thread::sleep(millis(20));
        }
        deepseek(q)
    });
    let (d, w) = Dsh::asking(t, &api).hosted(t);
    let s = w.run_session(MINUTE, &["--agent", "deepseek", "--title", "Queued", "--prompt", "hello"]);
    let b = block(dial_bridge(&d.home, secs(30))).or_fatal(t, "the plugin");
    let mut q = Waiting { t, b, id: s.agent_session_id.clone(), sent: 0 };

    hold.store(true, Ordering::SeqCst);
    q.send(false, "the turn");
    eventually(t, secs(20), "its turn running", || {
        let now = q.now();
        now.running && now.items.is_empty()
    });
    q.send(true, "into it");
    for text in ["to change", "to send now", "to take back"] {
        q.send(false, text);
    }
    let now = q.now();
    q.check("sent", &now, &["into it"], &["to change", "to send now", "to take back"], true);
    let back = q.id_of("to take back");
    let now = q.change(&back, "remove", "").or_fatal(t, "take one back");
    q.check("taken back", &now, &["into it"], &["to change", "to send now"], true);
    match q.change(&back, "remove", "") {
        Err(e) if e.code() == "not-found" => {}
        other => fatal!(t, "one taken back already: {other:?}"),
    }
    let id = q.id_of("to change");
    let now = q.change(&id, "edit", "changed").or_fatal(t, "change one");
    q.check("changed", &now, &["into it"], &["changed", "to send now"], true);
    let id = q.id_of("to send now");
    let now = q.change(&id, "send", "").or_fatal(t, "send one now");
    q.check("sent now", &now, &["into it", "to send now"], &["changed"], true);

    block(q.b.cancel(secs(30), &q.id)).or_fatal(t, "stop the turn");
    eventually(t, secs(20), "the turn stopped", || !q.now().running);
    let now = q.now();
    q.check("stopped", &now, &["into it", "to send now"], &["changed"], false);
    hold.store(false, Ordering::SeqCst);
    let id = q.id_of("changed");
    q.change(&id, "send", "").or_fatal(t, "send the last");
    eventually(t, secs(30), "all that waited taken up, once each", || {
        let now = q.now();
        if now.running || !now.items.is_empty() {
            return false;
        }
        let events = d.record(&s.agent_session_id).1.into_iter();
        let mut said: Vec<String> = events
            .filter_map(|e| match e {
                EventKind::UserMessage(u) => Some(u.text),
                _ => None,
            })
            .collect();
        said.sort();
        said == ["changed", "hello", "into it", "the turn", "to send now"]
    });
}

/// TestDSHPermissionPresets with the real DSH. The owner's own DSH
/// configuration (here a preset of their own, and their default for new
/// sessions) is respected and never written. Each session's preset is
/// checked in DSH's own records of the session.
pub fn TestRealDSHPermissionPresets(t: &T) {
    let api = Server::start(t, deepseek);
    let d = Dsh::asking(t, &api).with(&["DEEPSEEK_API_KEY=sk-test"]);
    let own = "\
- id: permission
  config:
    presets:
      read-only: {sandbox: read-only, approval: ask}
      workspace-write: {sandbox: workspace-write, approval: ask}
      danger-full-access: {sandbox: danger-full-access, approval: never}
      review: {sandbox: read-only, approval: never, name: Review}
    defaultPreset: danger-full-access
";
    let config = join(&[&d.home, "cordis.patch.yml"]);
    write(t, &config, own);
    let w = d.mac(t);

    let l = w.agent_list("deepseek");
    let modes = list(&l["modes"]);
    if modes.len() != 4 || modes[3]["name"] != "Review" || l["default_mode"] != "danger-full-access" {
        fatal!(t, "agent list: {l}");
    }
    let started = ["read-only", "workspace-write", "review", ""].map(|mode| {
        let mut args = vec!["--agent", "deepseek", "--prompt", "WRITE out.txt"];
        if !mode.is_empty() {
            args.extend(["--mode", mode]);
        }
        let (s, r) = w.start_session(MINUTE, &args);
        r.must(t, format_args!("start {mode:?}"), 0, &[]);
        (mode, s.session_id)
    });
    for (mode, id) in &started {
        eventually(t, 2 * MINUTE, &format!("session {mode} done"), || w.get(id).status == "idle");
        let s = w.get(id);
        let says = match *mode {
            "read-only" | "review" => "denied under read-only mode",
            _ => "Created file",
        };
        if !s.result.contains(says) {
            t.error(format_args!("{mode:?}: {s:?}"));
        }
        let (preset, want) =
            (d.preset(t, &s.agent_session_id), if mode.is_empty() { "danger-full-access" } else { mode });
        if preset != want {
            t.error(format_args!("{mode:?}: DSH records preset {preset:?}"));
        }
    }
    // Resumed by a new dsh process (aided restarted), a session keeps its
    // preset.
    w.restart_owner(false);
    let s = w.turn(&started[0].1, "WRITE again.txt");
    if !s.result.contains("denied under read-only mode") || d.preset(t, &s.agent_session_id) != "read-only" {
        fatal!(t, "resumed: {s:?}");
    }
    unchanged(t, &config, own);
}

/// A gateway of the owner's own at url, as the DSH settings page writes it
/// into the desktop profile: the DSH app's, which the command does not boot.
/// Its file, and what that says.
fn own_gateway(t: &T, d: &Dsh, url: &str) -> (String, String) {
    let desktop = join(&[&d.home, "profiles", "desktop", "cordis.patch.yml"]);
    let own = format!(
        "\
- id: llm-pi-ai
  config:
    providers:
      gw-test:
        displayName: GW Test
        apiKeyEnv: GW_TEST_KEY
        api: openai-completions
        baseURL: {url}/v1
        models:
          - id: gw-think
            name: GW Think
            contextWindow: 131072
"
    );
    write(t, &desktop, &own);
    (desktop, own)
}

fn unchanged(t: &T, file: &str, own: &str) {
    let now = read(t, file);
    if now != own {
        fatal!(t, "the owner's DSH configuration changed:\n{now}");
    }
}

/// TestDSHModelsBeforeASession with the real DSH, whose desktop profile has
/// a gateway of the owner's (工单 #129): DeepSeek's models and the gateway's
/// are listed before any session, and the probe leaves nothing in the
/// owner's DSH: no session, no projection, no configuration written.
pub fn TestRealDSHModelsBeforeASession(t: &T) {
    models(t, Dsh::new(t).with(&["DEEPSEEK_API_KEY=sk-test", "GW_TEST_KEY=sk-gw"]));
}

/// The same with the keys in DSH's credentials store (工单 #129 返修). DSH
/// answers a probe's session/new before that store has loaded; the gateway's
/// models were missing, and the default model was listed alone.
pub fn TestRealDSHModelsKeysStored(t: &T) {
    let d = Dsh::new(t);
    d.stores(t, &[("DEEPSEEK_API_KEY", "sk-test"), ("GW_TEST_KEY", "sk-gw")]);
    models(t, d);
}

fn models(t: &T, d: Dsh) {
    let (desktop, own) = own_gateway(t, &d, "https://gateway.example.com");
    lists(&d.mac(t), ["DeepSeek API · deepseek-v4-flash", "GW Test · gw-think"]);
    // Nothing of the probe in the owner's DSH: its sessions and their
    // projections are where they were (none).
    for dir in [join(&[&d.home, "sessions"]), join(&[&d.home, "storages", "session_projcache", "sessions"])] {
        let left = files(&dir);
        if !left.is_empty() {
            fatal!(t, "the probe left a session in the owner's DSH: {left:?}");
        }
    }
    unchanged(t, &desktop, &own);
}

/// The files somewhere under dir.
fn files(dir: &str) -> Vec<String> {
    let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
    let below = entries.map(|e| (e.path().to_string_lossy().into_owned(), e.path().is_dir()));
    below.flat_map(|(path, is_dir)| if is_dir { files(&path) } else { vec![path] }).collect()
}

/// Aide's sessions, in DSH's acp profile, offer the model of the owner's own
/// gateway, which the desktop profile has, beside DeepSeek's (工单 #129), and
/// a session on it runs its turn on the gateway, with the key DSH resolves
/// for it. Neither profile's configuration is written.
pub fn TestRealDSHDesktopProviders(t: &T) {
    let asked: Arc<Mutex<Vec<String>>> = Arc::default(); // the model and key of each request
    let had = asked.clone();
    let gateway = Server::start(t, move |q| {
        if !q.path.ends_with("/chat/completions") {
            return Answer::from(404);
        }
        let model = q.json()["model"].clone();
        had.lock().unwrap().push(format!("{} {}", text(&model), q.header("authorization")));
        let chunk = |delta: Value, finish: Value| {
            let choice = json!({"index": 0, "delta": delta, "finish_reason": finish});
            let of = json!({"id": "c1", "object": "chat.completion.chunk", "model": model, "choices": [choice]});
            format!("data: {of}\n\n")
        };
        let said = chunk(json!({"role": "assistant", "content": "answered by the gateway"}), Value::Null);
        event_stream(said + &chunk(json!({}), json!("stop")) + "data: [DONE]\n\n")
    });
    let api = Server::start(t, deepseek);
    let d = Dsh::asking(t, &api).with(&["DEEPSEEK_API_KEY=sk-test", "GW_TEST_KEY=sk-gw"]);
    let (desktop, own) = own_gateway(t, &d, &gateway.url);
    let w = d.mac(t);

    // A first session, on DSH's own default: what the agent offers is known
    // after it. Named as every model is (工单 #99): the provider, then the
    // model's own id.
    w.run_session(MINUTE, &["--agent", "deepseek", "--prompt", "hello"]);
    let l = w.agent_list("deepseek");
    let named = |name: &str| list(&l["models"]).iter().find(|m| m["name"] == name);
    let (Some(model), Some(_)) = (named("GW Test · gw-think"), named("DeepSeek API · deepseek-v4-flash")) else {
        fatal!(t, "the desktop profile's gateway is not offered beside DeepSeek's: {l}")
    };
    let model = text(&model["id"]);
    let s = w.run_session(2 * MINUTE, &["--agent", "deepseek", "--model", model, "--prompt", "hello gateway"]);
    if !s.result.contains("answered by the gateway") {
        fatal!(t, "session on the gateway: {s:?}");
    }
    let asked = asked.lock().unwrap();
    if asked.last().map(String::as_str) != Some("gw-think Bearer sk-gw") {
        fatal!(t, "the gateway had: {asked:?}");
    }
    unchanged(t, &desktop, &own);
    let acp = read(t, &join(&[&d.home, "profiles", "acp", "cordis.patch.yml"]));
    if acp.contains("gw-test") {
        fatal!(t, "the acp profile's own layer was written:\n{acp}");
    }
}

/// With DeepSeek's key in DSH's credentials store, a session resumed by a
/// new dsh process runs its next turn (工单 #172: on an owner's machine a
/// resumed session failed at once, "llm-deepseek" missing its credentials).
pub fn TestRealDSHResumeKeysStored(t: &T) {
    let api = Server::start(t, deepseek);
    let d = Dsh::asking(t, &api);
    d.stores(t, &[("DEEPSEEK_API_KEY", "sk-test")]);
    let w = d.mac(t);
    let first = w.run_session(2 * MINUTE, &["--agent", "deepseek", "--prompt", "WRITE out.txt"]);
    let wrote = |what: &str, s: &SessionJson| {
        if !s.result.contains("Created file") {
            fatal!(t, "{what}: {s:?}");
        }
    };
    wrote("first turn", &first);
    for i in 0..3 {
        w.restart_owner(false); // each resume is a new dsh process
        wrote(&format!("resumed ({i})"), &w.turn(&first.session_id, &format!("WRITE again{i}.txt")));
    }
}

/// Answers DSH's requests to DeepSeek: a prompt "WRITE <file>" with DSH's
/// write tool on that file in the session's folder, a tool's result with
/// what it said, anything else with "done".
fn deepseek(q: Request) -> Answer {
    static CWD: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r#"Current working directory: \\"(.*?)\\""#).unwrap());
    let (body, req) = (q.text(), q.json());
    let last = list(&req["messages"]).last().map_or(&[][..], |m| list(&m["content"]));
    let result = last.iter().find(|c| c["type"] == "tool_result");
    let write = last.iter().filter_map(|c| text(&c["text"]).strip_prefix("WRITE ")).next_back();
    let mut stop = "end_turn";
    let run = last.iter().filter_map(|c| text(&c["text"]).strip_prefix("RUN ")).next_back();
    let says = |text: &str| (json!({"type": "text", "text": ""}), json!({"type": "text_delta", "text": text}));
    let (start, delta) = match (result, write, CWD.captures(&body)) {
        (Some(r), ..) => says(&format!("tool: {}", r["content"])),
        (_, Some(file), Some(cwd)) => {
            stop = "tool_use";
            let input = json!({"file_path": join(&[&cwd[1], file.trim()]), "content": "hello\n"});
            let delta = json!({"type": "input_json_delta", "partial_json": input.to_string()});
            (json!({"type": "tool_use", "id": "toolu_1", "name": "write", "input": {}}), delta)
        }
        _ if run.is_some() => {
            stop = "tool_use";
            let input = json!({"command": run, "description": "run it"});
            let delta = json!({"type": "input_json_delta", "partial_json": input.to_string()});
            (json!({"type": "tool_use", "id": "toolu_2", "name": "bash", "input": {}}), delta)
        }
        _ => says("done"),
    };
    let message = json!({"id": "msg_1", "type": "message", "role": "assistant", "model": "m", "content": [],
        "usage": {"input_tokens": 1, "output_tokens": 1}});
    let events = [
        json!({"type": "message_start", "message": message}),
        json!({"type": "content_block_start", "index": 0, "content_block": start}),
        json!({"type": "content_block_delta", "index": 0, "delta": delta}),
        json!({"type": "content_block_stop", "index": 0}),
        json!({"type": "message_delta", "delta": {"stop_reason": stop}, "usage": {"output_tokens": 1}}),
        json!({"type": "message_stop"}),
    ];
    event_stream(events.iter().map(|e| format!("event: {}\ndata: {e}\n\n", text(&e["type"]))).collect())
}

fn event_stream(body: String) -> Answer {
    Answer { headers: vec![("content-type".into(), "text/event-stream".into())], ..Answer::of(200, body) }
}

/// A turn cut short in a tool call (工单 #323): DSH killed or quit under it,
/// or stopped in one of its windows. Aide never has it as done, and says
/// which call's outcome is unknown; once DSH, open again, went on with it by
/// itself (its session-auto-resume, off unless the owner turns it on), the
/// session is done here too, with what it said.
pub fn TestRealDSHTurnCut(t: &T) {
    let turns =
        [("killed", "sleep 21; echo slept"), ("quit", "sleep 22; echo slept"), ("stopped", "sleep 23; echo slept")];
    for (how, command) in turns {
        let api = Server::start(t, deepseek);
        let d = Dsh::asking(t, &api);
        let resume = "- insert:\n    - id: session-auto-resume\n      name: '@deepseek-ai/dsh-session-auto-resume'\n      config:\n        unsettledPolicy: resume\n";
        write(t, &join(&[&d.home, "cordis.patch.yml"]), resume);
        let (d, w) = d.hosted(t);
        let s = w.run_session(MINUTE, &["--agent", "deepseek", "--title", how, "--prompt", "hello"]);
        w.cli_ok(MINUTE, &["session", "send", &s.session_id, "--message", &format!("RUN {command}")]);
        eventually(t, secs(30), "the command running", || {
            d.record(&s.agent_session_id).1.iter().any(|e| matches!(e, EventKind::ToolCall(_)))
        });
        std::thread::sleep(secs(1));
        let host = d.host.as_ref().unwrap();
        match how {
            "killed" => host.kill(),
            "quit" => host.stop(),
            _ => {
                let mut b = block(dial_bridge(&d.home, secs(30))).or_fatal(t, "the plugin");
                block(b.cancel(secs(30), &s.agent_session_id)).or_fatal(t, "stop");
            }
        }
        let kind = if how == "stopped" { "interrupted" } else { "agent_crashed" };
        let mut said = String::new();
        eventually(t, secs(30), &format!("the turn {how}, not done"), || {
            let f = w.get(&s.session_id).last_failure;
            said = f.as_ref().map(|f| f.message.clone()).unwrap_or_default();
            f.is_some_and(|f| f.kind == kind)
        });
        if how == "stopped" {
            continue;
        }
        // Quitting, DSH ends the command itself and logs that: nothing unknown.
        if how == "killed" && (!said.contains(command) || !said.contains("unknown")) {
            fatal!(t, "{how}: what the turn says of its command: {said}");
        }
        std::fs::remove_file(bridge_file(&d.home)).ok();
        let again = start(t, "DSH", &d.env, &d.dsh, &["--profile", "web", "--no-open", "--port", "0"]);
        again.told_on_failure(t);
        eventually(t, MINUTE, "the turn DSH went on with", || {
            let s = w.get(&s.session_id);
            s.status == "idle" && s.last_failure.is_none() && s.all["turns"] == 3
        });
        let events = w.events(&s.session_id);
        let last = |kind: &str| events.iter().rev().find(|e| e["type"] == kind).unwrap_or(&Value::Null);
        if last("turn_started")["woken_by"] != "DSH Desktop" || last("agent_message")["text"] != "done" {
            fatal!(t, "{how}: {events:#?}");
        }
        // Its next message is a turn like any other, and nothing is told twice.
        let (r, out) = w.send(MINUTE, &s.session_id, "hello again");
        if r.all["turns"] != 4 || r.last_failure.is_some() {
            fatal!(t, "{how}, then a message: {r:?} {out:?}");
        }
        again.stop();
    }
}

/// DSH Desktop closed (its Host, here): the session goes on by a DSH of
/// Aide's own, and says so; open again, it is DSH Desktop's from the next
/// message on, and says that too. One conversation throughout (所有者
/// 2026-12-31).
pub fn TestRealDSHByItself(t: &T) {
    let api = Server::start(t, deepseek);
    let d = Dsh::asking(t, &api);
    // The plugin is in DSH Desktop's profile too: it is where aided looks.
    let profile = json!({"dependencies": {"@aide/dsh-bridge": "0.10.1"}});
    write(t, &join(&[&d.home, "profiles", "desktop", "package.json"]), profile.to_string());
    let (d, w) = d.hosted(t);
    let s = w.run_session(MINUTE, &["--agent", "deepseek", "--title", "one", "--prompt", "hello"]);
    let places = || {
        let events = w.events(&s.session_id);
        let of = |e: &&Value| e["type"] == "status" && text(&e["reason"]).starts_with("dsh_");
        events.iter().filter(of).map(|e| text(&e["reason"]).to_string()).collect::<Vec<_>>()
    };
    let goes_on = |turns: u64, says: &[&str]| {
        let (r, out) = w.send(MINUTE, &s.session_id, &format!("message {turns}"));
        if r.all["turns"] != turns || r.last_failure.is_some() || r.agent_session_id != s.agent_session_id {
            fatal!(t, "turn {turns}: {r:?} {out:?}");
        }
        if places() != says {
            fatal!(t, "turn {turns} says it ran in: {:?}", places());
        }
    };
    d.host.as_ref().unwrap().stop();
    std::fs::remove_file(bridge_file(&d.home)).ok();
    goes_on(2, &["dsh_by_itself"]);
    goes_on(3, &["dsh_by_itself"]);
    let held = || dshnative::held(&d.home, &s.agent_session_id).unwrap_or_default().0;
    if !held() {
        fatal!(t, "nobody has the session open");
    }
    let host = start(t, "DSH", &d.env, &d.dsh, &["--profile", "web", "--no-open", "--port", "0"]);
    host.told_on_failure(t);
    eventually(t, MINUTE, "Aide's own DSH let go of the session", || !held());
    goes_on(4, &["dsh_by_itself", "dsh_desktop"]);
    let asked = d.record(&s.agent_session_id).1.iter().filter(|e| matches!(e, EventKind::UserMessage(_))).count();
    if asked != 4 {
        fatal!(t, "{asked} messages in DSH's log, want 4");
    }
}
