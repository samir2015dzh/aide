//! The MCP resource server (Go mcp.go with the MCP go-sdk v1.8.0 it runs
//! on): Streamable HTTP without sessions, each POST its own, behind the
//! bearer token check and Go's cross-origin protection. What it answers,
//! byte for byte, is the SDK's: the order of the checks, their texts, the
//! JSON of each result and when it is HTML-escaped.

use std::sync::Arc;

use bytes::Bytes;
use http::{HeaderValue, Method, StatusCode, header};
use http_body_util::Full;

use crate::gateway::{Gateway, hash_secret};
use crate::goval::{Val, compact, val_obj, write_str};
use crate::store::{KIND_ACCESS, STATE_ACTIVE};
use crate::tools::{Annotations, Handler, INSTRUCTIONS};
use crate::web::{Req, Resp};

/// The protocol versions the SDK speaks, newest first.
const VERSIONS: [&str; 5] = ["2026-07-28", "2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
/// The sessionless protocol, and the version a request without a header
/// is taken to speak.
const NEW: &str = "2026-07-28";
const DEFAULT_VERSION: &str = "2025-03-26";
/// What a POST may carry.
pub(crate) const MAX_BODY: usize = 1 << 20;

const META_PROTOCOL_VERSION: &str = "io.modelcontextprotocol/protocolVersion";
const META_CLIENT_CAPABILITIES: &str = "io.modelcontextprotocol/clientCapabilities";
const META_CLIENT_INFO: &str = "io.modelcontextprotocol/clientInfo";
const META_SERVER_INFO: &str = "io.modelcontextprotocol/serverInfo";

/// The server's version, as Go's machine.Version: what the build says
/// (AIDE_VERSION), or Go's default.
pub(crate) const VERSION: &str = aide_cli::VERSION;

/// A tool, as the server lists it.
pub(crate) struct Tool {
    pub name: String,
    pub title: String,
    pub description: String,
    pub input_schema: Val,
    pub annotations: Annotations,
    pub meta: Val,
    pub handler: Handler,
}

/// What a tool answers: the document, and whether it is a failure.
pub(crate) struct CallResult {
    pub text: String,
    pub is_error: bool,
}

impl CallResult {
    /// `docResult`: a document, failed unless its ok is true.
    pub(crate) fn doc(text: String) -> CallResult {
        let ok = matches!(Val::parse(text.as_bytes()).as_ref().and_then(|d| d.get("ok")), Some(Val::Bool(true)));
        CallResult { text, is_error: !ok }
    }
}

/// A JSON-RPC id: a number (read as float64, kept as int64) or a string.
#[derive(Clone, PartialEq)]
enum Id {
    Num(i64),
    Str(String),
}

impl Id {
    fn json(&self) -> String {
        match self {
            Id::Num(n) => n.to_string(),
            Id::Str(s) => {
                let mut o = String::new();
                write_str(&mut o, s, false);
                o
            }
        }
    }
}

/// One message of a POST.
struct Msg {
    /// None: a response (no "method" key).
    method: Option<String>,
    id: Option<Id>,
    /// The params as sent; None when absent.
    params: Option<Vec<u8>>,
}

/// A JSON-RPC error.
struct RpcError {
    code: i64,
    message: String,
    /// Compact JSON.
    data: Option<String>,
}

fn rpc_err(code: i64, message: impl Into<String>) -> RpcError {
    RpcError { code, message: message.into(), data: None }
}

const INVALID_PARAMS: i64 = -32602;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const HEADER_MISMATCH: i64 = -32020;
const UNSUPPORTED_VERSION: i64 = -32022;

fn error_json(e: &RpcError) -> String {
    let mut o = format!("{{\"code\":{},\"message\":", e.code);
    write_str(&mut o, &e.message, false);
    if let Some(d) = &e.data {
        o += ",\"data\":";
        o += d;
    }
    o.push('}');
    o
}

fn response_json(id: Option<&Id>, r: &Result<String, RpcError>) -> String {
    let mut o = String::from("{\"jsonrpc\":\"2.0\"");
    if let Some(id) = id {
        o += ",\"id\":";
        o += &id.json();
    }
    match r {
        Ok(res) => {
            o += ",\"result\":";
            o += res;
        }
        Err(e) => {
            o += ",\"error\":";
            o += &error_json(e);
        }
    }
    o.push('}');
    o
}

/// `http.Error`.
fn text_error(status: StatusCode, msg: &str) -> Resp {
    let mut r = Resp::new(Full::new(Bytes::from(format!("{msg}\n"))));
    *r.status_mut() = status;
    let h = r.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/plain; charset=utf-8"));
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    r
}

/// `writeJSONRPCError`.
fn json_error(status: StatusCode, id: Option<&Id>, e: RpcError) -> Resp {
    let mut r = Resp::new(Full::new(Bytes::from(response_json(id, &Err(e)))));
    *r.status_mut() = status;
    r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    r
}

/// `%q` of bytes, as Go writes it.
fn quote_bytes(b: &[u8]) -> String {
    crate::clients::go_quote(&String::from_utf8_lossy(b))
}

/// The value a message's key holds, as text; None when absent.
fn member<'a>(text: &'a [u8], key: &str) -> Option<&'a [u8]> {
    crate::goval::raw_member(text, key)
}

