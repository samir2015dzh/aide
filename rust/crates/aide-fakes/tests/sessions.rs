//! One scripted session with each stand-in, as the tests' programs talk to
//! them.

use std::io::{BufRead, BufReader, Lines, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use serde_json::{Value, json};

struct Agent {
    child: Child,
    stdin: ChildStdin,
    out: Lines<BufReader<ChildStdout>>,
}

impl Agent {
    fn start(bin: &str, args: &[&str], env: &[(&str, &str)]) -> Agent {
        let mut c = Command::new(bin);
        c.args(args).envs(env.iter().copied()).stdin(Stdio::piped()).stdout(Stdio::piped());
        let mut child = c.spawn().unwrap();
        let (stdin, out) = (child.stdin.take().unwrap(), BufReader::new(child.stdout.take().unwrap()).lines());
        Agent { child, stdin, out }
    }

    fn send(&mut self, v: Value) {
        writeln!(self.stdin, "{v}").unwrap();
    }

    fn next(&mut self) -> Value {
        serde_json::from_str(&self.out.next().expect("a line").unwrap()).unwrap()
    }

    /// The first message `is` holds for, and those before it.
    fn until(&mut self, is: impl Fn(&Value) -> bool) -> (Value, Vec<Value>) {
        let mut before = Vec::new();
        loop {
            let v = self.next();
            if is(&v) {
                return (v, before);
            }
            before.push(v);
        }
    }

    fn ask(&mut self, id: u64, method: &str, params: Value) -> (Value, Vec<Value>) {
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        self.until(|v| v["id"] == id && v.get("method").is_none())
    }

    fn end(self) {
        let Agent { mut child, stdin, .. } = self;
        drop(stdin);
        assert!(child.wait().unwrap().success());
    }
}

fn path(p: &Path) -> &str {
    p.to_str().unwrap()
}

/// What the agent said in these messages.
fn said(v: &[Value]) -> String {
    let chunks = v.iter().map(|v| &v["params"]["update"]).filter(|u| u["sessionUpdate"] == "agent_message_chunk");
    chunks.filter_map(|u| u["content"]["text"].as_str()).collect()
}

#[test]
fn fakeacp() {
    let t = tempfile::tempdir().unwrap();
    let env = [("FAKE_ACP_STATE", path(t.path())), ("FAKE_ACP_MODELS", "a,b")];
    let mut a = Agent::start(env!("CARGO_BIN_EXE_fakeacp"), &["acp"], &env);
    let (init, _) = a.ask(1, "initialize", json!({"protocolVersion": 1}));
    assert_eq!(init["result"]["agentCapabilities"]["loadSession"], true);
    assert!(init["result"]["authMethods"].is_null());
    let (new, _) = a.ask(2, "session/new", json!({"cwd": path(t.path()), "mcpServers": []}));
    let sid = new["result"]["sessionId"].clone();
    assert_eq!(a.ask(3, "session/set_model", json!({"sessionId": sid, "modelId": "b"})).0["result"], json!({}));

    // A tool asks first; the answer lets it run.
    let text = "say hello there\nwrite d/f.txt one two\nconfig\nhistory";
    a.send(json!({"id": 4, "method": "session/prompt",
        "params": {"sessionId": sid, "prompt": [{"type": "text", "text": text}]}}));
    let (asked, before) = a.until(|v| v["method"] == "session/request_permission");
    assert_eq!(said(&before), "hello there");
    a.send(json!({"id": asked["id"], "result": {"outcome": {"outcome": "selected", "optionId": "allow-once"}}}));
    let (end, before) = a.until(|v| v["id"] == 4);
    assert_eq!(end["result"]["stopReason"], "end_turn");
    assert_eq!(said(&before), "config: b  history: 1 turns");
    assert_eq!(std::fs::read_to_string(t.path().join("d/f.txt")).unwrap(), "one two\n");

    // A cancel ends a turn that waits.
    let prompt = json!({"sessionId": sid, "prompt": [{"type": "text", "text": "say on it\nsleep 1m"}]});
    a.send(json!({"id": 5, "method": "session/prompt", "params": prompt}));
    a.until(|v| v["params"]["update"]["content"]["text"] == " it");
    a.send(json!({"method": "session/cancel", "params": {"sessionId": sid}}));
    assert_eq!(a.until(|v| v["id"] == 5).0["result"]["stopReason"], "cancelled");
    a.end();

    // Another process loads the session.
    let mut a = Agent::start(env!("CARGO_BIN_EXE_fakeacp"), &["acp"], &env);
    let (_, before) = a.ask(1, "session/load", json!({"sessionId": sid, "cwd": path(t.path())}));
    assert_eq!(said(&before), format!("replayed {text}replayed say on it\nsleep 1m"));
    a.end();
}

/// It takes the servers it is given: this test's own program is one.
#[test]
fn fakeacp_uses_mcp_servers() {
    let t = tempfile::tempdir().unwrap();
    let me = std::env::current_exe().unwrap();
    let server = json!({"name": "x", "command": path(&me), "args": ["mcp_server", "--exact", "--nocapture"],
        "env": [{"name": "AIDE_TEST_MCP", "value": "1"}]});
    let mut a = Agent::start(env!("CARGO_BIN_EXE_fakeacp"), &[], &[("FAKE_ACP_STATE", path(t.path()))]);
    let (new, _) = a.ask(1, "session/new", json!({"cwd": path(t.path()), "mcpServers": [server]}));
    let text = "mcp-tools\nmcp-call echo {\"x\":1}\nmcp-call fail";
    let prompt = json!({"sessionId": new["result"]["sessionId"], "prompt": [{"type": "text", "text": text}]});
    let (_, before) = a.ask(2, "session/prompt", prompt);
    assert_eq!(said(&before), "mcp-tools: echo,failecho {\"x\":1}\nmorefail null\nmore");
    assert_eq!(before.last().unwrap()["params"]["update"]["content"]["text"], "fail null\nmore");
    let failed = before.iter().filter(|v| v["params"]["update"]["status"] == "failed").count();
    assert_eq!(failed, 1);
    a.end();
}

/// Not a test unless it is asked to be the server of the one above.
#[test]
fn mcp_server() {
    if std::env::var_os("AIDE_TEST_MCP").is_none() {
        return;
    }
    for l in std::io::stdin().lines() {
        let m: Value = serde_json::from_str(&l.unwrap()).unwrap();
        let p = &m["params"];
        let result = match m["method"].as_str().unwrap() {
            "initialize" => json!({"protocolVersion": p["protocolVersion"], "capabilities": {}}),
            "tools/list" => json!({"tools": [{"name": "fail"}, {"name": "echo"}]}),
            "tools/call" => {
                let name = p["name"].as_str().unwrap();
                json!({"isError": name == "fail", "content": [
                    {"type": "text", "text": format!("{name} {}", p["arguments"])}, {"type": "text", "text": "more"}]})
            }
            _ => continue,
        };
        println!("\n{}", json!({"jsonrpc": "2.0", "id": m["id"], "result": result}));
    }
    std::process::exit(0);
}

#[test]
fn fakeclaude() {
    let t = tempfile::tempdir().unwrap();
    let env = [("FAKE_CLAUDE_DIR", path(t.path())), ("FAKE_CLAUDE_NO_MODE", "auto")];
    let bin = env!("CARGO_BIN_EXE_fakeclaude");
    let run = |args: &[&str], input: &str| {
        let mut c = Command::new(bin);
        c.args(args).envs(env).env_remove("CLAUDE_CONFIG_DIR").stdin(Stdio::piped());
        let mut c = c.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        c.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
        let out = c.wait_with_output().unwrap();
        (out.status.code(), String::from_utf8(out.stdout).unwrap(), String::from_utf8(out.stderr).unwrap())
    };
    assert_eq!(run(&["auth", "status"], "").1, "{\"loggedIn\":false}\n");
    let (code, _, err) = run(&["auth", "login"], "bad\n");
    assert_eq!((code, err.as_str()), (Some(1), "OAuth error: Invalid code\n"));
    assert!(run(&["auth", "login"], "good-code\n").1.ends_with("prompted > Login successful.\n"));
    assert_eq!(run(&["auth", "status"], "").1, "{\"loggedIn\":true}\n");

    let mut a = Agent::start(bin, &["-p", "--permission-mode", "plan", "--session-id", "s1"], &env);
    let request = |r: Value| json!({"type": "control_request", "request_id": "r", "request": r});
    a.send(request(json!({"subtype": "initialize"})));
    let (init, _) = a.until(|v| v["subtype"] == "init");
    assert_eq!((&init["permissionMode"], &init["session_id"]), (&json!("plan"), &json!("s1")));
    a.send(request(json!({"subtype": "set_permission_mode", "mode": "auto"})));
    assert_eq!(a.next()["permissionMode"], "default");
    a.send(request(json!({"subtype": "generate_session_title", "description": " 一二三四五六七八九十多 "})));
    assert_eq!(a.next()["response"]["response"]["title"], "标题：一二三四五六七八九十");
    a.send(json!({"type": "user", "message": {"content": "/rename new name"}}));
    let (end, before) = a.until(|v| v["type"] == "result");
    assert_eq!((&end["result"], &before[1]["title"]), (&json!("renamed"), &json!("new name")));
    a.end();
    let mut a = Agent::start(bin, &["-p", "--resume", "s1"], &env);
    assert_eq!(a.next()["title"], "new name");
    a.end();
}

#[test]
fn fakecodex() {
    let t = tempfile::tempdir().unwrap();
    let log = t.path().join("log");
    let env = [
        ("FAKE_CODEX_TURN_MS", "10"),
        ("FAKE_CODEX_THREADS", path(t.path())),
        ("FAKE_CODEX_LOG", path(&log)),
        ("FAKE_CODEX_CONFIG", r#"{"model":"gpt-fake-small"}"#),
    ];
    let bin = env!("CARGO_BIN_EXE_fakecodex");
    let mut a = Agent::start(bin, &[], &env);
    // The parameters are logged as they were written.
    let params = format!("{{\"cwd\": {}, \"b\":1,  \"a\":2}}", json!(path(t.path())));
    writeln!(a.stdin, "{{\"id\":1,\"method\":\"thread/start\",\"params\":{params}}}").unwrap();
    let started = a.next();
    assert_eq!(std::fs::read_to_string(&log).unwrap(), format!("{params}\n"));
    assert_eq!(started["result"]["reasoningEffort"], "low");
    let thread = started["result"]["thread"]["id"].clone();
    a.send(json!({"id": 2, "method": "turn/start", "params": {"input": [{"type": "text", "text": "do it"}]}}));
    let (end, before) = a.until(|v| v["method"] == "turn/completed");
    assert_eq!(end["params"]["turn"]["status"], "completed");
    assert!(before.iter().any(|v| v["params"]["item"]["text"] == "done: do it"));
    assert_eq!(std::fs::read_to_string(t.path().join("fake-turn_1-0.txt")).unwrap(), "do it\n");
    let thread = json!({"threadId": thread});
    assert_eq!(a.ask(3, "thread/archive", thread.clone()).0["result"], json!({}));
    assert_eq!(a.ask(4, "thread/resume", thread.clone()).0["error"]["code"], -32600);
    a.end();

    // A resumed thread's total goes on; an interrupt ends the turn.
    let mut a = Agent::start(bin, &[], &[&env[1..], &[("FAKE_CODEX_TURN_MS", "60000")]].concat());
    a.ask(1, "thread/unarchive", thread.clone());
    a.ask(2, "thread/resume", thread);
    a.send(json!({"id": 3, "method": "turn/start", "params": {"input": []}}));
    let (tokens, _) = a.until(|v| v["method"] == "thread/tokenUsage/updated");
    assert_eq!(tokens["params"]["tokenUsage"]["total"]["inputTokens"], 400);
    a.send(json!({"id": 4, "method": "turn/interrupt"}));
    let (end, _) = a.until(|v| v["method"] == "turn/completed");
    assert_eq!(end["params"]["turn"]["status"], "interrupted");
    a.end();
}
