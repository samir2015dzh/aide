//! `trace`: an opt-in log of what agent products send with their MCP calls,
//! to learn what tells one caller from another (several Grok bots share a
//! connection: docs/agent-messages.md §6.3). `Config::trace` (the relay's
//! AIDE_MCP_TRACE) lists the connection, account or owner ids whose
//! requests are logged. It never logs the token, cookies, client addresses
//! or tool arguments.

use std::sync::Arc;

use serde_json::{Map, Value};

use crate::gateway::Gateway;
use crate::web::Req;

/// `traceSkip`: the headers a trace leaves out.
const SKIP: &[&str] = &[
    "authorization",
    "cookie",
    "cf-connecting-ip",
    "true-client-ip",
    "x-forwarded-for",
    "x-real-ip",
    "forwarded",
    "cf-ipcountry",
];

/// `http.CanonicalHeaderKey`, for names hyper keeps in lower case.
fn canonical(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut upper = true;
    for c in name.chars() {
        out.push(if upper { c.to_ascii_uppercase() } else { c });
        upper = c == '-';
    }
    out
}

/// What a trace keeps of one JSON-RPC message (`rpcTrace`).
fn message(m: &Value) -> Value {
    let p = m.get("params");
    let field = |k: &str| p.and_then(|p| p.get(k));
    let mut e = Map::new();
    e.insert("method".into(), Value::String(m.get("method").and_then(Value::as_str).unwrap_or("").into()));
    if let Some(name) = field("name").and_then(Value::as_str).filter(|n| !n.is_empty()) {
        e.insert("tool".into(), name.into());
    }
    if let Some(info) = field("clientInfo").filter(|v| !v.is_null()) {
        e.insert("clientInfo".into(), info.clone());
        e.insert("protocolVersion".into(), field("protocolVersion").and_then(Value::as_str).unwrap_or("").into());
        e.insert("capabilities".into(), field("capabilities").cloned().unwrap_or(Value::Null));
    }
    if let Some(meta) = field("_meta").filter(|v| !v.is_null()) {
        e.insert("_meta".into(), meta.clone());
    }
    if let Some(args) = field("arguments").filter(|v| !v.is_null()) {
        let mut names: Vec<Value> =
            args.as_object().map(|o| o.keys().map(|k| Value::String(k.clone())).collect()).unwrap_or_default();
        names.sort_by(|a, b| a.as_str().cmp(&b.as_str()));
        e.insert("argumentNames".into(), Value::Array(names));
    }
    Value::Object(e)
}

impl Gateway {
    /// Logs the request r of connection conn, if the trace names it.
    pub(crate) fn trace(self: &Arc<Self>, r: &Req, conn: &str) {
        if self.trace.is_empty() {
            return;
        }
        let Ok(Some(c)) = self.db.get_connection(conn) else { return };
        if ![&c.id, &c.account_id, &c.owner_id].iter().any(|id| self.trace.contains(*id)) {
            return;
        }
        let mut headers = Map::new();
        for name in r.headers.keys() {
            if SKIP.contains(&name.as_str()) {
                continue;
            }
            let values: Vec<&str> = r.headers.get_all(name).iter().filter_map(|v| v.to_str().ok()).collect();
            headers.insert(canonical(name.as_str()), Value::String(values.join(", ")));
        }
        let body = &r.body[..r.body.len().min(1 << 20)];
        let rpc: Vec<Value> = match serde_json::from_slice::<Value>(body) {
            Ok(Value::Array(msgs)) => msgs.iter().map(message).collect(),
            Ok(one) => vec![message(&one)],
            Err(_) => vec![message(&Value::Null)],
        };
        self.info(
            "mcp trace",
            &[
                ("connection", c.id.clone()),
                ("client", c.client_name.clone()),
                ("http", r.method.to_string()),
                ("headers", Value::Object(headers).to_string()),
                ("rpc", Value::Array(rpc).to_string()),
            ],
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_names_never_values() {
        assert_eq!(canonical("x-bot-id"), "X-Bot-Id");
        assert_eq!(canonical("mcp-protocol-version"), "Mcp-Protocol-Version");
        let m: Value = serde_json::from_str(
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"aide_status","arguments":{"b":1,"secret":"do-not-log"}}}"#,
        )
        .unwrap();
        assert_eq!(
            message(&m).to_string(),
            r#"{"argumentNames":["b","secret"],"method":"tools/call","tool":"aide_status"}"#
        );
        let m: Value = serde_json::from_str(
            r#"{"method":"initialize","params":{"protocolVersion":"2025-06-18","clientInfo":{"name":"grok-bot"},"_meta":{"bot":"x"}}}"#,
        )
        .unwrap();
        assert_eq!(
            message(&m).to_string(),
            r#"{"_meta":{"bot":"x"},"capabilities":null,"clientInfo":{"name":"grok-bot"},"method":"initialize","protocolVersion":"2025-06-18"}"#
        );
    }
}