/// `jsonrpc2.DecodeMessage`.
fn decode(raw: &[u8]) -> Result<Msg, String> {
    let wrap = |e: String| format!("unmarshaling jsonrpc message: {e}");
    let v = crate::segjson::read_value(raw).map_err(wrap)?;
    // The envelope (wireDecode), field by field: keys as written (no case
    // folding), the last of a key given twice.
    let (mut tag, mut id, mut method, mut params) = (String::new(), None::<Val>, None::<&[u8]>, None::<&[u8]>);
    match v.first() {
        Some(b'{') => {
            for (k, val) in crate::segjson::members(v) {
                let item = crate::segjson::read_value(val).unwrap_or_default();
                let field_err = |t: &str| wrap(crate::segjson::field_error(val, "jsonrpc2.wireDecode", &k, t));
                match k.as_str() {
                    "jsonrpc" => match Val::parse(item) {
                        Some(Val::Str(s)) => tag = s,
                        Some(Val::Null) => {}
                        _ => return Err(field_err("string")),
                    },
                    "id" => {
                        let big = matches!(item.first(), Some(b'-' | b'0'..=b'9'))
                            && std::str::from_utf8(item)
                                .ok()
                                .and_then(|t| t.parse::<f64>().ok())
                                .is_some_and(f64::is_infinite);
                        if big {
                            return Err(wrap(crate::segjson::field_error(
                                item,
                                "jsonrpc2.wireDecode",
                                "id",
                                "float64",
                            )));
                        }
                        match Val::parse(item) {
                            Some(Val::Null) => {}
                            x => id = x,
                        }
                    }
                    "method" => method = Some(item),
                    "params" => params = Some(item),
                    "error" if !matches!(item.first(), Some(b'{') | Some(b'n')) => {
                        return Err(field_err("jsonrpc2.WireError"));
                    }
                    _ => {}
                }
            }
        }
        Some(b'n') => {}
        _ => return Err(wrap(crate::segjson::type_error(v, "jsonrpc2.wireDecode"))),
    }
    if tag != "2.0" {
        return Err(format!("invalid message version tag {}; expected \"2.0\"", crate::clients::go_quote(&tag)));
    }
    let id = match id {
        None => None,
        Some(Val::Num(f)) => Some(Id::Num(f as i64)),
        Some(Val::Str(s)) => Some(Id::Str(s)),
        Some(Val::Bool(_)) => return Err("parse error: invalid ID type bool".into()),
        Some(Val::Arr(_)) => return Err("parse error: invalid ID type []interface {}".into()),
        Some(_) => return Err("parse error: invalid ID type map[string]interface {}".into()),
    };
    let method = match method {
        None => None,
        Some(m) => match Val::parse(m) {
            Some(Val::Str(s)) => Some(s),
            Some(Val::Null) => Some(String::new()),
            _ => return Err(wrap(crate::segjson::type_error(m, "string"))),
        },
    };
    if method.is_none() && id.is_none() {
        return Err("invalid request".into());
    }
    // A params of null is there (4 bytes); only an absent one is not.
    Ok(Msg { method, id, params: params.map(<[u8]>::to_vec) })
}

/// `readBatch`: an array of messages first, then one message.
fn read_batch(body: &[u8]) -> Result<(Vec<Msg>, bool), String> {
    if let Ok(v) = crate::segjson::read_value(body)
        && matches!(v.first(), Some(b'[') | Some(b'n'))
    {
        let items = if v[0] == b'[' { crate::goval::array_items(v) } else { vec![] };
        if items.is_empty() {
            return Err("empty batch".into());
        }
        let msgs = items.into_iter().map(decode).collect::<Result<Vec<_>, _>>()?;
        return Ok((msgs, true));
    }
    Ok((vec![decode(body)?], false))
}

/// What the server knows of a method: (a notification, params may be
/// missing).
fn method_info(m: &str) -> Option<(bool, bool)> {
    Some(match m {
        "completion/complete"
        | "prompts/get"
        | "tools/call"
        | "resources/read"
        | "logging/setLevel"
        | "resources/subscribe"
        | "subscriptions/listen"
        | "resources/unsubscribe"
        | "initialize" => (false, false),
        "server/discover" | "ping" | "prompts/list" | "tools/list" | "resources/list" | "resources/templates/list" => {
            (false, true)
        }
        "notifications/cancelled" | "notifications/initialized" | "notifications/roots/list_changed" => (true, true),
        "notifications/progress" => (true, false),
        _ => return None,
    })
}

/// `checkRequest`.
fn check_request(m: &Msg) -> Result<(), String> {
    let method = m.method.as_deref().unwrap_or("");
    let Some((notification, missing_ok)) = method_info(method) else {
        return Err(format!("JSON RPC not handled: {} unsupported", crate::clients::go_quote(method)));
    };
    if notification && m.id.is_some() {
        return Err(format!("invalid request: unexpected id for {}", crate::clients::go_quote(method)));
    }
    if !notification && m.id.is_none() {
        return Err(format!("invalid request: missing id for {}", crate::clients::go_quote(method)));
    }
    if !missing_ok && m.params.is_none() {
        return Err("invalid request: missing required \"params\"".into());
    }
    Ok(())
}

/// The params' `_meta`, if an object.
fn meta_of(params: Option<&[u8]>) -> Option<std::collections::BTreeMap<String, Val>> {
    match Val::parse(params?)?.get("_meta")? {
        Val::Obj(m) => Some(m.clone()),
        _ => None,
    }
}

/// `streamableAccepts`.
fn accepts(r: &Req) -> bool {
    let (mut json, mut sse) = (false, false);
    for v in r.headers.get_all(header::ACCEPT) {
        for part in v.to_str().unwrap_or("").split(',') {
            let t = part.trim();
            let t = t.split(';').next().unwrap_or("").to_ascii_lowercase();
            match t.as_str() {
                "application/json" | "application/*" => json = true,
                "text/event-stream" | "text/*" => sse = true,
                "*/*" => (json, sse) = (true, true),
                _ => {}
            }
        }
    }
    json && sse
}

/// The server's identity, in a result's `_meta`.
fn server_info() -> Val {
    val_obj! {"name" => "aide", "title" => "Aide", "version" => VERSION}
}

/// Whose a call is, and what it writes on its stream besides its answer:
/// the request's id, the notifications that go before the answer, and, for
/// a listen that stays open, where what it is told later comes from (then
/// it has no answer).
struct Related {
    /// The connection of the call's token.
    conn: String,
    id: Id,
    notes: Vec<String>,
    held: Option<tokio::sync::mpsc::UnboundedReceiver<Bytes>>,
}

