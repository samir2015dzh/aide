//! fakecodex speaks the Codex app-server protocol (JSON-RPC over
//! stdio, JSONL) so load tests exercise the real Codex adapter, process
//! spawning and pipes without calling a model. Behaviour per turn:
//!
//! ```text
//! FAKE_CODEX_TURN_MS       total turn duration (default 200)
//! FAKE_CODEX_DELTAS        agentMessage delta notifications (default 20)
//! FAKE_CODEX_COMMANDS      commandExecution items (default 2)
//! FAKE_CODEX_OUTPUT_BYTES  aggregated output per command (default 512)
//! FAKE_CODEX_WRITE         files written per turn (default 1)
//! FAKE_CODEX_MESSAGES      agent messages between commands (default 0)
//! FAKE_CODEX_BALLAST_MB    resident memory to hold, like a real CLI (default 0)
//! FAKE_CODEX_LOG           file to append each thread/start's params to
//! FAKE_CODEX_START_MS      time thread/start takes to answer (default 0)
//! FAKE_CODEX_FAIL_START    a file: while it exists, thread/start removes
//!                          it and Codex exits, as one dying at its start
//! FAKE_CODEX_OVERLOADED    a file holding a count: while it is above 0, a
//!                          turn fails after its commands as Codex's does on
//!                          a model at capacity, and the count goes down
//! FAKE_CODEX_THREADS       a directory keeping threads' names and archived
//!                          state across processes, as Codex does:
//!                          thread/name/set, thread/archive and
//!                          thread/unarchive answer as Codex 0.167 does, and
//!                          thread/resume refuses an archived thread, and
//!                          one another Codex process has open (a file
//!                          <thread>.busy), as Codex 0.169 does, which
//!                          thread/fork still copies; each of these calls
//!                          is appended to calls in it; and each thread's
//!                          token total (<thread>.tokens), which a resumed
//!                          thread's goes on from, as Codex's does, and what
//!                          it was told (<thread>.said), which a fork copies
//! ```
//!
//! A thread in the read-only sandbox writes no file. A prompt holding
//! "what-was-said" is answered with all its thread was told.
//!
//! A prompt holding "compact-now" has the context compacted before its
//! reply, as Codex 0.178 says it: a contextCompaction item, and beside it the
//! older thread/compacted (工单 #292).
//!
//! Each model request (one per command, and the reply's) adds 100 input and
//! 50 output tokens to the thread's total, reported with
//! thread/tokenUsage/updated as Codex does: the thread's total so far and
//! the request's own (last).
//! model/list offers gpt-fake-big (the default) and gpt-fake-small;
//! config/read answers FAKE_CODEX_CONFIG, a JSON object (default {});
//! thread/start answers the model and reasoning effort the thread runs with.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aide_base::gofile;
use aide_fakes::{Signal, append, env, lines, lock, or, send};
use serde_json::value::RawValue;
use serde_json::{Value, json};

fn env_int(k: &str, d: i64) -> i64 {
    env(k).parse().unwrap_or(d)
}

fn reply(id: &Value, result: Value) {
    send(Some(&json!({"id": id, "result": result})));
}

fn notify(method: &str, params: Value) {
    send(Some(&json!({"method": method, "params": params})));
}

fn fail(id: &Value, message: &str) {
    send(Some(&json!({"id": id, "error": {"code": -32600, "message": message}})));
}

fn write(path: impl AsRef<Path>, b: &[u8]) {
    let _ = gofile::write_file(path.as_ref(), b, 0o644);
}

/// Where threads are kept (FAKE_CODEX_THREADS), if they are.
fn threads_dir() -> Option<PathBuf> {
    std::env::var_os("FAKE_CODEX_THREADS").filter(|d| !d.is_empty()).map(PathBuf::from)
}

