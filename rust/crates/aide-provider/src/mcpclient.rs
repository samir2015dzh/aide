//! The fake's MCP client: what an agent does with the stdio MCP servers
//! Aide gives it (the Go fake uses the MCP Go SDK's client and command
//! transport): it starts the server, initializes, lists the tools and calls
//! one, as newline-delimited JSON-RPC 2.0 on the server's stdin and stdout.

use std::process::Stdio;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout};

use crate::{Error, McpServer};

/// The protocol version the client asks for (the Go SDK's latest).
const PROTOCOL_VERSION: &str = "2025-06-18";

/// A connected MCP server; killed when dropped.
pub(crate) struct Client {
    _child: Child,
    stdin: ChildStdin,
    stdout: Lines<BufReader<ChildStdout>>,
    next_id: u64,
}

/// What a tool call gave: its text content, and whether it failed.
pub(crate) struct CallResult {
    pub(crate) text: String,
    pub(crate) is_error: bool,
}

impl Client {
    /// `connect`: starts the server with this process's environment and
    /// its own, and initializes it.
    pub(crate) async fn connect(m: &McpServer) -> Result<Client, Error> {
        let mut cmd = tokio::process::Command::new(&m.command);
        cmd.args(&m.args).envs(&m.env).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        cmd.kill_on_drop(true);
        let mut child = cmd.spawn().map_err(|e| Error::from(e).wrap("starting the tools"))?;
        let stdin = child.stdin.take().expect("piped stdin");
        let stdout = BufReader::new(child.stdout.take().expect("piped stdout")).lines();
        let mut c = Client { _child: child, stdin, stdout, next_id: 0 };
        c.request(
            "initialize",
            json!({
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": {},
                "clientInfo": {"name": "fake", "version": "1"},
            }),
        )
        .await
        .map_err(|e| e.wrap("starting the tools"))?;
        c.notify("notifications/initialized", json!({})).await.map_err(|e| e.wrap("starting the tools"))?;
        Ok(c)
    }

    async fn write(&mut self, msg: &Value) -> Result<(), Error> {
        let mut b = serde_json::to_vec(msg).map_err(|e| Error::new(e.to_string()))?;
        b.push(b'\n');
        self.stdin.write_all(&b).await?;
        self.stdin.flush().await?;
        Ok(())
    }

    async fn notify(&mut self, method: &str, params: Value) -> Result<(), Error> {
        self.write(&json!({"jsonrpc": "2.0", "method": method, "params": params})).await
    }

    /// One request and its result; the server's own requests meanwhile are
    /// answered (ping) or refused, its notifications passed over.
    async fn request(&mut self, method: &str, params: Value) -> Result<Value, Error> {
        self.next_id += 1;
        let id = self.next_id;
        self.write(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})).await?;
        loop {
            let Some(line) = self.stdout.next_line().await? else {
                return Err(Error::new(format!("calling \"{method}\": connection closed: EOF")));
            };
            let Ok(msg) = serde_json::from_str::<Value>(&line) else { continue };
            if let Some(m) = msg.get("method").and_then(Value::as_str) {
                if let Some(rid) = msg.get("id") {
                    let reply = if m == "ping" {
                        json!({"jsonrpc": "2.0", "id": rid, "result": {}})
                    } else {
                        json!({"jsonrpc": "2.0", "id": rid, "error": {"code": -32601, "message": "method not found"}})
                    };
                    self.write(&reply).await?;
                }
                continue;
            }
            if msg.get("id").and_then(Value::as_u64) != Some(id) {
                continue;
            }
            if let Some(e) = msg.get("error") {
                let text = e.get("message").and_then(Value::as_str).unwrap_or("error");
                return Err(Error::new(format!("calling \"{method}\": {text}")));
            }
            return Ok(msg.get("result").cloned().unwrap_or(Value::Null));
        }
    }

    /// `ListTools`: the server's tools' names, every page.
    pub(crate) async fn tool_names(&mut self) -> Result<Vec<String>, Error> {
        let mut names = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let params = match &cursor {
                Some(c) => json!({"cursor": c}),
                None => json!({}),
            };
            let res = self.request("tools/list", params).await?;
            for t in res.get("tools").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]) {
                if let Some(n) = t.get("name").and_then(Value::as_str) {
                    names.push(n.to_string());
                }
            }
            match res.get("nextCursor").and_then(Value::as_str) {
                Some(c) if !c.is_empty() => cursor = Some(c.to_string()),
                _ => return Ok(names),
            }
        }
    }

    /// `CallTool`: calls name with args (None: none); its text content,
    /// joined by lines.
    pub(crate) async fn call(&mut self, name: &str, args: Option<Value>) -> Result<CallResult, Error> {
        let mut params = json!({"name": name});
        if let Some(a) = args {
            params["arguments"] = a;
        }
        let res = self.request("tools/call", params).await?;
        let mut out = Vec::new();
        for c in res.get("content").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]) {
            if c.get("type").and_then(Value::as_str) == Some("text")
                && let Some(t) = c.get("text").and_then(Value::as_str)
            {
                out.push(t.to_string());
            }
        }
        Ok(CallResult { text: out.join("\n"), is_error: res.get("isError").and_then(Value::as_bool).unwrap_or(false) })
    }
}