/// What a result is written as: built for the old protocol or the new.
struct Ctx<'a> {
    /// The protocol the session speaks (the header's, or the default).
    version: String,
    /// The request follows the sessionless protocol.
    new: bool,
    conn: &'a str,
}

/// A list result: `{"ttlMs":0,"cacheScope":"public",<key>:<list>}`, with
/// the new protocol's resultType and serverInfo before.
fn list_result(cx: &Ctx, key: &str, list: &str) -> String {
    let mut o = String::from("{");
    if cx.new {
        o += "\"resultType\":\"complete\",\"_meta\":{";
        write_str(&mut o, META_SERVER_INFO, false);
        o += ":";
        o += &server_info().compact_plain();
        o += "},";
    }
    o += &format!("\"ttlMs\":0,\"cacheScope\":\"public\",\"{key}\":{list}}}");
    o
}

/// The params of a method, decoded as Go decodes them into its struct:
/// an object (or null for those that may have none).
fn params_obj(method: &str, typ: &str, params: Option<&[u8]>) -> Result<Option<Val>, RpcError> {
    let Some(p) = params else { return Ok(None) };
    match Val::parse(p) {
        Some(v @ Val::Obj(_)) => Ok(Some(v)),
        Some(Val::Null) => Ok(None),
        _ => Err(rpc_err(
            INVALID_PARAMS,
            format!(
                "handling '{method}': invalid params: unmarshaling {} into a *mcp.{typ}: json: cannot unmarshal {} into Go value of type mcp.{typ}",
                quote_bytes(p),
                quote_bytes(p)
            ),
        )),
    }
}

/// A string member of params; Err for one of another type.
fn str_param(method: &str, typ: &str, raw: &[u8], key: &str) -> Result<String, RpcError> {
    match Val::parse(member(raw, key).unwrap_or(b"null")) {
        Some(Val::Str(s)) => Ok(s),
        Some(Val::Null) | None => Ok(String::new()),
        Some(_) => {
            // The rest of the params from the bad value on, as segmentio
            // quotes it.
            let v = member(raw, key).unwrap_or_default();
            let at = v.as_ptr() as usize - raw.as_ptr() as usize;
            Err(rpc_err(
                INVALID_PARAMS,
                format!(
                    "handling '{method}': invalid params: unmarshaling {} into a *mcp.{typ}: json: cannot unmarshal {} into Go struct field mcp.{typ}.{key} of type string",
                    quote_bytes(raw),
                    quote_bytes(&raw[at..])
                ),
            ))
        }
    }
}

/// `negotiatedVersion`.
fn negotiated(v: &str) -> &str {
    if v < NEW
        && let Some(s) = VERSIONS.iter().find(|s| **s == v)
    {
        return s;
    }
    VERSIONS.iter().find(|s| **s < NEW).unwrap()
}

/// The inbox template's pattern (the yosida95 URI template's regexp).
fn template_matches(uri: &str) -> bool {
    let Some(rest) = uri.strip_prefix(crate::doorbells::INBOX_URI_SCHEME) else { return false };
    let unreserved = |c: u8, eq: bool| {
        matches!(c, b',' | b'-' | b'.' | b'0'..=b'9' | b'A'..=b'Z' | b'_' | b'a'..=b'z' | b'~') || (eq && c == b'=')
    };
    let ok = |s: &str, eq: bool| {
        let b = s.as_bytes();
        let mut i = 0;
        while i < b.len() {
            if b[i] == b'%' {
                if i + 2 >= b.len() {
                    return false;
                }
                if !(b[i + 1].is_ascii_hexdigit() && b[i + 2].is_ascii_hexdigit()) {
                    return false;
                }
                i += 3;
            } else if unreserved(b[i], eq) {
                i += 1;
            } else {
                return false;
            }
        }
        true
    };
    match rest.split_once('?') {
        Some((client, q)) => ok(client, false) && ok(q, true),
        None => ok(rest, false),
    }
}

/// A listen's answer: an event stream that stays open.
fn listen_answer(r: &Req, rx: tokio::sync::mpsc::UnboundedReceiver<Bytes>) -> Resp {
    let mut resp = Resp::new(Full::new(Bytes::new()));
    resp.extensions_mut().insert(crate::web::Streamed::new(rx));
    let h = resp.headers_mut();
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache, no-transform"));
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/event-stream"));
    let close = r.header("connection").to_ascii_lowercase().contains("close");
    h.insert(header::CONNECTION, HeaderValue::from_static(if close { "close" } else { "keep-alive" }));
    resp
}