/// Answers thread/name/set, thread/archive and thread/unarchive, and
/// refuses to resume an archived thread, keeping state in
/// FAKE_CODEX_THREADS. It reports whether it answered (a resume it lets
/// through is not).
fn threads(id: &Value, method: &str, p: &Value) -> bool {
    let Some(dir) = threads_dir() else { return false };
    let thread = p["threadId"].as_str().unwrap_or_default();
    let name = p["name"].as_str().unwrap_or_default();
    append(dir.join("calls"), format!("{method} {thread} {name}").trim().as_bytes(), 0o644);
    let archived = dir.join(format!("{thread}.archived"));
    let is_archived = archived.metadata().is_ok();
    let no_rollout = || fail(id, &format!("no rollout found for thread id {thread}"));
    match method {
        "thread/fork" => return false,
        "thread/resume" => {
            if dir.join(format!("{thread}.busy")).metadata().is_ok() {
                fail(id, &format!("thread {thread} already has an active writer"));
                return true;
            }
            if !is_archived {
                return false;
            }
            fail(id, &format!("session {thread} is archived. Run `codex unarchive {thread}` to unarchive it first."));
        }
        "thread/archive" if is_archived => no_rollout(),
        "thread/archive" => {
            write(archived, b"");
            reply(id, json!({}));
        }
        "thread/unarchive" if !is_archived => {
            fail(id, &format!("no archived rollout found for thread id {thread}"));
        }
        "thread/unarchive" => {
            let _ = std::fs::remove_file(archived);
            reply(id, json!({"thread": {"id": thread}}));
        }
        "thread/name/set" if is_archived => no_rollout(),
        "thread/name/set" => {
            write(dir.join(format!("{thread}.name")), name.as_bytes());
            reply(id, json!({}));
        }
        _ => {}
    }
    true
}

#[derive(Default)]
struct State {
    thread: String,
    /// The thread's total: input, output.
    tokens: (i64, i64),
    cwd: String,
    read_only: bool,
    turn: u64,
    cancel: Option<Arc<Signal>>,
    next_item: u64,
}

static STATE: Mutex<State> = Mutex::new(State {
    thread: String::new(),
    tokens: (0, 0),
    cwd: String::new(),
    read_only: false,
    turn: 0,
    cancel: None,
    next_item: 0,
});

/// A message, its parameters as they were written too.
#[derive(Default)]
struct Msg {
    id: Option<Value>,
    method: String,
    params: Value,
    raw_params: Vec<u8>,
}

fn parse(line: &[u8]) -> Option<Msg> {
    let mut m = Msg::default();
    let fields: std::collections::BTreeMap<String, Box<RawValue>> = serde_json::from_slice(line).ok()?;
    if let Some(id) = fields.get("id") {
        m.id = Some(serde_json::from_str(id.get()).ok()?);
    }
    if let Some(p) = fields.get("params") {
        m.raw_params = p.get().as_bytes().to_vec();
        m.params = serde_json::from_str(p.get()).ok()?;
    }
    if let Some(method) = fields.get("method") {
        m.method = serde_json::from_str::<Option<String>>(method.get()).ok()?.unwrap_or_default();
    }
    Some(m)
}

fn main() {
    aide_fakes::panics_end_it();
    let mut ballast = Vec::new();
    let mb = env_int("FAKE_CODEX_BALLAST_MB", 0);
    if mb > 0 {
        ballast = vec![0u8; (mb as usize) << 20];
        ballast.iter_mut().step_by(4096).for_each(|b| *b = 1);
    }
    lines(32 << 20, |line| {
        if let Some(m) = parse(line) {
            handle(m);
        }
    });
    std::hint::black_box(&ballast);
}

fn handle(m: Msg) {
    let id = m.id.clone().unwrap_or(Value::Null);
    let p = &m.params;
    if let "thread/resume" | "thread/fork" | "thread/archive" | "thread/unarchive" | "thread/name/set" =
        m.method.as_str()
        && threads(&id, &m.method, p)
    {
        return;
    }
    match m.method.as_str() {
        "initialize" => reply(&id, json!({"userAgent": "fakecodex/1.0", "platformOs": "fake"})),
        "initialized" => {}
        "model/list" => {
            let (low, high) = (json!({"reasoningEffort": "low"}), json!({"reasoningEffort": "high"}));
            reply(
                &id,
                json!({"data": [
                    {"id": "gpt-fake-big", "displayName": "GPT-Fake-Big", "isDefault": true, "defaultReasoningEffort": "high",
                        "supportedReasoningEfforts": [low, high, {"reasoningEffort": "xhigh"}]},
                    {"id": "gpt-fake-small", "displayName": "GPT-Fake-Small", "defaultReasoningEffort": "low",
                        "supportedReasoningEfforts": [low, high]},
                ]}),
            );
        }
        "config/read" => {
            let c = env("FAKE_CODEX_CONFIG");
            let config = if c.is_empty() { Ok(json!({})) } else { serde_json::from_str::<Value>(&c) };
            send(config.ok().map(|c| json!({"id": id, "result": {"config": c}})).as_ref());
        }
        "thread/start" | "thread/resume" | "thread/fork" => start(&id, &m),
        "turn/start" => {
            let cancel = Arc::new(Signal::new());
            let turn = {
                let mut st = lock(&STATE);
                st.turn += 1;
                st.cancel = Some(cancel.clone());
                format!("turn_{}", st.turn)
            };
            reply(&id, json!({"turn": {"id": turn}}));
            let text = p["input"][0]["text"].as_str().unwrap_or_default().to_string();
            std::thread::spawn(move || run_turn(&turn, &text, &cancel));
        }
        "turn/interrupt" => {
            if let Some(c) = lock(&STATE).cancel.take() {
                c.put();
            }
            reply(&id, json!({}));
        }
        "" => {}
        _ if m.id.is_some() => reply(&id, json!({})),
        _ => {}
    }
}

