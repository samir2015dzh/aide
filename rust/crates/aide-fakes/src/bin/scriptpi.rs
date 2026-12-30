//! A stand-in pi, oh-my-pi and ZCode for the provider conformance suite: it
//! speaks the protocol each is started with and runs each prompt as a
//! script (`aide_fakes::script`).
//!
//! Started as `scriptpi --mode rpc` it is pi (JSONL commands and events),
//! as `--mode rpc-ui` oh-my-pi (the same, opened with a v2 ready line), and
//! as `app-server --stdio` ZCode (JSON-RPC 2.0, threads and turns). An
//! interrupt ends the running turn at its next step. --version and
//! --list-models answer as pi's do.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use aide_fakes::script::{Agent, Tool, run};
use aide_fakes::{append, lines, panics_end_it, send};
use serde_json::{Value, json};

fn main() {
    panics_end_it();
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["--version", ..] => println!("scriptpi 1.0.0"),
        ["--list-models", ..] => println!("Available models:\nscript/one  Script One\nscript/two"),
        ["app-server", ..] => zcode(),
        ["--mode", mode, ..] => {
            let session = args.windows(2).find(|w| w[0] == "--session").map(|w| w[1].as_str());
            pi(mode == "rpc-ui", session);
        }
        _ => {
            eprintln!("scriptpi: unknown arguments {args:?}");
            std::process::exit(2);
        }
    }
}

/// The turns running, all told to stop at once; ended before the program.
#[derive(Default)]
struct Turns {
    stopped: Arc<AtomicBool>,
    running: Vec<std::thread::JoinHandle<()>>,
}

impl Turns {
    fn start(&mut self, script: &str, zcode: Option<String>) {
        self.stopped.store(false, Ordering::Relaxed);
        let lines = script.split('\n').map(String::from).collect();
        let mut turn = Turn { zcode, lines, stopped: self.stopped.clone(), calls: 0, drafted: false };
        self.running.push(std::thread::spawn(move || {
            if turn.zcode.is_none() {
                send(Some(&json!({"type": "agent_start"})));
            }
            let end = run(&mut turn);
            turn.end(end);
        }));
    }

    fn stop(&self) {
        self.stopped.store(true, Ordering::Relaxed);
    }

    fn wait(self) {
        for t in self.running {
            let _ = t.join();
        }
    }
}

struct Turn {
    /// ZCode's turn id; None for pi.
    zcode: Option<String>,
    lines: VecDeque<String>,
    stopped: Arc<AtomicBool>,
    calls: usize,
    drafted: bool,
}

fn notify(method: &str, params: Value) {
    send(Some(&json!({"jsonrpc": "2.0", "method": method, "params": params})));
}

impl Turn {
    fn end(&self, end: Result<(), String>) {
        match (&self.zcode, end) {
            (None, Ok(())) => send(Some(&json!({"type": "agent_end"}))),
            (None, Err(e)) => send(Some(&json!({"type": "error", "error": e}))),
            (Some(id), Ok(())) => notify("turn/completed", json!({"turn": {"id": id, "status": "completed"}})),
            (Some(id), Err(e)) => {
                notify("turn/completed", json!({"turn": {"id": id, "status": "failed", "error": {"message": e}}}))
            }
        }
    }
}

impl Agent for Turn {
    fn next(&mut self) -> Option<String> {
        if self.stopped.load(Ordering::Relaxed) { None } else { self.lines.pop_front() }
    }

    fn delta(&mut self, text: &str) {
        self.drafted = true;
        if self.zcode.is_some() {
            return notify("item/agentMessage/delta", json!({"delta": text}));
        }
        send(Some(&json!({"type": "message_update", "assistantMessageEvent": {"type": "text_delta", "delta": text}})));
    }

    /// After drafts, the reply they made.
    fn say(&mut self, text: &str) {
        if !self.drafted {
            self.delta(text);
        }
        self.drafted = false;
        if self.zcode.is_some() {
            return notify("item/completed", json!({"item": {"type": "agentMessage", "text": text}}));
        }
        send(Some(&json!({"type": "turn_end"})));
    }