impl Gateway {
    /// The MCP endpoint (the resource path): any method.
    pub(crate) async fn serve_mcp(self: &Arc<Self>, r: &Req, too_big: bool) -> Resp {
        // Browsers may not post here from other sites (DNS rebinding, CSRF).
        if !matches!(r.method, Method::GET | Method::HEAD | Method::OPTIONS) {
            let site = r.header("sec-fetch-site");
            if !site.is_empty() {
                if site != "same-origin" && site != "none" {
                    return text_error(
                        StatusCode::FORBIDDEN,
                        "cross-origin request detected from Sec-Fetch-Site header",
                    );
                }
            } else if let origin = r.header("origin")
                && !origin.is_empty()
                && crate::gourl::Url::parse(origin).map(|u| u.host).unwrap_or_default() != r.header("host")
            {
                return text_error(
                    StatusCode::FORBIDDEN,
                    "cross-origin request detected, and/or browser is out of date: Sec-Fetch-Site is missing, and Origin does not match Host",
                );
            }
        }
        let conn = match self.bearer(r).await {
            Ok(c) => c,
            Err(resp) => return resp,
        };
        self.trace(r, &conn);
        let version = r.header("mcp-protocol-version").to_string();
        if !version.is_empty() && !VERSIONS.contains(&version.as_str()) && version.as_str() < NEW {
            return text_error(
                StatusCode::BAD_REQUEST,
                &format!("Bad Request: Unsupported protocol version (supported versions: {})", VERSIONS.join(",")),
            );
        }
        if r.method != Method::POST {
            let mut resp = text_error(StatusCode::METHOD_NOT_ALLOWED, "Method Not Allowed");
            resp.headers_mut().insert(header::ALLOW, HeaderValue::from_static("POST"));
            return resp;
        }
        if crate::web::media_type(r.header("content-type")).0 != "application/json" {
            return text_error(StatusCode::UNSUPPORTED_MEDIA_TYPE, "Content-Type must be 'application/json'");
        }
        if !accepts(r) {
            return text_error(
                StatusCode::BAD_REQUEST,
                "Accept must contain both 'application/json' and 'text/event-stream'",
            );
        }
        if too_big {
            let mut resp = text_error(StatusCode::PAYLOAD_TOO_LARGE, &format!("request body exceeds {MAX_BODY} bytes"));
            resp.headers_mut().insert(header::CONNECTION, HeaderValue::from_static("close"));
            return resp;
        }
        if r.headers.contains_key("last-event-id") {
            return text_error(StatusCode::BAD_REQUEST, "can't send Last-Event-ID for POST request");
        }
        if r.body.is_empty() {
            return text_error(StatusCode::BAD_REQUEST, "POST requires a non-empty body");
        }
        let (msgs, batch) = match read_batch(&r.body) {
            Ok(x) => x,
            Err(e) => return text_error(StatusCode::BAD_REQUEST, &format!("malformed payload: {e}")),
        };
        let effective = if version.is_empty() { DEFAULT_VERSION.to_string() } else { version.clone() };
        if batch && effective.as_str() >= "2025-06-18" {
            return text_error(
                StatusCode::BAD_REQUEST,
                &format!("JSON-RPC batching is not supported in 2025-06-18 and later (request version: {effective})"),
            );
        }
        let new_header = effective.as_str() >= NEW;
        for m in msgs.iter().filter(|m| m.method.is_some()) {
            if let Err(e) = check_request(m) {
                if new_header && m.id.is_some() && method_info(m.method.as_deref().unwrap_or("")).is_none() {
                    return json_error(StatusCode::NOT_FOUND, m.id.as_ref(), rpc_err(METHOD_NOT_FOUND, e));
                }
                return text_error(StatusCode::BAD_REQUEST, &e);
            }
        }
        // SEP-2575: a call that says its protocol version.
        for m in msgs.iter().filter(|m| m.method.is_some() && m.id.is_some()) {
            let meta = meta_of(m.params.as_deref());
            let meta_version = meta.as_ref().and_then(|mm| mm.get(META_PROTOCOL_VERSION)).map(|v| v.str().to_string());
            let meta_version = meta_version.filter(|v| !v.is_empty());
            if !(new_header || meta_version.is_some()) {
                continue;
            }
            let err = if version.is_empty() {
                Some(rpc_err(
                    HEADER_MISMATCH,
                    format!(
                        "Mcp-Protocol-Version header is required for requests carrying {}",
                        crate::clients::go_quote(META_PROTOCOL_VERSION)
                    ),
                ))
            } else if meta_version.is_none() {
                Some(rpc_err(
                    INVALID_PARAMS,
                    format!("missing or invalid _meta field {}", crate::clients::go_quote(META_PROTOCOL_VERSION)),
                ))
            } else if meta_version.as_deref() != Some(version.as_str()) {
                Some(rpc_err(
                    HEADER_MISMATCH,
                    format!(
                        "Mcp-Protocol-Version header {} does not match request {META_PROTOCOL_VERSION} {}",
                        crate::clients::go_quote(&version),
                        crate::clients::go_quote(meta_version.as_deref().unwrap_or(""))
                    ),
                ))
            } else {
                None
            };
            if let Some(e) = err {
                return json_error(StatusCode::BAD_REQUEST, m.id.as_ref(), e);
            }
        }
        // The 2026 headers say what the one message is.
        if !batch && msgs.len() == 1 && new_header && msgs[0].method.is_some() {
            let m = &msgs[0];
            if let Some(e) = self.check_headers(r, m) {
                return json_error(StatusCode::BAD_REQUEST, m.id.as_ref(), rpc_err(HEADER_MISMATCH, e));
            }
        }
        let calls: Vec<&Msg> = msgs.iter().filter(|m| m.method.is_some() && m.id.is_some()).collect();
        if calls.is_empty() {
            let mut resp = Resp::new(Full::new(Bytes::new()));
            *resp.status_mut() = StatusCode::ACCEPTED;
            resp.headers_mut().insert(header::CONTENT_LENGTH, HeaderValue::from_static("0"));
            return resp;
        }
        // The session the SDK makes for the POST: initialized at once for
        // the old protocol, unless the body initializes it.
        let initializes = msgs.iter().any(|m| m.method.as_deref() == Some("initialize"));
        let mut initialized = !initializes && !new_header;
        let mut session_version = effective.clone();
        let mut events = Vec::new();
        let mut answered: Vec<Id> = Vec::new();
        let mut status = StatusCode::OK;
        for m in &msgs {
            let Some(method) = m.method.as_deref() else { continue };
            if m.id.is_none() {
                continue; // notifications change nothing here
            }
            let id = m.id.clone().unwrap();
            let mut rel = Related { conn: conn.clone(), id: id.clone(), notes: Vec::new(), held: None };
            let res = self
                .handle(method, m.params.as_deref(), &mut initialized, &mut session_version, &version, &mut rel)
                .await;
            if let Some(rx) = rel.held {
                // A listen that stays open: its stream is the answer, as
                // it is told things (one listen is all the POST holds).
                return listen_answer(r, rx);
            }
            events.append(&mut rel.notes);
            if new_header && let Err(e) = &res {
                status = match e.code {
                    METHOD_NOT_FOUND => StatusCode::NOT_FOUND,
                    INVALID_PARAMS | UNSUPPORTED_VERSION | -32021 => StatusCode::BAD_REQUEST,
                    _ => StatusCode::OK,
                };
            }
            if answered.contains(&id) {
                continue;
            }
            answered.push(id.clone());
            events.push(response_json(Some(&id), &res));
        }
        if status != StatusCode::OK {
            let mut resp = Resp::new(Full::new(Bytes::from(events.pop().unwrap_or_default())));
            *resp.status_mut() = status;
            let h = resp.headers_mut();
            h.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
            h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache, no-transform"));
            return resp;
        }
        let mut body = String::new();
        for e in events {
            body += "event: message\ndata: ";
            body += &e;
            body += "\n\n";
        }
        let mut resp = Resp::new(Full::new(Bytes::from(body)));
        resp.extensions_mut().insert(crate::web::Flushed);
        let h = resp.headers_mut();
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache, no-transform"));
        h.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/event-stream"));
        let close = r.header("connection").to_ascii_lowercase().contains("close");
        h.insert(header::CONNECTION, HeaderValue::from_static(if close { "close" } else { "keep-alive" }));
        resp
    }

