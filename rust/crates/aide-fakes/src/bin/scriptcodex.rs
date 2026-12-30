//! A stand-in Codex for the provider conformance suite: it speaks `codex
//! app-server`'s JSON-RPC as Aide starts it (initialize, thread/start or
//! thread/resume, turn/start, turn/steer, item/tool/requestUserInput) and
//! runs each message as a script (`aide_fakes::script`).
//!
//! A message steered into a running turn runs in that turn, after what the
//! turn has left; one steered once the turn ended is refused, as Codex
//! refuses it. --version and login status answer as a signed-in Codex.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};

use aide_fakes::script::{Agent, Question, Tool, run};
use aide_fakes::{lines, lock, nanos, panics_end_it, send};
use serde_json::{Value, json};

fn main() {
    panics_end_it();
    match std::env::args().skip(1).collect::<Vec<_>>().join(" ").as_str() {
        "--version" => return println!("codex-cli 0.178.0"),
        "login status" => return println!("Logged in using ChatGPT"),
        "app-server" => {}
        _ => std::process::exit(2),
    }
    let s = Arc::new(Server::default());
    lines(32 << 20, |l| {
        if let Ok(m) = serde_json::from_slice(l) {
            s.handle(&m);
        }
    });
}

#[derive(Default)]
struct Server {
    state: Mutex<State>,
    items: AtomicUsize,
}

#[derive(Default)]
struct State {
    cwd: PathBuf,
    thread: String,
    turns: usize,
    /// The running turn, "" between turns; what it has left to run and its
    /// messages' images.
    turn: String,
    lines: VecDeque<String>,
    images: Vec<String>,
    /// Who waits for the answer to a request of ours, by its id.
    answers: HashMap<u64, Sender<Value>>,
    asks: u64,
}

impl State {
    /// Adds a message's script to the running turn.
    fn take(&mut self, input: &Value) {
        for x in input.as_array().into_iter().flatten() {
            let of = |k: &str| x[k].as_str().unwrap_or_default();
            match of("type") {
                "text" => self.lines.extend(of("text").split('\n').filter(|l| !l.trim().is_empty()).map(String::from)),
                "localImage" => self.images.push(of("path").into()),
                _ => {}
            }
        }
    }
}

fn notify(method: &str, params: Value) {
    send(Some(&json!({"method": method, "params": params})));
}

impl Server {
    fn handle(self: &Arc<Self>, m: &Value) {
        let (id, p) = (&m["id"], &m["params"]);
        let of = |k: &str| p[k].as_str().unwrap_or_default().to_string();
        let reply = |result: Value| send(Some(&json!({"id": id, "result": result})));
        let fail = |message: &str| send(Some(&json!({"id": id, "error": {"code": -32600, "message": message}})));
        let mut s = lock(&self.state);
        match m["method"].as_str() {
            None => {
                if let Some(who) = id.as_u64().and_then(|id| s.answers.remove(&id)) {
                    let _ = who.send(m["result"].clone());
                }
            }
            Some("initialize") => reply(json!({"userAgent": "scriptcodex/1.0"})),
            Some("thread/start" | "thread/resume") => {
                s.cwd = of("cwd").into();
                s.thread = of("threadId");
                if s.thread.is_empty() {
                    s.thread = format!("thr_{}_{}", std::process::id(), nanos());
                }
                reply(json!({"thread": {"id": s.thread}, "model": "gpt-script", "reasoningEffort": "low"}));
            }
            Some("thread/unarchive") => fail(&format!("no archived rollout found for thread id {}", of("threadId"))),
            Some("turn/start") => {
                s.turns += 1;
                s.turn = format!("turn_{}", s.turns);
                s.take(&p["input"]);
                let turn = Turn { server: self.clone(), id: s.turn.clone() };
                reply(json!({"turn": {"id": turn.id}}));
                std::thread::spawn(move || turn.run());
            }
            Some("turn/steer") if s.turn.is_empty() || s.turn != of("expectedTurnId") => {
                fail("no active turn to steer")
            }
            Some("turn/steer") => {
                s.take(&p["input"]);
                reply(json!({"turnId": s.turn}));
            }
            Some(_) if !id.is_null() => reply(json!({})),
            Some(_) => {}
        }
    }

    fn item(&self) -> String {
        format!("item_{}", self.items.fetch_add(1, Ordering::Relaxed) + 1)
    }
}

struct Turn {
    server: Arc<Server>,
    id: String,
}

impl Turn {
    fn run(mut self) {
        notify("turn/started", json!({"turn": {"id": self.id}}));
        let _ = run(&mut self);
        notify("turn/completed", json!({"turn": {"id": self.id, "status": "completed"}}));
    }
}

impl Agent for Turn {
    /// None left, the turn ends then and there, so a message steered after
    /// it is refused.
    fn next(&mut self) -> Option<String> {
        let mut s = lock(&self.server.state);
        let next = s.lines.pop_front();
        if next.is_none() {
            s.turn.clear();
            s.images.clear();
        }
        next
    }

    fn delta(&mut self, text: &str) {
        notify("item/agentMessage/delta", json!({"itemId": "item_draft", "delta": text}));
    }

    fn say(&mut self, text: &str) {
        notify("item/completed", json!({"item": {"id": self.server.item(), "type": "agentMessage", "text": text}}));
    }

    fn tool(&mut self, tool: &Tool, run: &mut dyn FnMut() -> (String, bool)) {
        let mut item = match tool {
            Tool::Write { path, .. } => {
                json!({"type": "fileChange", "changes": [{"path": path, "kind": {"type": "add"}, "diff": ""}]})
            }
            Tool::Shell(command) => json!({"type": "commandExecution", "command": command}),
        };
        item["id"] = self.server.item().into();
        item["status"] = "inProgress".into();
        notify("item/started", json!({"item": item}));
        let (out, failed) = run();
        item["status"] = if failed { "failed" } else { "completed" }.into();
        if matches!(tool, Tool::Shell(_)) {
            item["exitCode"] = i32::from(failed).into();
            item["aggregatedOutput"] = out.into();
        }
        notify("item/completed", json!({"item": item}));
    }

    fn images(&mut self) -> Vec<String> {
        let name = |p: &String| Path::new(p).file_name().unwrap_or_default().to_string_lossy().into_owned();
        lock(&self.server.state).images.iter().map(name).collect()
    }

    /// Asks with requestUserInput and waits for the answer.
    fn ask(&mut self, q: &Question) -> String {
        let (tx, answer) = channel();
        let (id, thread) = {
            let mut s = lock(&self.server.state);
            s.asks += 1;
            let id = 1000 + s.asks;
            s.answers.insert(id, tx);
            (id, s.thread.clone())
        };
        send(Some(&json!({"id": id, "method": "item/tool/requestUserInput", "params": {
            "threadId": thread, "turnId": self.id, "itemId": format!("ask_{id}"),
            "questions": [{"id": "q1", "header": q.header, "question": q.question, "isOther": false, "isSecret": false,
                "options": q.options}]}})));
        let r = answer.recv().unwrap_or_default();
        let given = r["answers"]["q1"]["answers"].as_array().into_iter().flatten().filter_map(Value::as_str);
        format!("answer: {}", given.collect::<Vec<_>>().join(", "))
    }

    fn dir(&self) -> PathBuf {
        lock(&self.server.state).cwd.clone()
    }
}
