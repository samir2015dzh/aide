//! fakeacp is a scripted coding agent that speaks the Agent Client
//! Protocol on stdio, for tests of the ACP adapter. Each prompt line is a
//! command:
//!
//! ```text
//! say <text>          agent message (streamed in chunks); \n in text is a newline
//! stream <text>       agent message written slowly: a few characters every
//!                     50 ms, as a reply grows (\n as in say)
//! write <path> <text> edit tool call, asks permission, then writes the file
//! patch <kind> <op> ;; <op> …
//!                     one tool call "apply_patch" of that kind (edit,
//!                     other, …), asks permission, then applies the ops in
//!                     the session's cwd, as a patch tool's file sections:
//!                     add <path> <text> (a new file), update <path> <text>
//!                     (an existing file's new content), delete <path>,
//!                     move <from> <to>
//! shell <command>     execute tool call, asks permission, then runs it
//! read <path>         read tool call without a permission request
//! unasked <command>   execute tool call reported running and completed
//!                     without a permission request (nothing is run); a
//!                     session/cancel within 5s ends the turn as cancelled
//! sleep <duration>    pause (session/cancel ends the turn as cancelled)
//! tool-sleep <dur>    execute tool call "sleep <dur>" that pauses in this
//!                     process, no program run (a long command on any OS);
//!                     session/cancel ends it and the turn as cancelled
//! history             agent message "history: <n> turns"
//! config              agent message "config: <model> <effort> <mode>"
//!                     (what the session runs with)
//! crash               exit in the middle of the turn
//! fail <text>         answer the prompt with a JSON-RPC error
//! fail-code <n> <t>   same, with error code n
//! quota <d> <text>    answer the prompt with ACP's -32003 (Quota exceeded)
//!                     whose data says the plan's 5-hour meter resets in
//!                     duration d ("-": no reset time), as claude-agent-acp
//!                     and codex-acp do
//! images              agent message "images: <media types>" (the image
//!                     blocks of the prompt)
//! files               agent message "files: <block>; …", each non-text
//!                     block of the prompt: "image|audio <type> <sha>" or
//!                     "link <name> <type> <sha>" (of the linked file it
//!                     read; sha: the first 12 hex digits of its SHA-256)
//! env <name>          agent message "env: <name>=<value>" (its environment)
//! Reply …             agent message "ready" (machine.TestAgent's prompt)
//! cwd                 agent message "cwd: <session cwd> <process folder>"
//! compact             compact the context as DeepSeek Harness does, saying
//!                     nothing of it over ACP: a usage_update, the compaction
//!                     in the session's log under $DSH_HOME (when set), then
//!                     a usage_update with less of the context used (工单 #292)
//! args                agent message "args: <its arguments>" (space-separated)
//! ask <title>|<a,b>   elicitation/create (a form: a choice of a or b, and
//!                     a note), then agent message "answer: <choice>
//!                     <note>" or "declined: <action>"; "no elicitation"
//!                     when the client does not take forms
//! ```
//!
//! and, as Antigravity's background tasks go (task <name> is "conv/<name>",
//! its log $FAKE_ACP_STATE/brain/.system_generated/tasks/<name>.log):
//!
//! ```text
//! bg <name> <command> run_command that asks permission, then goes on in
//!                     the background: completed at once, with Antigravity's
//!                     "Tool is running as a background task" text
//! log <name> <text>   a line added to the task's log
//! done <name> <n> <t> the task ends: <t> added to its log, and a message
//!                     in .system_generated/messages that it finished
//!                     ("Command exited with code <n>.")
//! still <name>        a message that the task is still running
//! kill <name>         manage_task call that kills the task
//! wake <gate> <a ;; b> once the file <gate> is in $FAKE_ACP_STATE, after
//!                     the turn: the agent goes on by itself (no prompt)
//!                     with the commands a, b, …
//! ```
//!
//! Sessions are kept under $FAKE_ACP_STATE (default $TMPDIR/fakeacp) so a
//! new process can load them. Environment:
//!
//! ```text
//! FAKE_ACP_RESUME=load|resume|none  how sessions resume (default load)
//! FAKE_ACP_AUTH=<id>                require `authenticate` with this method
//! FAKE_ACP_AUTH_HOME=1              with FAKE_ACP_AUTH, keep the sign-in
//!                                   as Antigravity's server does: in
//!                                   $GEMINI_HOME/antigravity-acp/
//!                                   settings.json, written by
//!                                   `authenticate`, signed in at start
//!                                   while it names a method
//! FAKE_ACP_HOME=<folder>            GEMINI_HOME when that is not set, in
//!                                   place of the user's own ~/.gemini
//! FAKE_ACP_LOGOUT=1                 advertise ACP's logout (agentCapabilities.
//!                                   auth.logout) and take it: signed out, and
//!                                   with FAKE_ACP_AUTH_HOME its method
//!                                   emptied, as Antigravity's server does
//!                                   (工单 #238)
//! FAKE_ACP_MODELS=a,b               models session/set_model accepts
//! FAKE_ACP_CONFIG=1                 offer the models as a "model" config
//!                                   option (session/set_config_option),
//!                                   in a group, the first one current,
//!                                   and drop session/set_model
//! FAKE_ACP_EFFORTS=m=a|b;n=c        with FAKE_ACP_CONFIG, a "thought_level"
//!                                   option: the reasoning efforts of the
//!                                   current model, and "" (its default)
//! FAKE_ACP_MODES=a,b                session modes, the first one current:
//!                                   a "mode" config option with
//!                                   FAKE_ACP_CONFIG, else the older
//!                                   modes (session/set_mode)
//! FAKE_ACP_MODE_TOOL=1              report a tool call in progress before
//!                                   answering session/set_mode, as an
//!                                   agent in a turn may (工单 #239 P-02)
//! FAKE_ACP_ALLOW_ALWAYS_ONLY=1      offer only allow_always/reject_once
//! FAKE_ACP_IMAGES=1                 take image prompt blocks
//! FAKE_ACP_AUDIO=1                  take audio prompt blocks
//! FAKE_ACP_CLOSE=1                  take session/close: it ends the turn
//!                                   in progress (cancelled) and writes
//!                                   "<session id>" to closed.log in
//!                                   $FAKE_ACP_STATE
//! FAKE_ACP_OPTIONS=1                advertise session/options (never creates a session)
//! FAKE_ACP_OPTIONS_ERROR=<code>     fail session/options; "wait" waits for cancellation
//! FAKE_ACP_CONFIG_FILE=<path>       configOptions JSON used by new/options
//! FAKE_ACP_PROVIDERS=<json>         with FAKE_ACP_CONFIG, models as DSH
//!                                   offers them by provider: a list of
//!                                   model options, each {"id", "groups":
//!                                   [{"name", "models": [{"value",
//!                                   "name"}]}]}; the first model current
//! FAKE_ACP_LOG=<path>               append method names only, for no-prompt assertions
//! FAKE_ACP_PROTOCOL=<n>             the ACP protocol version it answers (default 1)
//! FAKE_ACP_CLI_VERSION=<v>          the version --version prints (default 1.2.3)
//! FAKE_ACP_NO_VERSION_FLAG=1        no --version flag: it ends at once on it, as a
//!                                   gflags server does on a flag it does not know
//!                                   (Antigravity's, 工单 #175)
//! FAKE_ACP_START=<path>             how it starts, read at each start from
//!                                   the file (none: at once): "sleep <d>"
//!                                   before it reads stdin (a slow cold
//!                                   start, 工单 #201), "fail <text>" prints
//!                                   <text> and ends with status 1 before
//!                                   answering (a server that cannot run)
//! FAKE_ACP_PRESETS=<default>        DSH's permission presets (read-only,
//!                                   workspace-write, danger-full-access;
//!                                   <default> is "" or one of them): its
//!                                   --dump-config prints them, a new
//!                                   session takes the defaultPreset of a
//!                                   --patch overlay, else <default>, else
//!                                   workspace-write, as its mode (kept
//!                                   when resumed; not an ACP mode), and
//!                                   write fails in a read-only session
//! FAKE_ACP_PRESET_REQUIRED=1        with FAKE_ACP_PRESETS, a new session
//!                                   in a process whose --patch overlays
//!                                   name no preset (a model probe's
//!                                   aside) ends it with status 1, as DSH
//!                                   did in the field (工单 #280)
//! ```