    /// `RequireBearerToken` with `verifyToken`: the connection the token
    /// names, or the answer that refuses it.
    async fn bearer(self: &Arc<Self>, r: &Req) -> Result<String, Resp> {
        let unauthorized = |msg: &str| {
            let mut resp = text_error(StatusCode::UNAUTHORIZED, msg);
            let v = format!("Bearer resource_metadata={}", crate::clients::go_quote(&self.resource_metadata_url()));
            if let Ok(v) = HeaderValue::from_str(&v) {
                resp.headers_mut().insert(header::WWW_AUTHENTICATE, v);
            }
            resp
        };
        let fields: Vec<&str> = r.header("authorization").split_ascii_whitespace().collect();
        if fields.len() != 2 || !fields[0].eq_ignore_ascii_case("bearer") {
            return Err(unauthorized("no bearer token"));
        }
        let t = match self.db.get_token(&hash_secret("token", fields[1])) {
            Ok(t) => t,
            Err(e) => return Err(text_error(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string())),
        };
        let now = self.now();
        let Some(t) = t.filter(|t| t.kind == KIND_ACCESS && t.revoked_at == 0 && now <= t.expires_at) else {
            return Err(unauthorized("invalid token: unknown, expired or revoked"));
        };
        let c = match self.db.get_connection(&t.connection_id) {
            Ok(c) => c,
            Err(e) => return Err(text_error(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string())),
        };
        let Some(c) = c.filter(|c| c.live()) else {
            return Err(unauthorized("invalid token: the connection has ended"));
        };
        // Any request of a live connection keeps it online (工单 #231).
        if c.state == STATE_ACTIVE {
            self.touch(&c).await;
        }
        if t.expires_at < self.now() {
            return Err(unauthorized("token expired"));
        }
        Ok(c.id)
    }

    /// `validateMcpHeaders`: what the Mcp-Method and Mcp-Name headers say
    /// must be what the message is.
    fn check_headers(&self, r: &Req, m: &Msg) -> Option<String> {
        let method = m.method.as_deref().unwrap_or("");
        let h = r.header("mcp-method");
        if h.is_empty() {
            return Some("missing required Mcp-Method header".into());
        }
        if h != method {
            return Some(format!(
                "header mismatch: Mcp-Method header value '{h}' does not match body value '{method}'"
            ));
        }
        let key = match method {
            "tools/call" | "prompts/get" => "name",
            "resources/read" => "uri",
            _ => return None,
        };
        let name = r.header("mcp-name");
        if name.is_empty() {
            return Some(format!("missing required Mcp-Name header for method {}", crate::clients::go_quote(method)));
        }
        let body = match m.params.as_deref().map(Val::parse) {
            Some(Some(Val::Obj(o))) => match o.get(key) {
                Some(Val::Str(s)) => s.clone(),
                None | Some(Val::Null) => String::new(),
                Some(_) => {
                    return Some(format!(
                        "failed to extract name from parameters for method {}",
                        crate::clients::go_quote(method)
                    ));
                }
            },
            _ => {
                return Some(format!(
                    "failed to extract name from parameters for method {}",
                    crate::clients::go_quote(method)
                ));
            }
        };
        if name != body {
            return Some(format!("header mismatch: Mcp-Name header value '{name}' does not match body value '{body}'"));
        }
        None
    }