    fn tool(&mut self, tool: &Tool, run: &mut dyn FnMut() -> (String, bool)) {
        self.calls += 1;
        let id = format!("call_{}", self.calls);
        let (name, input) = match tool {
            Tool::Write { path, text } => ("write", json!({"path": path, "content": text})),
            Tool::Shell(command) => ("bash", json!({"command": command})),
        };
        if self.zcode.is_some() {
            notify("item/started", json!({"item": {"type": "commandExecution", "id": id, "command": input}}));
            let (out, failed) = run();
            let status = if failed { "failed" } else { "completed" };
            let item = json!({"type": "commandExecution", "id": id, "status": status, "aggregatedOutput": out});
            return notify("item/completed", json!({"item": item}));
        }
        send(Some(&json!({"type": "tool_execution_start", "toolCallId": id, "toolName": name, "args": input})));
        let (out, failed) = run();
        send(Some(
            &json!({"type": "tool_execution_end", "toolCallId": id, "toolName": name, "result": out, "isError": failed}),
        ));
        send(Some(&json!({"type": "turn_end"}))); // a model call
    }
}

/// pi's side: prompt and abort commands; message_update, tool_execution,
/// turn_end (a model call) and agent_end (the prompt) events.
fn pi(ui: bool, session: Option<&str>) {
    if ui {
        send(Some(&json!({"type": "ready", "protocolVersion": 2})));
    }
    let mut turns = Turns::default();
    lines(1 << 24, |l| {
        let Ok(c) = serde_json::from_slice::<Value>(l) else { return };
        let done = || send(Some(&json!({"type": "response", "id": c["id"], "command": c["type"], "success": true})));
        match c["type"].as_str() {
            Some("negotiate_protocol") => done(),
            Some("abort") => {
                turns.stop();
                done();
            }
            Some("prompt") => {
                if let Some(file) = session {
                    append(file, c["message"].to_string().as_bytes(), 0o644);
                }
                done();
                turns.start(c["message"].as_str().unwrap_or_default(), None);
            }
            _ => {}
        }
    });
    turns.wait();
}

/// ZCode's side: JSON-RPC requests initialize, thread/start, thread/resume,
/// turn/start and turn/interrupt; item and turn notifications.
fn zcode() {
    let mut turns = Turns::default();
    let (mut threads, mut started) = (0, 0);
    lines(1 << 24, |l| {
        let Ok(req) = serde_json::from_slice::<Value>(l) else { return };
        let Some(method) = req["method"].as_str() else { return };
        let result = |v: Value| send(Some(&json!({"jsonrpc": "2.0", "id": req["id"], "result": v})));
        let fail = |code: i32, message: String| {
            send(Some(&json!({"jsonrpc": "2.0", "id": req["id"], "error": {"code": code, "message": message}})));
        };
        match method {
            "initialize" => result(json!({"capabilities": {}})),
            "thread/start" => {
                threads += 1;
                result(json!({"thread": {"id": format!("zth-{}-{threads}", std::process::id())}}));
            }
            "thread/resume" => match req["params"]["threadId"].as_str().unwrap_or_default() {
                id if id.starts_with("zth-") => result(json!({"thread": {"id": id}})),
                id => fail(-32600, format!("thread not found: {id}")),
            },
            "turn/interrupt" => {
                turns.stop();
                result(json!({}));
            }
            "turn/start" => {
                started += 1;
                let id = format!("zt-{started}");
                result(json!({"turn": {"id": id}}));
                let input = req["params"]["input"].as_array().into_iter().flatten();
                let text: Vec<_> = input.filter_map(|i| i["text"].as_str()).collect();
                turns.start(&text.join("\n"), Some(id));
            }
            _ => fail(-32601, format!("method not found: {method}")),
        }
    });
    turns.wait();
}