mod config;
mod dsh;
mod script;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use aide_base::{gofile, paths};
use aide_fakes::{Signal, append, env, lines, lock, mcp, nanos, on, or, send};
use base64::Engine;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// What the process runs (one session per process).
#[derive(Default)]
struct State {
    authed: bool,
    mode: String,
    cwd: String,
    mcp_servers: Vec<mcp::Server>,
    cur_model: String,
    effort: String,
    /// The client takes form elicitations.
    can_elicit: bool,
    /// The name the client gave itself at initialize.
    client_name: String,
    calls: u64,
    /// DSH's permission presets (FAKE_ACP_PRESETS); preset, what this
    /// process's new sessions get.
    presets: bool,
    preset: String,
    /// A --patch overlay named the preset; probing: this process is a model
    /// probe's (its scratch roots overlay).
    preset_named: bool,
    probing: bool,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
/// The last request's id, and who waits for the answers.
type Waiting = (u64, HashMap<String, Sender<Value>>);
static WAITING: Mutex<Option<Waiting>> = Mutex::new(None);
static CANCELLED: Signal = Signal::new();
static STATE_DIR: OnceLock<PathBuf> = OnceLock::new();

/// Reads or changes the state.
fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    f(lock(&STATE).get_or_insert_with(State::default))
}