    /// `ServerSession.handle` and the method it runs: the result's JSON.
    async fn handle(
        self: &Arc<Self>,
        method: &str,
        params: Option<&[u8]>,
        initialized: &mut bool,
        session_version: &mut String,
        header_version: &str,
        out: &mut Related,
    ) -> Result<String, RpcError> {
        let conn = out.conn.clone();
        let conn = conn.as_str();
        // SEP-2575: a call that carries the new protocol's _meta.
        let meta = meta_of(params);
        let meta_version = meta.as_ref().and_then(|m| m.get(META_PROTOCOL_VERSION)).and_then(|v| match v {
            Val::Str(s) if s.as_str() >= NEW => Some(s.clone()),
            _ => None,
        });
        let new = meta_version.is_some();
        if let (Some(m), Some(v)) = (&meta, &meta_version) {
            if m.contains_key(META_CLIENT_INFO) && !matches!(m.get(META_CLIENT_INFO), Some(Val::Obj(_) | Val::Null)) {
                return Err(rpc_err(
                    INVALID_PARAMS,
                    format!("invalid _meta field {}", crate::clients::go_quote(META_CLIENT_INFO)),
                ));
            }
            if !matches!(m.get(META_CLIENT_CAPABILITIES), Some(Val::Obj(_))) {
                return Err(rpc_err(
                    INVALID_PARAMS,
                    format!("missing or invalid _meta field {}", crate::clients::go_quote(META_CLIENT_CAPABILITIES)),
                ));
            }
            if !VERSIONS.contains(&v.as_str()) {
                let supported = Val::Arr(VERSIONS.iter().map(|s| Val::Str(s.to_string())).collect());
                let data = val_obj! {"supported" => supported, "requested" => v.clone()};
                // Struct order: supported, requested.
                let data = format!(
                    "{{\"supported\":{},\"requested\":{}}}",
                    data.get("supported").unwrap().compact(),
                    data.get("requested").unwrap().compact()
                );
                return Err(RpcError {
                    code: UNSUPPORTED_VERSION,
                    message: "unsupported protocol version".into(),
                    data: Some(data),
                });
            }
        }
        match method {
            "initialize" | "ping" | "logging/setLevel" | "resources/subscribe" | "resources/unsubscribe" if new => {
                return Err(rpc_err(
                    METHOD_NOT_FOUND,
                    format!("method not found: {}", crate::clients::go_quote(method)),
                ));
            }
            "server/discover" if !new => {
                return Err(rpc_err(
                    METHOD_NOT_FOUND,
                    format!("method not found: {}", crate::clients::go_quote(method)),
                ));
            }
            "initialize"
            | "ping"
            | "logging/setLevel"
            | "resources/subscribe"
            | "resources/unsubscribe"
            | "server/discover" => {}
            _ => {
                if !*initialized && !new {
                    return Err(rpc_err(
                        0,
                        format!("method {} is invalid during session initialization", crate::clients::go_quote(method)),
                    ));
                }
            }
        }
        if new && let Some(v) = &meta_version {
            *session_version = v.clone();
        }
        let cx = Ctx { version: session_version.clone(), new, conn };
        let _ = header_version;
        // params: null where they are required.
        if params == Some(b"null".as_slice()) && !method_info(method).is_some_and(|(_, ok)| ok) {
            if method == "initialize" {
                return Err(rpc_err(0, "handling 'initialize': missing required \"params\""));
            }
            return Err(rpc_err(
                INVALID_REQUEST,
                format!("handling '{method}': invalid request: missing required \"params\""),
            ));
        }
        match method {
            "initialize" => {
                let p = params.unwrap_or(b"{}");
                let v = match Val::parse(p) {
                    Some(v @ Val::Obj(_)) => v,
                    _ => {
                        return Err(rpc_err(
                            0,
                            format!(
                                "handling 'initialize': unmarshaling {} into a *mcp.initializeParamsV2: json: cannot unmarshal {} into Go value of type mcp.initializeParamsV2",
                                quote_bytes(p),
                                quote_bytes(p)
                            ),
                        ));
                    }
                };
                let pv = match v.get("protocolVersion") {
                    Some(Val::Str(s)) => s.clone(),
                    None | Some(Val::Null) => String::new(),
                    Some(_) => {
                        let e = str_param("initialize", "initializeParamsV2", p, "protocolVersion").err().unwrap();
                        let msg =
                            e.message.replacen("handling 'initialize': invalid params: ", "handling 'initialize': ", 1);
                        return Err(rpc_err(0, msg));
                    }
                };
                if *initialized {
                    return Err(rpc_err(0, "duplicate \"initialize\" received"));
                }
                *initialized = true;
                let mut o = String::from(
                    "{\"capabilities\":{\"logging\":{},\"resources\":{\"listChanged\":true,\"subscribe\":true},\"tools\":{\"listChanged\":true}},\"instructions\":",
                );
                write_str(&mut o, INSTRUCTIONS, false);
                o += ",\"protocolVersion\":";
                write_str(&mut o, negotiated(&pv), false);
                o += ",\"serverInfo\":";
                o += &server_info().compact_plain();
                o.push('}');
                Ok(o)
            }
            "ping" | "logging/setLevel" => {
                if method == "ping" {
                    params_obj(method, "PingParams", params)?;
                } else {
                    params_obj(method, "SetLoggingLevelParams", params)?;
                }
                Ok("{}".into())
            }
            "tools/list" => {
                let p = params_obj(method, "ListToolsParams", params)?;
                if let Some(p) = &p {
                    let cursor = str_param(method, "ListToolsParams", params.unwrap(), "cursor")?;
                    if !cursor.is_empty() {
                        let _ = p;
                        return Err(rpc_err(INVALID_PARAMS, "invalid params"));
                    }
                }
                let list: Vec<String> = self.tools.iter().map(tool_json).collect();
                Ok(list_result(&cx, "tools", &format!("[{}]", list.join(","))))
            }
            "tools/call" => {
                let raw = params.unwrap_or(b"{}");
                params_obj(method, "CallToolParamsRaw", Some(raw))?;
                let name = str_param(method, "CallToolParamsRaw", raw, "name")?;
                let Some(t) = self.tools.iter().find(|t| t.name == name) else {
                    return Err(rpc_err(INVALID_PARAMS, format!("unknown tool {}", crate::clients::go_quote(&name))));
                };
                let args = member(raw, "arguments");
                let res = self.call_tool(&t.handler, cx.conn, args).await;
                Ok(call_result_json(&res, cx.new))
            }
            "resources/list" => {
                params_obj(method, "ListResourcesParams", params)?;
                Ok(list_result(&cx, "resources", "[]"))
            }
            "resources/templates/list" => {
                params_obj(method, "ListResourceTemplatesParams", params)?;
                let mut t = String::from("{\"description\":");
                write_str(&mut t, crate::push::INBOX_RESOURCE_DESCRIPTION, false);
                t += ",\"mimeType\":\"application/json\",\"name\":\"inbox\",\"title\":\"Your Aide inbox\",\"uriTemplate\":\"aide://inbox/{client}{?as}\"}";
                Ok(list_result(&cx, "resourceTemplates", &format!("[{t}]")))
            }
            "prompts/list" => {
                params_obj(method, "ListPromptsParams", params)?;
                Ok(list_result(&cx, "prompts", "[]"))
            }
            "prompts/get" => {
                let raw = params.unwrap_or(b"{}");
                params_obj(method, "GetPromptParams", Some(raw))?;
                let name = str_param(method, "GetPromptParams", raw, "name")?;
                Err(rpc_err(INVALID_PARAMS, format!("unknown prompt {}", crate::clients::go_quote(&name))))
            }
            "completion/complete" => {
                let raw = params.unwrap_or(b"{}");
                let p = params_obj(method, "CompleteParams", Some(raw))?.unwrap_or(Val::Null);
                if matches!(p.get("ref"), None | Some(Val::Null)) {
                    return Err(rpc_err(INVALID_PARAMS, "invalid params: missing required 'ref' field"));
                }
                if p.get("argument")
                    .and_then(|a| a.get("name"))
                    .map(|n| n.str().to_string())
                    .unwrap_or_default()
                    .is_empty()
                {
                    return Err(rpc_err(INVALID_PARAMS, "invalid params: missing required 'argument.name' field"));
                }
                Err(rpc_err(METHOD_NOT_FOUND, "method not found: \"completion/complete\""))
            }
            "resources/read" => {
                let raw = params.unwrap_or(b"{}");
                params_obj(method, "ReadResourceParams", Some(raw))?;
                let uri = str_param(method, "ReadResourceParams", raw, "uri")?;
                let not_found = || {
                    let mut d = String::from("{\"uri\":");
                    write_str(&mut d, &uri, false);
                    d.push('}');
                    RpcError { code: INVALID_PARAMS, message: "Resource not found".into(), data: Some(d) }
                };
                if !template_matches(&uri) {
                    return Err(not_found());
                }
                match self.read_inbox(cx.conn, &uri).await {
                    Ok(Some(text)) => Ok(read_result_json(&uri, &text, cx.new)),
                    Ok(None) => Err(not_found()),
                    Err(e) => Err(rpc_err(0, e)),
                }
            }
            "resources/subscribe" => {
                let raw = params.unwrap_or(b"{}");
                params_obj(method, "SubscribeParams", Some(raw))?;
                let uri = str_param(method, "SubscribeParams", raw, "uri")?;
                self.subscribe_inbox(cx.conn, &uri, &cx.version).await.map_err(|e| rpc_err(0, e))?;
                Ok("{}".into())
            }
            "resources/unsubscribe" => {
                let raw = params.unwrap_or(b"{}");
                params_obj(method, "UnsubscribeParams", Some(raw))?;
                Ok("{}".into())
            }
            "subscriptions/listen" => {
                let raw = params.unwrap_or(b"{}");
                params_obj(method, "SubscriptionsListenParams", Some(raw))?;
                // A value of the wrong type, as segmentio says it: from the
                // value on, and the path to it.
                let bad = |v: &[u8], into: &str| {
                    let at = v.as_ptr() as usize - raw.as_ptr() as usize;
                    rpc_err(
                        INVALID_PARAMS,
                        format!(
                            "handling '{method}': invalid params: unmarshaling {} into a *mcp.SubscriptionsListenParams: json: cannot unmarshal {} into {into}",
                            quote_bytes(raw),
                            quote_bytes(&raw[at..])
                        ),
                    )
                };
                const IN: &str = "mcp.SubscriptionsListenParamsmcp.NotificationSubscriptions";
                let n = match member(raw, "notifications") {
                    Some(n) if n.first() == Some(&b'{') => n,
                    Some(n) if n != b"null" => {
                        return Err(bad(
                            n,
                            "Go struct field mcp.SubscriptionsListenParams.notifications of type mcp.NotificationSubscriptions",
                        ));
                    }
                    _ => return Err(rpc_err(INVALID_PARAMS, "invalid params: missing required 'notifications' field")),
                };
                let flag = |key: &str| match member(n, key) {
                    None => Ok(false),
                    Some(v) => match Val::parse(v) {
                        Some(Val::Null) => Ok(false),
                        Some(Val::Bool(b)) => Ok(b),
                        _ => Err(bad(v, &format!("Go struct field {IN}.notifications.{key} of type bool"))),
                    },
                };
                let tools = flag("toolsListChanged")?;
                flag("promptsListChanged")?; // no prompts here: never agreed
                let resources = flag("resourcesListChanged")?;
                let mut uris: Vec<String> = Vec::new();
                if let Some(v) = member(n, "resourceSubscriptions") {
                    match Val::parse(v) {
                        Some(Val::Null) => {}
                        Some(Val::Arr(_)) => {
                            for (i, item) in crate::goval::array_items(v).into_iter().enumerate() {
                                match Val::parse(item) {
                                    Some(Val::Str(s)) => uris.push(s),
                                    Some(Val::Null) => uris.push(String::new()),
                                    _ => {
                                        return Err(bad(
                                            item,
                                            &format!(
                                                "{IN}[]string.notifications.resourceSubscriptions.{i} of type string"
                                            ),
                                        ));
                                    }
                                }
                            }
                        }
                        _ => {
                            return Err(bad(
                                v,
                                &format!("Go struct field {IN}.notifications.resourceSubscriptions of type []string"),
                            ));
                        }
                    }
                }
                // Each resource subscribed, as resources/subscribe would be;
                // one refused ends those before it.
                for (i, u) in uris.iter().enumerate() {
                    if let Err(e) = self.subscribe_inbox(cx.conn, u, &cx.version).await {
                        for u in uris[..i].iter().rev() {
                            self.unsubscribe_inbox(cx.conn, u);
                        }
                        return Err(rpc_err(0, e));
                    }
                }
                let sub_id = out.id.json();
                let mut agreed = String::from("{");
                let mut add = |k: &str, v: &str| {
                    if agreed.len() > 1 {
                        agreed.push(',');
                    }
                    agreed += &format!("\"{k}\":{v}");
                };
                if tools {
                    add("toolsListChanged", "true");
                }
                if resources {
                    add("resourcesListChanged", "true");
                }
                if !uris.is_empty() {
                    add(
                        "resourceSubscriptions",
                        &Val::Arr(uris.iter().cloned().map(Val::Str).collect()).compact_plain(),
                    );
                }
                agreed.push('}');
                let mut ack = String::from("{\"_meta\":{");
                write_str(&mut ack, crate::push::META_SUBSCRIPTION_ID, false);
                ack += &format!(":{sub_id}}},\"notifications\":{agreed}}}");
                let ack = format!(
                    "{{\"jsonrpc\":\"2.0\",\"method\":\"notifications/subscriptions/acknowledged\",\"params\":{ack}}}"
                );
                if tools || resources || !uris.is_empty() {
                    // It stays open until the client lets go of it.
                    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
                    let _ = tx.send(Bytes::from(format!("event: message\ndata: {ack}\n\n")));
                    self.hold_listen(cx.conn, sub_id, uris, tx);
                    out.held = Some(rx);
                    return Ok(String::new());
                }
                out.notes.push(ack);
                let mut res = String::from("{\"resultType\":\"complete\",\"_meta\":{");
                write_str(&mut res, META_SERVER_INFO, false);
                res += ":";
                res += &server_info().compact_plain();
                res += ",";
                write_str(&mut res, crate::push::META_SUBSCRIPTION_ID, false);
                res += &format!(":{sub_id}}}}}");
                Ok(res)
            }
            "server/discover" => {
                let mut o = String::from("{\"resultType\":\"complete\",\"_meta\":{");
                write_str(&mut o, META_SERVER_INFO, false);
                o += ":";
                o += &server_info().compact_plain();
                o += "},\"ttlMs\":0,\"cacheScope\":\"public\",\"supportedVersions\":";
                o += &Val::Arr(VERSIONS.iter().map(|s| Val::Str(s.to_string())).collect()).compact_plain();
                o += ",\"capabilities\":{\"logging\":{},\"resources\":{\"listChanged\":true,\"subscribe\":true},\"tools\":{\"listChanged\":true}},\"instructions\":";
                write_str(&mut o, INSTRUCTIONS, false);
                o.push('}');
                Ok(o)
            }
            _ => Err(rpc_err(METHOD_NOT_FOUND, format!("method not found: {}", crate::clients::go_quote(method)))),
        }
    }
}

