//! A small MCP client over a server's stdin and stdout, as the agents Aide
//! drives use the servers it gives them: it starts one, lists its tools or
//! calls one, and has it end.

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// How an agent is told to start a server.
#[derive(Clone, Default)]
pub struct Server {
    pub command: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

pub struct Client {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<Vec<u8>>,
    until: Instant,
    last: u64,
}

impl Client {
    /// Starts the server and initializes it; it and every call after it have
    /// `within` together.
    pub fn connect(s: &Server, within: Duration) -> Result<Client, String> {
        let mut child = Command::new(&s.command)
            .args(&s.args)
            .envs(s.env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("exec: {:?}: {}", s.command, aide_base::gofile::errno_text(&e)))?;
        let stdin = child.stdin.take();
        let out = child.stdout.take().expect("a piped stdout");
        let (tx, lines) = channel();
        std::thread::spawn(move || {
            for l in BufReader::new(out).split(b'\n').map_while(Result::ok) {
                if tx.send(l).is_err() {
                    return;
                }
            }
        });
        let mut c = Client { child, stdin, lines, until: Instant::now() + within, last: 0 };
        c.request(
            "initialize",
            json!({"protocolVersion": "2025-11-25", "capabilities": {"roots": {"listChanged": true}},
                "clientInfo": {"name": "fakeacp", "version": "1"}}),
        )?;
        c.write(&json!({"jsonrpc": "2.0", "method": "notifications/initialized", "params": {}}))?;
        Ok(c)
    }

    fn write(&mut self, v: &Value) -> Result<(), String> {
        let stdin = self.stdin.as_mut().expect("open until it is dropped");
        stdin.write_all(format!("{v}\n").as_bytes()).and_then(|()| stdin.flush()).map_err(|e| e.to_string())
    }

    fn request(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.last += 1;
        let id = self.last;
        self.write(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))?;
        loop {
            let line = match self.lines.recv_timeout(self.until.saturating_duration_since(Instant::now())) {
                Ok(l) => l,
                Err(RecvTimeoutError::Timeout) => {
                    return Err(format!("calling {method:?}: context deadline exceeded"));
                }
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(format!("calling {method:?}: connection closed: EOF"));
                }
            };
            let Ok(mut m) = serde_json::from_slice::<Value>(&line) else { continue };
            if let Some(asked) = m["method"].as_str() {
                if let Some(id) = m.get("id") {
                    let answer = match asked {
                        "ping" => json!({"jsonrpc": "2.0", "id": id, "result": {}}),
                        "roots/list" => json!({"jsonrpc": "2.0", "id": id, "result": {"roots": []}}),
                        _ => {
                            json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "method not found"}})
                        }
                    };
                    self.write(&answer)?;
                }
            } else if m["id"].as_u64() == Some(id) {
                if let Some(e) = m.get("error") {
                    return Err(format!("calling {method:?}: {}", e["message"].as_str().unwrap_or_default()));
                }
                return Ok(m["result"].take());
            }
        }
    }

    /// The names of the server's tools (its first page).
    pub fn tools(&mut self) -> Result<Vec<String>, String> {
        let res = self.request("tools/list", json!({}))?;
        let tools = res["tools"].as_array().map(Vec::as_slice).unwrap_or_default();
        Ok(tools.iter().filter_map(|t| Some(t["name"].as_str()?.to_string())).collect())
    }

    /// Calls a tool: the text it gave, and whether it failed.
    pub fn call(&mut self, name: &str, args: &Value) -> Result<(String, bool), String> {
        let res = self.request("tools/call", json!({"name": name, "arguments": args}))?;
        let content = res["content"].as_array().map(Vec::as_slice).unwrap_or_default();
        let text: Vec<&str> =
            content.iter().filter(|c| c["type"] == "text").filter_map(|c| c["text"].as_str()).collect();
        Ok((text.join("\n"), res["isError"] == true))
    }
}

impl Drop for Client {
    /// The end of its input tells the server to end; one that has not after
    /// 5 seconds is killed.
    fn drop(&mut self) {
        drop(self.stdin.take());
        let end = Instant::now() + Duration::from_secs(5);
        while matches!(self.child.try_wait(), Ok(None)) {
            if Instant::now() >= end {
                let _ = self.child.kill();
                let _ = self.child.wait();
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}