fn state_dir() -> &'static Path {
    STATE_DIR.get_or_init(|| match env("FAKE_ACP_STATE") {
        d if d.is_empty() => std::env::temp_dir().join("fakeacp"),
        d => d.into(),
    })
}

/// How sessions resume.
fn resume() -> String {
    or(&[&env("FAKE_ACP_RESUME"), "load"])
}

fn reply(id: &Value, result: Value) {
    send(Some(&json!({"jsonrpc": "2.0", "id": id, "result": result})));
}

fn reply_err(id: &Value, code: i64, text: &str) {
    send(Some(&json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": text}})));
}

fn update(sid: &str, u: Value) {
    let params = json!({"sessionId": sid, "update": u});
    send(Some(&json!({"jsonrpc": "2.0", "method": "session/update", "params": params})));
}

/// An agent message.
fn message(sid: &str, text: &str) {
    update(sid, json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}}));
}

/// Sends a request to the client and waits for its response.
fn ask(method: &str, params: Value) -> Value {
    let (tx, rx) = channel();
    let id = {
        let mut w = lock(&WAITING);
        let (last, waiting) = w.get_or_insert_with(|| (1000, HashMap::new()));
        *last += 1;
        waiting.insert(last.to_string(), tx);
        *last
    };
    send(Some(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})));
    rx.recv().unwrap_or_default()
}

/// A session as it is kept.
#[derive(Clone, Default)]
struct History {
    turns: Vec<String>,
    preset: String,
}