/// A Tool as the SDK lists it: struct order, which is the keys' sorted
/// order, no HTML escapes but the annotations'.
fn tool_json(t: &Tool) -> String {
    let mut o = String::from("{\"_meta\":");
    o += &t.meta.compact_plain();
    o += ",\"annotations\":{";
    let a = &t.annotations;
    if let Some(d) = a.destructive {
        o += &format!("\"destructiveHint\":{d},");
    }
    o += "\"idempotentHint\":false,";
    if let Some(w) = a.open_world {
        o += &format!("\"openWorldHint\":{w},");
    }
    o += &format!("\"readOnlyHint\":{}}}", a.read_only);
    o += ",\"description\":";
    write_str(&mut o, &t.description, false);
    o += ",\"inputSchema\":";
    o += &t.input_schema.compact_plain();
    o += ",\"name\":";
    write_str(&mut o, &t.name, false);
    if !t.title.is_empty() {
        o += ",\"title\":";
        write_str(&mut o, &t.title, false);
    }
    o.push('}');
    o
}

/// `CallToolResult.MarshalJSON` (json.Marshal: HTML escapes on), with the
/// new protocol's serverInfo and resultType.
fn call_result_json(r: &CallResult, new: bool) -> String {
    let mut o = String::from("{");
    if new {
        o += "\"_meta\":{\"io.modelcontextprotocol/serverInfo\":";
        o += &server_info().compact();
        o += "},";
    }
    o += "\"content\":[{\"type\":\"text\",\"text\":";
    write_str(&mut o, &r.text, true);
    o += "}]";
    if let Some(s) = compact(r.text.as_bytes()) {
        o += ",\"structuredContent\":";
        o += &s;
    }
    if r.is_error {
        o += ",\"isError\":true";
    }
    if new {
        o += ",\"resultType\":\"complete\"";
    }
    o.push('}');
    o
}