/// thread/start, thread/resume and thread/fork.
fn start(id: &Value, m: &Msg) {
    let p = &m.params;
    let f = env("FAKE_CODEX_FAIL_START");
    if !f.is_empty() && std::fs::remove_file(f).is_ok() {
        eprintln!("fakecodex: failing this start");
        std::process::exit(1);
    }
    std::thread::sleep(Duration::from_millis(env_int("FAKE_CODEX_START_MS", 0).max(0) as u64));
    let log = env("FAKE_CODEX_LOG");
    if !log.is_empty() && m.method == "thread/start" {
        append(log, &m.raw_params, 0o644);
    }
    // What it runs with, as Codex answers: what it was passed, else its
    // configuration, else the default model's.
    let cfg: Value = serde_json::from_str(&env("FAKE_CODEX_CONFIG")).unwrap_or_default();
    let s = |v: &Value| v.as_str().unwrap_or_default().to_string();
    let model = or(&[&s(&p["model"]), &s(&cfg["model"]), "gpt-fake-big"]);
    let default = match model.as_str() {
        "gpt-fake-big" => "high",
        "gpt-fake-small" => "low",
        _ => "",
    };
    let effort = or(&[&s(&p["config"]["model_reasoning_effort"]), &s(&cfg["model_reasoning_effort"]), default]);
    let thread = {
        let mut st = lock(&STATE);
        st.cwd = s(&p["cwd"]);
        st.read_only = p["sandbox"] == "read-only";
        st.thread = s(&p["threadId"]);
        st.tokens = (0, 0);
        if let Some(dir) = threads_dir().filter(|_| !st.thread.is_empty()) {
            // a fork copies the total too
            let b = std::fs::read_to_string(dir.join(format!("{}.tokens", st.thread))).unwrap_or_default();
            let mut n = b.split_whitespace().map_while(|x| x.parse().ok());
            st.tokens = (n.next().unwrap_or(0), n.next().unwrap_or(0));
        }
        if st.thread.is_empty() || m.method == "thread/fork" {
            // a fork is a new thread
            let of = std::mem::replace(&mut st.thread, format!("thr_{}_{}", std::process::id(), aide_fakes::nanos()));
            if let Some(dir) = threads_dir() {
                let _ = std::fs::copy(dir.join(format!("{of}.said")), dir.join(format!("{}.said", st.thread)));
            }
        }
        st.thread.clone()
    };
    reply(id, json!({"thread": {"id": thread}, "model": model, "reasoningEffort": effort}));
    notify("thread/started", json!({"thread": {"id": thread}}));
}

fn item() -> String {
    let mut st = lock(&STATE);
    st.next_item += 1;
    format!("item_{}", st.next_item)
}

/// Counts a model request's tokens into the thread's total and reports it.
fn request(turn: &str) {
    const IN: i64 = 100;
    const OUT: i64 = 50;
    let (thread, total) = {
        let mut st = lock(&STATE);
        st.tokens.0 += IN;
        st.tokens.1 += OUT;
        (st.thread.clone(), st.tokens)
    };
    if let Some(dir) = threads_dir() {
        write(dir.join(format!("{thread}.tokens")), format!("{} {}", total.0, total.1).as_bytes());
    }
    let count = |i: i64, o: i64| {
        json!({"totalTokens": i + o, "inputTokens": i, "cachedInputTokens": 0, "outputTokens": o,
            "reasoningOutputTokens": 0})
    };
    notify(
        "thread/tokenUsage/updated",
        json!({"threadId": thread, "turnId": turn, "tokenUsage": {"total": count(total.0, total.1),
            "last": count(IN, OUT), "modelContextWindow": 272000}}),
    );
}

fn run_turn(turn: &str, prompt: &str, cancel: &Signal) {
    notify("turn/started", json!({"turn": {"id": turn}}));
    if turn_goes_on(turn, prompt, cancel).is_none() {
        notify("turn/completed", json!({"turn": {"id": turn, "status": "interrupted"}}));
    }
}