/// Reads a session's history. Another process of the session may be writing
/// it, and Windows lets a reader see it half written: a moment later it's
/// whole.
fn load(sid: &str) -> Option<History> {
    for _ in 0..20 {
        if let Ok(b) = std::fs::read(state_dir().join(format!("{sid}.json")))
            && let Ok(v) = serde_json::from_slice::<Value>(&b)
        {
            let turns = v["turns"].as_array().map(Vec::as_slice).unwrap_or_default();
            return Some(History {
                turns: turns.iter().map(|t| str_of(t).to_string()).collect(),
                preset: field(&v, "preset"),
            });
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    None
}

fn save(sid: &str, h: &History) {
    let mut v = json!({"turns": if h.turns.is_empty() { Value::Null } else { json!(h.turns) }});
    if !h.preset.is_empty() {
        v["preset"] = json!(h.preset);
    }
    let _ = gofile::write_file(&state_dir().join(format!("{sid}.json")), v.to_string().as_bytes(), 0o600);
}

fn str_of(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}

/// The string `k` of an object, "" when it has none.
fn field(v: &Value, k: &str) -> String {
    str_of(&v[k]).to_string()
}

/// How this start goes, as FAKE_ACP_START's file says.
fn cold_start() {
    let Ok(b) = std::fs::read(env("FAKE_ACP_START")) else { return };
    let b = aide_fakes::text(&b);
    let (how, arg) = aide_fakes::cut(b.trim());
    match how {
        "sleep" => std::thread::sleep(aide_fakes::pause(aide_fakes::duration(arg))),
        "fail" => {
            eprintln!("{arg}");
            std::process::exit(1);
        }
        _ => {}
    }
}

fn main() {
    aide_fakes::panics_end_it();
    if env("GEMINI_HOME").is_empty() && !env("FAKE_ACP_HOME").is_empty() {
        // SAFETY: no other thread runs yet.
        unsafe { std::env::set_var("GEMINI_HOME", env("FAKE_ACP_HOME")) };
    }
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).is_some_and(|a| a == "--version") {
        if on("FAKE_ACP_NO_VERSION_FLAG") {
            eprintln!("FATAL Flags parsing error: Unknown command line flag 'version'");
            std::process::exit(1);
        }
        println!("fakeacp {}", or(&[&env("FAKE_ACP_CLI_VERSION"), "1.2.3"]));
        return;
    }
    with(|s| {
        s.presets = std::env::var_os("FAKE_ACP_PRESETS").is_some();
        s.preset = env("FAKE_ACP_PRESETS");
    });
    if args.iter().any(|a| a == "--dump-config") {
        dsh::dump_config();
        return;
    }
    cold_start();
    let signed_in = auth_home() && home_signed_in();
    with(|s| s.authed = signed_in);
    dsh::patched(&args);
    let _ = gofile::mkdir_all(state_dir(), 0o700);
    lines(32 << 20, |line| {
        let Ok(m @ Value::Object(_)) = serde_json::from_slice(line) else { return };
        let method = match &m["method"] {
            Value::Null => "",
            Value::String(s) => s,
            _ => return,
        };
        if method.is_empty() {
            // response to one of our requests
            let waits = lock(&WAITING).as_mut().and_then(|(_, w)| w.remove(&m["id"].to_string()));
            if let Some(tx) = waits {
                let _ = tx.send(m);
            }
            return;
        }
        handle(m.get("id"), method, &m["params"]);
    });
}

/// The process's id and the time: the pid too, for on Windows the clock's
/// steps are coarse enough that two sessions started at once would share an
/// id (and overwrite each other).
fn new_id(kind: &str) -> String {
    format!("{kind}-{}-{}", std::process::id(), nanos())
}

fn handle(msg_id: Option<&Value>, method: &str, p: &Value) {
    let log = env("FAKE_ACP_LOG");
    if !log.is_empty() {
        append(log, method.as_bytes(), 0o600);
    }
    let id = msg_id.unwrap_or(&Value::Null);
    let sid = str_of(&p["sessionId"]);
    if let Some(servers) = p["mcpServers"].as_array().filter(|s| !s.is_empty()) {
        let servers = servers.iter().map(mcp_server).collect();
        with(|s| s.mcp_servers = servers);
    }
    let auth_id = env("FAKE_ACP_AUTH");
    let need_auth = !auth_id.is_empty() && !with(|s| s.authed);
    match method {
        "initialize" => initialize(id, p, &auth_id),
        "authenticate" => {
            let with_method = str_of(&p["methodId"]);
            if with_method != auth_id {
                return reply_err(id, -32000, &format!("unknown auth method {with_method}"));
            }
            if on("FAKE_ACP_AUTH_WAIT") {
                eprintln!("Open https://example.test/login to sign in");
                std::thread::sleep(Duration::from_secs(30));
            }
            with(|s| s.authed = true);
            if auth_home() {
                keep_sign_in(with_method);
            }
            reply(id, json!({}));
        }
        "logout" => {
            if !on("FAKE_ACP_LOGOUT") {
                return reply_err(id, -32601, "method not found");
            }
            with(|s| s.authed = false);
            if auth_home() {
                keep_sign_in("");
            }
            reply(id, json!({}));
        }
        "session/set_mode" => {
            let mode = str_of(&p["modeId"]);
            let modes = env("FAKE_ACP_MODES");
            if !modes.is_empty() && !modes.split(',').any(|m| m == mode) {
                return reply_err(id, -32602, &format!("unknown mode {mode}"));
            }
            with(|s| s.mode = mode.into());
            if on("FAKE_ACP_MODE_TOOL") {
                update(
                    sid,
                    json!({"sessionUpdate": "tool_call", "toolCallId": "mode-tool", "title": "Read File", "kind": "read",
                        "status": "in_progress", "rawInput": {}}),
                );
            }
            reply(id, json!({}));
        }
        "session/options" => {
            if !on("FAKE_ACP_OPTIONS") {
                return reply_err(id, -32601, "not advertised");
            }
            let code = env("FAKE_ACP_OPTIONS_ERROR");
            if code == "wait" {
                std::thread::sleep(Duration::from_secs(30));
                return;
            }
            if !code.is_empty() {
                return reply_err(id, code.parse().unwrap_or(0), "sensitive server error must not be exposed");
            }
            match config::model_config() {
                Some(c) => reply(id, json!({"configOptions": c})),
                None => send(None),
            }
        }
        "session/new" | "session/fork" | "session/load" | "session/resume" => {
            if method == "session/fork" && !on("FAKE_ACP_FORK") {
                return reply_err(id, -32601, "method not found");
            }
            if need_auth {
                return reply_err(id, -32000, "Authentication required");
            }
            match method {
                "session/new" => new_session(id, p),
                "session/fork" => fork_session(id, sid, p),
                _ => load_session(id, sid, p, method == "session/load"),
            }
        }
        "session/set_config_option" => config::set(id, sid, str_of(&p["configId"]), str_of(&p["value"])),
        "session/set_model" => {
            if on("FAKE_ACP_CONFIG") {
                return reply_err(id, -32601, "Method not found");
            }
            let model = str_of(&p["modelId"]);
            if model.is_empty() || !config::models().split(',').any(|m| m == model) {
                return reply_err(id, -32602, &format!("unknown model {model}"));
            }
            with(|s| s.cur_model = model.into());
            reply(id, json!({}));
        }
        "session/prompt" => prompted(msg_id, sid, p["prompt"].as_array().map(Vec::as_slice).unwrap_or_default()),
        "session/close" => {
            CANCELLED.put();
            append(state_dir().join("closed.log"), sid.as_bytes(), 0o600);
            reply(id, json!({}));
        }
        "session/cancel" => CANCELLED.put(),
        _ if msg_id.is_some() => reply_err(id, -32601, "method not found"),
        _ => {}
    }
}

fn mcp_server(v: &Value) -> mcp::Server {
    let list = |k: &str| v[k].as_array().cloned().unwrap_or_default();
    mcp::Server {
        command: field(v, "command"),
        args: list("args").iter().map(|a| str_of(a).to_string()).collect(),
        env: list("env").iter().map(|e| (field(e, "name"), field(e, "value"))).collect(),
    }
}

fn initialize(id: &Value, p: &Value, auth_id: &str) {
    let name = str_of(&p["clientInfo"]["name"]);
    with(|s| {
        s.can_elicit = p["clientCapabilities"]["elicitation"]["form"].is_object();
        s.client_name = name.into();
    });
    let log = env("FAKE_ACP_CLIENT_LOG");
    if !log.is_empty() {
        append(log, name.as_bytes(), 0o600); // the name the client gave itself (工单 #187)
    }
    let mut session = json!({});
    for (cap, has) in [
        ("resume", resume() == "resume"),
        ("close", on("FAKE_ACP_CLOSE")),
        ("options", on("FAKE_ACP_OPTIONS")),
        ("fork", on("FAKE_ACP_FORK")),
    ] {
        if has {
            session[cap] = json!({});
        }
    }
    let mut caps = json!({"loadSession": resume() == "load", "sessionCapabilities": session,
        "promptCapabilities": {"image": on("FAKE_ACP_IMAGES"), "audio": on("FAKE_ACP_AUDIO")}});
    if on("FAKE_ACP_LOGOUT") {
        caps["auth"] = json!({"logout": {}});
    }
    let methods = if auth_id.is_empty() {
        Value::Null
    } else {
        json!([{"id": "other", "name": "Other"}, {"id": auth_id, "name": "Login"}])
    };
    // FAKE_ACP_PROTOCOL=<n>: the only protocol version it speaks, answered
    // whatever is asked (as the spec has an agent do).
    let protocol: i64 = env("FAKE_ACP_PROTOCOL").parse().unwrap_or(1);
    let version = or(&[&env("FAKE_ACP_AGENT_VERSION"), "1.2.3"]);
    reply(
        id,
        json!({"protocolVersion": protocol, "agentCapabilities": caps, "authMethods": methods,
            "agentInfo": {"name": "fakeacp", "title": "Fake ACP", "version": version}}),
    );
}

/// Answers with the session's configuration added to res.
fn reply_config(id: &Value, mut res: Value) {
    if config::add_to(&mut res) { reply(id, res) } else { send(None) }
}

fn new_session(id: &Value, p: &Value) {
    if with(|s| s.presets && !s.preset_named && !s.probing) && on("FAKE_ACP_PRESET_REQUIRED") {
        eprintln!("[llm-deepseek-account] model listing: loaded 2 model(s)");
        std::process::exit(1);
    }
    let mut sid = new_id("fake");
    let mut res = json!({});
    let store = env("FAKE_ACP_AGY_STORE");
    if !store.is_empty() {
        // As Antigravity's server: a UUID, its tier in _meta, and its files
        // in <store>/antigravity-acp (工单 #185).
        sid = format!("{:08x}-0000-4000-8000-{:012x}", std::process::id(), nanos() & 0xffff_ffff_ffff);
        res["_meta"] = json!({"antigravity": {"tier": {"name": "Google AI Pro", "id": "g1-pro-tier"}}});
        let acp = Path::new(&store).join("antigravity-acp");
        let conversations = acp.join("conversations");
        let _ = gofile::mkdir_all(&conversations, 0o700);
        let _ = gofile::mkdir_all(&acp.join("brain").join(&sid), 0o700);
        for end in ["db", "db-wal", "meta"] {
            let _ = gofile::write_file(&conversations.join(format!("{sid}.{end}")), b"x", 0o600);
        }
    }
    res["sessionId"] = json!(sid);
    let mode = with(|s| {
        s.cwd = field(p, "cwd");
        s.cur_model = String::new();
        s.effort = String::new();
        let first = env("FAKE_ACP_MODES").split(',').next().unwrap_or_default().to_string();
        s.mode = if s.presets { or(&[&s.preset, "workspace-write"]) } else { first };
        s.mode.clone()
    });
    config::first_model();
    save(&sid, &History { turns: Vec::new(), preset: mode });
    reply_config(id, res);
    if !store.is_empty() && !env("FAKE_ACP_USAGE").is_empty() {
        // its commands, after its answer
        update(
            &sid,
            json!({"sessionUpdate": "available_commands_update",
                "availableCommands": [{"name": "logout"}, {"name": "usage"}]}),
        );
    }
}

fn fork_session(id: &Value, from: &str, p: &Value) {
    let unsupported = || reply_err(id, -32603, "fork unsupported for subagent trajectory");
    if on("FAKE_ACP_FORK_FAIL") {
        return unsupported();
    }
    let Some(h) = load(from) else {
        return reply_err(id, -32002, &format!("Resource not found: session {from}"));
    };
    if h.turns.iter().any(|t| t.contains("subagent")) {
        return unsupported();
    }
    let sid = new_id("fake-fork");
    let mode = with(|s| {
        s.cwd = field(p, "cwd");
        s.effort = String::new();
        let first = env("FAKE_ACP_MODES").split(',').next().unwrap_or_default().to_string();
        s.mode = if s.presets { or(&[&h.preset, &s.preset, "workspace-write"]) } else { first };
        s.mode.clone()
    });
    config::first_model();
    save(&sid, &History { turns: h.turns, preset: mode });
    reply_config(id, json!({"sessionId": sid}));
}

fn load_session(id: &Value, sid: &str, p: &Value, replay: bool) {
    let Some(h) = load(sid) else {
        return reply_err(id, -32002, &format!("Resource not found: session {sid}"));
    };
    let no_model = with(|s| {
        s.cwd = field(p, "cwd");
        if s.presets {
            s.mode.clone_from(&h.preset);
        }
        s.cur_model.is_empty()
    });
    if replay {
        // replay the conversation
        for t in &h.turns {
            update(sid, json!({"sessionUpdate": "user_message_chunk", "content": {"type": "text", "text": t}}));
            message(sid, &format!("replayed {t}"));
            update(
                sid,
                json!({"sessionUpdate": "tool_call", "toolCallId": "old", "title": "old", "kind": "edit",
                    "status": "completed"}),
            );
        }
    }
    if no_model && on("FAKE_ACP_CONFIG") {
        config::first_model(); // a new process: its first model, as a new session
    }
    reply_config(id, json!({}));
}

fn prompted(id: Option<&Value>, sid: &str, blocks: &[Value]) {
    let answer = id.unwrap_or(&Value::Null);
    if on("FAKE_ACP_REQUIRE_MODE") && with(|s| s.mode != "default") {
        return reply_err(answer, -32602, "permission mode was not reset");
    }
    CANCELLED.take(); // drop a stale cancel
    let (mut images, mut files) = (Vec::new(), Vec::new());
    for b in blocks {
        let (mime, data) = (str_of(&b["mimeType"]), str_of(&b["data"]));
        match str_of(&b["type"]) {
            kind @ ("image" | "audio") => {
                if kind == "image" && !data.is_empty() {
                    images.push(mime.to_string());
                }
                let data = base64::engine::general_purpose::STANDARD.decode(data).unwrap_or_default();
                files.push(format!("{kind} {mime} {}", sha_of(&data)));
            }
            "resource_link" => {
                files.push(format!("link {} {mime} {}", str_of(&b["name"]), linked(str_of(&b["uri"]))));
            }
            _ => {}
        }
    }
    let text = str_of(&blocks[0]["text"]);
    let usage = env("FAKE_ACP_USAGE");
    if text.trim() == "/usage" && !usage.is_empty() {
        // Answered by the server itself, as Antigravity's (工单 #185).
        message(sid, &usage.replace("\\n", "\n"));
        return reply(answer, json!({"stopReason": "end_turn"}));
    }
    let turn = script::Turn { id: id.cloned(), sid: sid.into(), text: text.into(), images, files };
    std::thread::spawn(move || turn.run());
}

/// The first 12 hex digits of data's SHA-256.
fn sha_of(data: &[u8]) -> String {
    Sha256::digest(data)[..6].iter().map(|b| format!("{b:02x}")).collect()
}

/// `sha_of` the file a file:// URI names, read as an agent would.
fn linked(uri: &str) -> String {
    let Some(u) = aide_base::gourl::Url::parse(uri).ok().filter(|u| u.scheme == "file") else {
        return "not-a-file".into();
    };
    let path = if cfg!(windows) { u.path.trim_start_matches('/').replace('/', "\\") } else { u.path };
    std::fs::read(path).map_or_else(|_| "unreadable".into(), |b| sha_of(&b))
}

/// The sign-in is kept in GEMINI_HOME (FAKE_ACP_AUTH_HOME), as Antigravity's
/// server keeps its own.
fn auth_home() -> bool {
    on("FAKE_ACP_AUTH_HOME") && !env("GEMINI_HOME").is_empty()
}

fn sign_in_file() -> PathBuf {
    Path::new(&env("GEMINI_HOME")).join("antigravity-acp").join("settings.json")
}

fn home_signed_in() -> bool {
    let b = std::fs::read(sign_in_file()).unwrap_or_default();
    serde_json::from_slice::<Value>(&b).is_ok_and(|s| !str_of(&s["auth"]["type"]).is_empty())
}

fn keep_sign_in(method: &str) {
    let f = sign_in_file();
    let _ = gofile::mkdir_all(&gofile::dir(&f), 0o700);
    let _ = gofile::write_file(&f, json!({"auth": {"type": method}}).to_string().as_bytes(), 0o600);
}

/// path in the session's folder, unless it is absolute.
fn in_cwd(path: &str) -> String {
    if Path::new(path).is_absolute() { path.into() } else { paths::join(&[&with(|s| s.cwd.clone()), path]) }
}