/// `ReadResourceResult.MarshalJSON`.
fn read_result_json(uri: &str, text: &str, new: bool) -> String {
    let mut o = String::from("{");
    if new {
        o += "\"_meta\":{\"io.modelcontextprotocol/serverInfo\":";
        o += &server_info().compact();
        o += "},";
    }
    o += "\"ttlMs\":0,\"cacheScope\":\"public\",\"contents\":[{\"uri\":";
    write_str(&mut o, uri, true);
    o += ",\"mimeType\":\"application/json\",\"text\":";
    write_str(&mut o, text, true);
    o += "}]";
    if new {
        o += ",\"resultType\":\"complete\"";
    }
    o.push('}');
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_and_templates_as_the_sdk() {
        assert_eq!(negotiated("2025-06-18"), "2025-06-18");
        assert_eq!(negotiated("2026-07-28"), "2025-11-25");
        assert_eq!(negotiated(""), "2025-11-25");
        assert_eq!(negotiated("2099-01-01"), "2025-11-25");
        for (uri, ok) in [
            ("aide://inbox/", true),
            ("aide://inbox/c_1", true),
            ("aide://inbox/c_1?as=bob", true),
            ("aide://inbox/?as=", true),
            ("aide://inbox/?as", true),
            ("aide://inbox/?as=a=b", true),
            ("aide://inbox/c%201", true),
            ("aide://inbox/?as=a&x=1", false),
            ("aide://inbox/a/b", false),
            ("aide://inbox/#f", false),
            ("aide://inbox/é", false),
            ("aide://inbox/%2", false),
        ] {
            assert_eq!(template_matches(uri), ok, "{uri}");
        }
    }
}