/// The turn after its start; none when it was interrupted.
fn turn_goes_on(turn: &str, prompt: &str, cancel: &Signal) -> Option<()> {
    let deltas = env_int("FAKE_CODEX_DELTAS", 20);
    let commands = env_int("FAKE_CODEX_COMMANDS", 2);
    let messages = env_int("FAKE_CODEX_MESSAGES", 0);
    let writes = env_int("FAKE_CODEX_WRITE", 1);
    let steps = deltas + commands * 2 + messages + writes * 2 + 1;
    let pause = env_int("FAKE_CODEX_TURN_MS", 200) * 1_000_000 / steps.max(1);
    let wait = || (!cancel.wait(aide_fakes::pause(Some(pause)))).then_some(());
    let output = "x".repeat(env_int("FAKE_CODEX_OUTPUT_BYTES", 512) as usize);
    for i in 0..commands {
        request(turn); // the request that ran the command
        let id = item();
        let started = json!({"id": id, "type": "commandExecution", "command": "echo fake", "status": "inProgress"});
        notify("item/started", json!({"item": started}));
        wait()?;
        notify(
            "item/completed",
            json!({"item": {"id": id, "type": "commandExecution", "command": "echo fake", "status": "completed",
                "exitCode": 0, "aggregatedOutput": output}}),
        );
        wait()?;
        // spread the commentary messages over the commands
        if messages > 0 && i * messages / commands.max(1) != (i + 1) * messages / commands.max(1) {
            let text = format!(
                "Step {i}: looked at the output, now checking the next file in the module and running its tests."
            );
            notify("item/completed", json!({"item": {"id": item(), "type": "agentMessage", "text": text}}));
            wait()?;
        }
    }
    let thread = || lock(&STATE).thread.clone();
    if overloaded() {
        let e = json!({"message": "Selected model is at capacity. Please try a different model.",
            "codexErrorInfo": "serverOverloaded", "additionalDetails": null});
        notify("error", json!({"error": e, "willRetry": false, "threadId": thread(), "turnId": turn}));
        notify("turn/completed", json!({"turn": {"id": turn, "status": "failed", "error": e}}));
        return Some(());
    }
    for i in 0..writes {
        let id = item();
        let name = format!("fake-{turn}-{i}.txt");
        notify(
            "item/started",
            json!({"item": {"id": id, "type": "fileChange",
                "changes": [{"path": name, "kind": "add", "diff": ""}], "status": "inProgress"}}),
        );
        let (cwd, read_only) = {
            let st = lock(&STATE);
            (st.cwd.clone(), st.read_only)
        };
        if !read_only {
            write(Path::new(&cwd).join(name), format!("{prompt}\n").as_bytes());
        }
        wait()?;
        let status = if read_only { "failed" } else { "completed" };
        notify("item/completed", json!({"item": {"id": id, "type": "fileChange", "status": status}}));
        wait()?;
    }
    if prompt.contains("compact-now") {
        let id = item();
        notify("item/started", json!({"item": {"id": id, "type": "contextCompaction"}}));
        notify("item/completed", json!({"item": {"id": id, "type": "contextCompaction"}}));
        notify("thread/compacted", json!({"threadId": thread(), "turnId": turn}));
    }
    let id = item();
    for _ in 0..deltas {
        notify("item/agentMessage/delta", json!({"itemId": id, "delta": "tok "}));
        wait()?;
    }
    let mut text = format!("done: {prompt}");
    if let Some(dir) = threads_dir() {
        let said = dir.join(format!("{}.said", thread()));
        append(&said, prompt.replace('\n', " ").as_bytes(), 0o644);
        if prompt.contains("what-was-said") {
            text = std::fs::read_to_string(said).unwrap_or_default();
        }
    }
    notify("item/completed", json!({"item": {"id": id, "type": "agentMessage", "text": text}}));
    request(turn);
    notify("turn/completed", json!({"turn": {"id": turn, "status": "completed"}}));
    Some(())
}

/// Counts FAKE_CODEX_OVERLOADED down: whether this turn fails on a model at
/// capacity.
fn overloaded() -> bool {
    let f = env("FAKE_CODEX_OVERLOADED");
    let n: i64 = std::fs::read_to_string(&f).unwrap_or_default().trim().parse().unwrap_or(0);
    if f.is_empty() || n <= 0 {
        return false;
    }
    write(f, (n - 1).to_string().as_bytes());
    true
}
