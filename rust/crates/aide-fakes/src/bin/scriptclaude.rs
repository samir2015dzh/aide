//! A stand-in Claude Code for the provider conformance suite: it speaks
//! Claude Code's stream-json protocol as Aide starts it (initialize with a
//! PreToolUse hook, tool calls through that hook, AskUserQuestion as a
//! permission request, partial messages, echoed user messages) and runs
//! each message as a script (`aide_fakes::script`).
//!
//! A message that arrives while a turn runs is taken at the next tool
//! call's end, as Claude Code takes one; one that arrives after the last
//! runs as one more turn. --version and auth status answer as a signed-in
//! Claude Code.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

use aide_fakes::script::{Agent, Question, Tool, run};
use aide_fakes::{lines, lock, panics_end_it, send};
use base64::Engine as _;
use serde_json::{Value, json};

fn main() {
    panics_end_it();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if !args.iter().any(|a| a == "-p") {
        match args.join(" ").as_str() {
            "--version" => println!("2.1.330 (Claude Code)"),
            "auth status" => println!(r#"{{"loggedIn":true,"authMethod":"claude.ai"}}"#),
            _ => {}
        }
        return;
    }
    let after = |names: &[&str]| -> Vec<String> {
        args.windows(2).filter(|w| names.contains(&w[0].as_str())).map(|w| w[1].clone()).collect()
    };
    let id = after(&["--session-id", "--resume"]).pop().unwrap_or_else(|| "script-session".into());
    let dirs = after(&["--add-dir"]).into_iter().map(PathBuf::from).collect();
    let (tx, messages) = channel();
    let answers = Answers::default();
    {
        let (id, answers) = (id.clone(), answers.clone());
        std::thread::spawn(move || read(&id, &tx, &answers));
    }
    let mut s =
        Session { id, dirs, messages, answers, calls: 0, lines: VecDeque::new(), images: vec![], last: String::new() };
    while let Ok(m) = s.messages.recv() {
        s.images.clear();
        s.last.clear();
        s.take(m);
        let _ = run(&mut s);
        send(Some(&json!({"type": "result", "subtype": "success", "is_error": false, "result": s.last,
            "session_id": s.id, "usage": {"input_tokens": 1, "output_tokens": 1}})));
    }
}

struct Message {
    text: String,
    images: Vec<Vec<u8>>,
}

/// Who waits for Aide's control response, by request id.
type Answers = Arc<Mutex<HashMap<String, Sender<Value>>>>;

/// Takes Aide's lines: control requests are answered at once, control
/// responses go to who waits for them, messages are queued.
fn read(id: &str, messages: &Sender<Message>, answers: &Answers) {
    lines(1 << 26, |l| {
        let Ok(l) = serde_json::from_slice::<Value>(l) else { return };
        match l["type"].as_str() {
            Some("control_request") => {
                send(Some(&json!({"type": "control_response",
                    "response": {"subtype": "success", "request_id": l["request_id"], "response": {}}})));
                if l["request"]["subtype"] == "initialize" {
                    send(Some(
                        &json!({"type": "system", "subtype": "init", "session_id": id, "model": "claude-script",
                        "permissionMode": "bypassPermissions"}),
                    ));
                }
            }
            Some("control_response") => {
                let r = &l["response"];
                if let Some(who) = lock(answers).remove(r["request_id"].as_str().unwrap_or_default()) {
                    let _ = who.send(r["response"].clone());
                }
            }
            Some("user") => {
                let content = &l["message"]["content"];
                let mut m = Message { text: content.as_str().unwrap_or_default().into(), images: vec![] };
                for b in content.as_array().into_iter().flatten() {
                    m.text += b["text"].as_str().unwrap_or_default();
                    if let Some(data) = b["source"]["data"].as_str() {
                        m.images.push(base64::prelude::BASE64_STANDARD.decode(data).unwrap_or_default());
                    }
                }
                let _ = messages.send(m);
            }
            _ => {}
        }
    });
}

/// Sends a control request and waits for Aide's response.
fn request(answers: &Answers, id: String, request: Value) -> Value {
    let (tx, rx) = channel();
    lock(answers).insert(id.clone(), tx);
    send(Some(&json!({"type": "control_request", "request_id": id, "request": request})));
    rx.recv().unwrap_or_default()
}

struct Session {
    id: String,
    dirs: Vec<PathBuf>,
    messages: Receiver<Message>,
    answers: Answers,
    calls: usize,
    /// What the running turn has left to run, the images it was sent and
    /// its last reply.
    lines: VecDeque<String>,
    images: Vec<Vec<u8>>,
    last: String,
}

impl Session {
    /// Takes a message into the turn, before what is left of it, and echoes
    /// it as Claude Code does (--replay-user-messages).
    fn take(&mut self, m: Message) {
        send(Some(
            &json!({"type": "user", "message": {"role": "user", "content": m.text}, "isReplay": true, "session_id": self.id}),
        ));
        self.images.extend(m.images);
        for l in m.text.split('\n').rev() {
            self.lines.push_front(l.into());
        }
    }

    fn message(&self, role: &str, block: Value) {
        send(Some(
            &json!({"type": role, "message": {"role": role, "content": [block]}, "parent_tool_use_id": null, "session_id": self.id}),
        ));
    }

    /// A tool call: the assistant's tool_use, Aide's hook, then `run` (when
    /// allowed) and its result.
    fn call(&mut self, name: &str, input: &Value, run: &mut dyn FnMut(&str) -> (String, bool)) {
        self.calls += 1;
        let id = format!("toolu_{:02}", self.calls);
        self.message("assistant", json!({"type": "tool_use", "id": id, "name": name, "input": input}));
        let hook = request(
            &self.answers,
            format!("hook-{}", self.calls),
            json!({"subtype": "hook_callback", "callback_id": "gate", "tool_use_id": id,
                "input": {"hook_event_name": "PreToolUse", "tool_name": name, "tool_input": input, "tool_use_id": id}}),
        );
        let hook = &hook["hookSpecificOutput"];
        let (text, failed) = if hook["permissionDecision"] == "deny" {
            (format!("denied: {}", hook["permissionDecisionReason"].as_str().unwrap_or_default()), true)
        } else {
            run(&id)
        };
        self.message("user", json!({"type": "tool_result", "tool_use_id": id, "content": text, "is_error": failed}));
    }

    /// Messages sent meanwhile are taken now, each before what is left.
    fn steered(&mut self) {
        while let Ok(m) = self.messages.try_recv() {
            self.take(m);
        }
    }
}

impl Agent for Session {
    fn next(&mut self) -> Option<String> {
        self.lines.pop_front()
    }

    fn delta(&mut self, text: &str) {
        send(Some(&json!({"type": "stream_event", "parent_tool_use_id": null, "session_id": self.id,
            "event": {"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": text}}})));
    }

    fn say(&mut self, text: &str) {
        self.last = text.into();
        self.message("assistant", json!({"type": "text", "text": text}));
    }

    fn tool(&mut self, tool: &Tool, run: &mut dyn FnMut() -> (String, bool)) {
        let (name, input) = match tool {
            Tool::Write { path, text } => ("Write", json!({"file_path": path, "content": text})),
            Tool::Shell(command) => ("Bash", json!({"command": command})),
        };
        self.call(name, &input, &mut |_| run());
        self.steered();
    }

    /// Each image's name among the files of the --add-dir directories.
    fn images(&mut self) -> Vec<String> {
        let files = self.dirs.iter().filter_map(|d| std::fs::read_dir(d).ok()).flatten().flatten();
        let files: Vec<_> = files.filter_map(|f| Some((std::fs::read(f.path()).ok()?, f.file_name()))).collect();
        let name =
            |img| files.iter().find(|(b, _)| b == img).map_or("?".into(), |(_, n)| n.to_string_lossy().into_owned());
        self.images.iter().map(name).collect()
    }

    /// Asks with AskUserQuestion, as Claude Code does with Aide as its
    /// permission host: the hook first, then the permission request.
    fn ask(&mut self, q: &Question) -> String {
        let input = json!({"questions": [{"question": q.question, "header": q.header, "multiSelect": false, "options": q.options}]});
        let n = self.calls + 1;
        let (answers, mut answer) = (self.answers.clone(), String::new());
        self.call("AskUserQuestion", &input, &mut |id| {
            let ask =
                json!({"subtype": "can_use_tool", "tool_name": "AskUserQuestion", "input": input, "tool_use_id": id});
            let r = request(&answers, format!("perm-{n}"), ask);
            if r["behavior"] != "allow" {
                let why = r["message"].as_str().unwrap_or_default().to_string();
                answer = format!("declined: {why}");
                return (why, true);
            }
            answer = format!("answer: {}", r["updatedInput"]["answers"][q.question].as_str().unwrap_or_default());
            (answer.clone(), false)
        });
        self.steered();
        answer
    }
}
