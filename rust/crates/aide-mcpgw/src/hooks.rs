//! Inbound webhooks (Go hooks.go, 工单 #281 A, docs/mcp-gateway.md
//! "Inbound webhooks"): a machine's hook into one of its chats. The gateway
//! serves its endpoint, POST <relay>/hooks/<hook id>, checks a request (a
//! generic hook's Bearer token, by its hash; a GitHub hook's
//! X-Hub-Signature-256, with the secret it keeps sealed), drops one it saw
//! already, and hands what it says to the relay, which seals it to the
//! machine's inbox (`DeliverHookEvent`). The machine puts it into the chat
//! and wakes its agents. A token is never in a URL, and nothing here logs
//! one or a request's headers.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use aide_proto::aide::inbox::v1::HookEvent;
use aide_proto::aide::relay::v1 as pb;
use buffa::MessageField;
use bytes::Bytes;
use hmac::{Hmac, Mac};
use http::{HeaderMap, HeaderValue, StatusCode};
use sha2::{Digest, Sha256};

use crate::doorbells::{CallCode, CallError, stamp};
use crate::gateway::{ErrorCode, Gateway, RelayError, ulid_lower};
use crate::goval::Val;
use crate::store::{Hook, HookReceipt};
use crate::web::{Resp, write_json};

/// The same event delivered again within it lands once (GitHub redelivers
/// by hand, days later at most).
const HOOK_DEDUPE_WINDOW: i64 = 7 * 24 * 60 * 60 * 1000;
/// A hook takes at most HOOK_RATE requests a minute; more get 429.
const HOOK_RATE: usize = 30;
/// What a request may carry: a generic hook's JSON or text, a GitHub
/// event's payload.
pub(crate) const MAX_GENERIC_BODY: usize = 64 << 10;
pub(crate) const MAX_GITHUB_BODY: usize = 2 << 20;
/// What reaches the chat, at most.
const MAX_HOOK_TEXT: usize = 4000;
/// What a hook lists, newest first.
const KEPT_HOOK_RECEIPTS: usize = 20;

const TEST_TEXT: &str = "测试投递：这个 webhook 已接通，外部请求会这样落进聊天。Aide sent this test the way a request comes: the hook works.";

/// `hookIDPattern`: hk_ and a lowercase ULID.
pub(crate) fn hook_id(id: &str) -> bool {
    id.strip_prefix("hk_")
        .is_some_and(|u| u.len() == 26 && u.bytes().all(|c| c.is_ascii_digit() || c.is_ascii_lowercase()))
}

fn hook_aad(id: &str) -> Vec<u8> {
    format!("aide-hook:{id}").into_bytes()
}

fn call_err(code: CallCode, m: impl Into<String>) -> CallError {
    CallError { code, message: m.into() }
}

fn plain(e: impl std::fmt::Display) -> CallError {
    call_err(CallCode::Plain, e.to_string())
}

fn no_such_hook() -> CallError {
    call_err(CallCode::NotFound, "no such hook")
}

/// One hook's requests, serialised on this node, and counted.
#[derive(Default)]
pub(crate) struct HookLocks {
    locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    rate: Mutex<HashMap<String, Vec<Instant>>>,
}

impl HookLocks {
    fn lock(&self, id: &str) -> Arc<Mutex<()>> {
        self.locks.lock().unwrap().entry(id.to_string()).or_default().clone()
    }
}

/// What a request said, to go to the chat.
struct Event {
    source: String,
    event: String,
    text: String,
    test: bool,
}

/// `receiptState`: waiting (at the post office), taken (the machine has
/// it), handled (in the chat), refused, expired.
fn receipt_state(st: Option<&String>) -> String {
    match st.map(String::as_str).unwrap_or("") {
        "" => "expired".into(),
        "handed" | "held" => "taken".into(),
        s => s.into(),
    }
}

impl Gateway {
    /// `HookURL`: where a hook's requests go.
    pub(crate) fn hook_url(&self, id: &str) -> String {
        format!("{}://{}/hooks/{id}", self.resource.scheme, self.resource.host)
    }

    fn machine_hook(&self, owner_id: &str, machine_id: &str, id: &str) -> Result<Hook, CallError> {
        match self.db.get_hook(id).map_err(plain)? {
            Some(h) if h.owner_id == owner_id && h.machine_id == machine_id => Ok(h),
            _ => Err(no_such_hook()),
        }
    }

    /// `RegisterHook`: the machine's call.
    pub fn register_hook(
        &self,
        owner_id: &str,
        machine_id: &str,
        req: &pb::RegisterHookRequest,
    ) -> Result<pb::RegisterHookResponse, CallError> {
        if !hook_id(&req.hook_id) {
            return Err(call_err(CallCode::InvalidArgument, "a hook's id is hk_ and a ULID"));
        }
        let old = self.db.get_hook(&req.hook_id).map_err(plain)?;
        if let Some(o) = &old
            && (o.owner_id != owner_id || o.machine_id != machine_id)
        {
            return Err(call_err(CallCode::AlreadyExists, "another machine's hook has this id"));
        }
        let now = self.now();
        let mut h = Hook {
            id: req.hook_id.clone(),
            owner_id: owner_id.into(),
            machine_id: machine_id.into(),
            kind: req.kind.clone(),
            name: crate::clients::clip(req.name.trim(), 80),
            token_hash: Vec::new(),
            sealed_secret: None,
            created_at: old.as_ref().map_or(now, |o| o.created_at),
            updated_at: now,
        };
        match req.kind.as_str() {
            "generic" => {
                if req.token_sha256.len() != 32 || !req.secret.is_empty() {
                    return Err(call_err(
                        CallCode::InvalidArgument,
                        "a generic hook gives its token's SHA-256, never the token",
                    ));
                }
                h.token_hash = req.token_sha256.clone();
            }
            "github" => {
                if !(16..=256).contains(&req.secret.len()) {
                    return Err(call_err(CallCode::InvalidArgument, "a GitHub hook's secret is 16 to 256 characters"));
                }
                h.token_hash = Sha256::digest(req.secret.as_bytes()).to_vec();
                h.sealed_secret = Some(self.vault.seal(req.secret.as_bytes(), &hook_aad(&h.id)).map_err(plain)?);
            }
            _ => return Err(call_err(CallCode::InvalidArgument, r#"a hook is "generic" or "github""#)),
        }
        self.db.put_hook(&h).map_err(plain)?;
        self.info(
            "mcp: hook registered",
            &[
                ("owner", owner_id.into()),
                ("machine", machine_id.into()),
                ("hook", h.id.clone()),
                ("kind", h.kind.clone()),
            ],
        );
        Ok(pb::RegisterHookResponse { url: self.hook_url(&h.id), ..Default::default() })
    }

    /// `RemoveHook`: a hook that is not the machine's is gone already.
    pub fn remove_hook(&self, owner_id: &str, machine_id: &str, id: &str) -> Result<(), CallError> {
        match self.machine_hook(owner_id, machine_id, id) {
            Ok(h) => self.db.delete_hook(&h.id).map_err(plain),
            Err(e) if e.code == CallCode::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// `TestHook`: a test event, delivered as a request's is.
    pub fn test_hook(&self, owner_id: &str, machine_id: &str, id: &str) -> Result<pb::HookDelivery, CallError> {
        let h = self.machine_hook(owner_id, machine_id, id)?;
        let name = if h.name.is_empty() { h.id.clone() } else { h.name.clone() };
        let ev = Event {
            source: h.kind.clone(),
            event: "test".into(),
            text: format!("**Webhook test** · {name}\n\n{TEST_TEXT}"),
            test: true,
        };
        let (r, _) = self.take_hook_event(&h, "", ev).map_err(relay_call_error)?;
        Ok(self.delivery_views(owner_id, vec![r]).remove(0))
    }

    /// `ListHookDeliveries`: a hook's last receipts, newest first.
    pub fn list_hook_deliveries(
        &self,
        owner_id: &str,
        machine_id: &str,
        id: &str,
        limit: i64,
    ) -> Result<Vec<pb::HookDelivery>, CallError> {
        let h = self.machine_hook(owner_id, machine_id, id)?;
        let limit = if limit <= 0 || limit > KEPT_HOOK_RECEIPTS as i64 { KEPT_HOOK_RECEIPTS as i64 } else { limit };
        let rs = self.db.list_hook_receipts(&h.id, limit).map_err(plain)?;
        Ok(self.delivery_views(owner_id, rs))
    }

    /// `deliveryViews`: receipts with what became of their messages.
    fn delivery_views(&self, owner_id: &str, rs: Vec<HookReceipt>) -> Vec<pb::HookDelivery> {
        let ids: Vec<String> = rs.iter().map(|r| r.receipt_id.clone()).collect();
        let states = self.relay.hook_message_states(owner_id, &ids);
        rs.into_iter()
            .map(|r| pb::HookDelivery {
                state: receipt_state(states.get(&r.receipt_id)),
                receipt_id: r.receipt_id,
                received_at: MessageField::some(stamp(r.received_at)),
                source: r.source,
                event: r.event,
                duplicates: r.duplicates as u32,
                test: r.test,
                summary: r.summary,
                ..Default::default()
            })
            .collect()
    }

    /// `allowHook`: false once HOOK_RATE requests fell in a minute.
    fn allow_hook(&self, id: &str) -> bool {
        let mut rate = self.hook_locks.rate.lock().unwrap();
        let now = Instant::now();
        let recent = rate.entry(id.to_string()).or_default();
        recent.retain(|t| now.duration_since(*t) < Duration::from_secs(60));
        if recent.len() >= HOOK_RATE {
            return false;
        }
        recent.push(now);
        true
    }

    /// `takeHookEvent`: delivers ev to the hook's machine, unless the hook
    /// saw the same event (key) within the window: then it is counted, and
    /// its first receipt answered (a duplicate).
    fn take_hook_event(&self, h: &Hook, key: &str, ev: Event) -> Result<(HookReceipt, bool), RelayError> {
        let lock = self.hook_locks.lock(&h.id);
        let _g = lock.lock().unwrap();
        let store = |e: crate::store::StoreError| RelayError { code: ErrorCode::Other, message: e.to_string() };
        let now = self.now();
        if !key.is_empty()
            && let Some(mut old) = self.db.find_hook_receipt(&h.id, key, now - HOOK_DEDUPE_WINDOW).map_err(store)?
        {
            self.db.count_hook_duplicate(&h.id, &old.receipt_id).map_err(store)?;
            old.duplicates += 1;
            self.info(
                "mcp: a hook event again, counted once",
                &[("hook", h.id.clone()), ("receipt", old.receipt_id.clone()), ("event", ev.event.clone())],
            );
            return Ok((old, true));
        }
        let text = clip_text(ev.text.trim(), MAX_HOOK_TEXT);
        let rec = HookReceipt {
            hook_id: h.id.clone(),
            receipt_id: format!("msg_{}", ulid_lower()),
            key: key.into(),
            received_at: now,
            source: ev.source,
            event: crate::clients::clip(&ev.event, 60),
            summary: crate::clients::clip(&first_line(&text), 160),
            duplicates: 0,
            test: ev.test,
        };
        let he = HookEvent {
            hook_id: h.id.clone(),
            receipt_id: rec.receipt_id.clone(),
            source: rec.source.clone(),
            event: rec.event.clone(),
            text,
            received_at: MessageField::some(stamp(now)),
            test: ev.test,
            ..Default::default()
        };
        self.relay.deliver_hook_event(&h.owner_id, &h.machine_id, &rec.receipt_id, he)?;
        if let Err(e) = self.db.add_hook_receipt(&rec) {
            self.warn("mcp: keeping a hook's receipt", &[("hook", h.id.clone()), ("err", e.to_string())]);
        }
        if let Err(e) = self.db.prune_hook_receipts(&h.id, now - HOOK_DEDUPE_WINDOW) {
            self.warn("mcp: pruning a hook's receipts", &[("hook", h.id.clone()), ("err", e.to_string())]);
        }
        self.info(
            "mcp: a hook event delivered",
            &[
                ("hook", h.id.clone()),
                ("receipt", rec.receipt_id.clone()),
                ("source", rec.source.clone()),
                ("event", rec.event.clone()),
                ("test", rec.test.to_string()),
            ],
        );
        Ok((rec, false))
    }

    /// `requestHook`: the hook of a request's path, or the answer.
    fn request_hook(&self, id: &str) -> Result<Hook, Resp> {
        if !hook_id(id) {
            return Err(hook_error(StatusCode::NOT_FOUND, "not_found", "no such hook"));
        }
        match self.db.get_hook(id) {
            Err(_) => Err(hook_error(StatusCode::SERVICE_UNAVAILABLE, "unavailable", "try again in a moment")),
            Ok(None) => {
                Err(hook_error(StatusCode::NOT_FOUND, "not_found", "no such hook: it was deleted, or the URL is wrong"))
            }
            Ok(Some(h)) => Ok(h),
        }
    }

    /// The kind of the hook a request is for, for how much of its body to
    /// read; and the answer to one that goes no further (`handleHook` until
    /// it reads the body).
    pub(crate) fn hook_before_body(&self, id: &str, headers: &HeaderMap) -> Result<(Hook, usize), Resp> {
        let h = self.request_hook(id)?;
        let limit = if h.kind == "github" { MAX_GITHUB_BODY } else { MAX_GENERIC_BODY };
        if h.kind == "generic" && !bearer_matches(headers, &h) {
            let mut r = hook_error(
                StatusCode::UNAUTHORIZED,
                "unauthorized",
                "send the hook's token as Authorization: Bearer <token>",
            );
            r.headers_mut()
                .insert(http::header::WWW_AUTHENTICATE, HeaderValue::from_static(r#"Bearer realm="aide-hook""#));
            return Err(r);
        }
        Ok((h, limit))
    }

    /// `handleHook`, once the body (at most limit+1 bytes of it) is read.
    pub(crate) fn handle_hook(&self, h: Hook, limit: usize, headers: &HeaderMap, body: Result<Bytes, String>) -> Resp {
        let Ok(body) = body else {
            return hook_error(StatusCode::BAD_REQUEST, "bad_request", "the body didn't arrive whole");
        };
        if body.len() > limit {
            return hook_error(StatusCode::PAYLOAD_TOO_LARGE, "too_large", &format!("at most {} KiB", limit >> 10));
        }
        let raw = |name: &str| headers.get(name).map(|v| v.as_bytes()).unwrap_or_default();
        let (key, ev) = if h.kind == "github" {
            if !self.github_signed(&h, raw("x-hub-signature-256"), &body) {
                return hook_error(
                    StatusCode::UNAUTHORIZED,
                    "bad_signature",
                    "X-Hub-Signature-256 doesn't match the hook's secret",
                );
            }
            let key = valid_utf8(&clip_bytes(raw("x-github-delivery"), 100));
            match github_event(&valid_utf8(raw("x-github-event")), &body) {
                Ok(ev) => (key, ev),
                Err(e) => return hook_error(StatusCode::BAD_REQUEST, "bad_request", e),
            }
        } else {
            let key = valid_utf8(&clip_bytes(raw("idempotency-key"), 200));
            let ct = std::str::from_utf8(raw("content-type")).unwrap_or("");
            match generic_event(ct, raw("x-event-type"), &body) {
                Ok(ev) => (key, ev),
                Err(e) => return hook_error(StatusCode::BAD_REQUEST, "bad_request", e),
            }
        };
        if !self.allow_hook(&h.id) {
            let mut r = hook_error(
                StatusCode::TOO_MANY_REQUESTS,
                "rate_limited",
                &format!("at most {HOOK_RATE} events a minute per hook"),
            );
            r.headers_mut().insert(http::header::RETRY_AFTER, HeaderValue::from_static("60"));
            return r;
        }
        let event = ev.event.clone();
        let (rec, dup) = match self.take_hook_event(&h, &key, ev) {
            Ok(x) => x,
            Err(e) => {
                let (mut status, mut code, mut retry) = (StatusCode::SERVICE_UNAVAILABLE, "unavailable", false);
                match e.code {
                    ErrorCode::ResourceExhausted => {
                        (status, code, retry) = (StatusCode::INSUFFICIENT_STORAGE, "inbox_full", true);
                    }
                    ErrorCode::FailedPrecondition => code = "machine_not_ready",
                    // The event itself: no retry helps.
                    ErrorCode::InvalidArgument => (status, code) = (StatusCode::BAD_REQUEST, "bad_request"),
                    _ => {}
                }
                self.warn(
                    "mcp: a hook event not delivered",
                    &[("hook", h.id.clone()), ("event", event), ("err", e.message.clone())],
                );
                let msg = if e.code == ErrorCode::Other { "try again later" } else { &e.message };
                let mut r = hook_error(status, code, &format!("not delivered: {msg}"));
                if retry {
                    r.headers_mut().insert(http::header::RETRY_AFTER, HeaderValue::from_static("300"));
                }
                return r;
            }
        };
        let id = rec.receipt_id.clone();
        let state = self.delivery_views(&h.owner_id, vec![rec]).remove(0).state;
        let mut out = BTreeMap::new();
        out.insert("receipt", Val::Str(id.clone()));
        out.insert("status", Val::Str(state));
        out.insert("duplicate", Val::Bool(dup));
        out.insert("status_url", Val::Str(format!("{}/receipts/{id}", self.hook_url(&h.id))));
        write_json(if dup { StatusCode::OK } else { StatusCode::ACCEPTED }, &json_of(out))
    }

    /// `handleHookReceipt`: what became of a request, GET
    /// /hooks/{id}/receipts/{receipt}, with the hook's token (a GitHub
    /// hook's secret) as its Bearer token.
    pub(crate) fn handle_hook_receipt(&self, id: &str, receipt: &str, headers: &HeaderMap) -> Resp {
        let h = match self.request_hook(id) {
            Ok(h) => h,
            Err(r) => return r,
        };
        if !bearer_matches(headers, &h) {
            let mut r = hook_error(
                StatusCode::UNAUTHORIZED,
                "unauthorized",
                "send the hook's token (a GitHub hook's secret) as Authorization: Bearer <token>",
            );
            r.headers_mut()
                .insert(http::header::WWW_AUTHENTICATE, HeaderValue::from_static(r#"Bearer realm="aide-hook""#));
            return r;
        }
        let rec = match self.db.get_hook_receipt(&h.id, receipt) {
            Err(_) => return hook_error(StatusCode::SERVICE_UNAVAILABLE, "unavailable", "try again in a moment"),
            Ok(None) => {
                return hook_error(StatusCode::NOT_FOUND, "not_found", "no such receipt (receipts are kept 7 days)");
            }
            Ok(Some(r)) => r,
        };
        let at = rec.received_at;
        let d = self.delivery_views(&h.owner_id, vec![rec]).remove(0);
        let mut out = BTreeMap::new();
        out.insert("receipt", Val::Str(d.receipt_id));
        out.insert("status", Val::Str(d.state));
        out.insert("received_at", Val::Str(crate::uploads::rfc3339(at)));
        out.insert("event", Val::Str(d.event));
        out.insert("duplicates", Val::Num(f64::from(d.duplicates)));
        out.insert("test", Val::Bool(d.test));
        write_json(StatusCode::OK, &json_of(out))
    }

    fn github_signed(&self, h: &Hook, sig: &[u8], body: &[u8]) -> bool {
        let (Some(hex_sig), Some(sealed)) = (sig.strip_prefix(b"sha256="), h.sealed_secret.as_ref()) else {
            return false;
        };
        if sealed.is_empty() {
            return false;
        }
        let Some(got) = hex_decode(hex_sig) else { return false };
        let secret = match self.vault.open(sealed, &hook_aad(&h.id)) {
            Ok(s) => s,
            Err(_) => {
                self.warn("mcp: a hook's secret doesn't open", &[("hook", h.id.clone())]);
                return false;
            }
        };
        let mut mac = Hmac::<Sha256>::new_from_slice(&secret).expect("any key");
        mac.update(body);
        mac.verify_slice(&got).is_ok()
    }
}

/// The relay's error, as the machine's call answers it.
fn relay_call_error(e: RelayError) -> CallError {
    let code = match e.code {
        ErrorCode::ResourceExhausted => CallCode::ResourceExhausted,
        ErrorCode::FailedPrecondition => CallCode::FailedPrecondition,
        ErrorCode::NotFound => CallCode::NotFound,
        ErrorCode::InvalidArgument => CallCode::InvalidArgument,
        ErrorCode::PermissionDenied | ErrorCode::Other => CallCode::Plain,
    };
    CallError { code, message: e.message }
}

fn json_of(m: BTreeMap<&str, Val>) -> serde_json::Value {
    let mut o = serde_json::Map::new();
    for (k, v) in m {
        let v = match v {
            Val::Str(s) => serde_json::Value::String(s),
            Val::Bool(b) => serde_json::Value::Bool(b),
            Val::Num(n) => serde_json::json!(n as u64),
            _ => serde_json::Value::Null,
        };
        o.insert(k.to_string(), v);
    }
    serde_json::Value::Object(o)
}

/// `hookError`.
fn hook_error(status: StatusCode, code: &str, msg: &str) -> Resp {
    let mut m = BTreeMap::new();
    m.insert("error", code);
    m.insert("error_description", msg);
    write_json(status, &m)
}

/// `bearerMatches`: whether the request's Bearer token is the hook's.
fn bearer_matches(headers: &HeaderMap, h: &Hook) -> bool {
    let v = headers.get(http::header::AUTHORIZATION).map(|v| v.as_bytes()).unwrap_or_default();
    let Some(tok) = v.strip_prefix(b"Bearer ") else { return false };
    if tok.is_empty() {
        return false;
    }
    let sum = Sha256::digest(trim_bytes(tok));
    sum.len() == h.token_hash.len() && sum.iter().zip(&h.token_hash).fold(0u8, |a, (x, y)| a | (x ^ y)) == 0
}

fn hex_decode(s: &[u8]) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    let d = |c: u8| (c as char).to_digit(16).map(|v| v as u8);
    s.chunks(2).map(|p| Some(d(p[0])? << 4 | d(p[1])?)).collect()
}

// ---------------------------------------------------------------------------
// Go's strings on bytes that need not be UTF-8: a byte that doesn't start
// a rune reads as U+FFFD, one byte wide.

/// The runes of b as Go ranges over them: the rune (None for a byte that
/// doesn't read) and its bytes.
fn runes(b: &[u8]) -> Vec<(Option<char>, &[u8])> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let n = match b[i] {
            0x00..=0x7f => 1,
            0xc2..=0xdf => 2,
            0xe0..=0xef => 3,
            0xf0..=0xf4 => 4,
            _ => 0,
        };
        let c = (n > 0 && i + n <= b.len()).then(|| std::str::from_utf8(&b[i..i + n]).ok()).flatten();
        match c {
            Some(s) => {
                out.push((s.chars().next(), &b[i..i + n]));
                i += n;
            }
            None => {
                out.push((None, &b[i..i + 1]));
                i += 1;
            }
        }
    }
    out
}

/// `strings.ToValidUTF8(s, "\uFFFD")`: each run of bytes that don't read
/// made one U+FFFD.
pub(crate) fn valid_utf8(b: &[u8]) -> String {
    let mut out = String::new();
    let mut bad = false;
    for (c, _) in runes(b) {
        match c {
            Some(c) => {
                out.push(c);
                bad = false;
            }
            None if !bad => {
                out.push('\u{FFFD}');
                bad = true;
            }
            None => {}
        }
    }
    out
}

/// `strings.TrimSpace` on bytes.
fn trim_bytes(b: &[u8]) -> &[u8] {
    let rs = runes(b);
    let space = |r: &(Option<char>, &[u8])| r.0.is_some_and(char::is_whitespace);
    let start = rs.iter().take_while(|r| space(r)).map(|r| r.1.len()).sum::<usize>();
    let end = rs.iter().rev().take_while(|r| space(r)).map(|r| r.1.len()).sum::<usize>();
    if start >= b.len() { &[] } else { &b[start..b.len() - end] }
}

/// `clip` on bytes: whitespace runs made one space; past n runes, the
/// first n (a byte that doesn't read made U+FFFD) and "…".
fn clip_bytes(b: &[u8], n: usize) -> Vec<u8> {
    let mut fields: Vec<Vec<u8>> = Vec::new();
    let mut cur: Option<Vec<u8>> = None;
    for (c, bytes) in runes(b) {
        if c.is_some_and(char::is_whitespace) {
            if let Some(f) = cur.take() {
                fields.push(f);
            }
        } else {
            cur.get_or_insert_with(Vec::new).extend_from_slice(bytes);
        }
    }
    fields.extend(cur);
    let joined = fields.join(&b' ');
    let rs = runes(&joined);
    if rs.len() <= n {
        return joined;
    }
    let mut out = String::new();
    for (c, _) in &rs[..n] {
        out.push(c.unwrap_or('\u{FFFD}'));
    }
    out.push('…');
    out.into_bytes()
}

/// `clipText`: s clipped to n characters, its lines kept.
fn clip_text(s: &str, n: usize) -> String {
    if s.chars().count() > n {
        let mut out: String = s.chars().take(n).collect();
        out.push('…');
        return out;
    }
    s.to_string()
}

/// `firstLine`: a text's first line, without its Markdown emphasis.
fn first_line(s: &str) -> String {
    let s = s.trim_start_matches(['#', ' ', '\n']);
    let s = s.split('\n').next().unwrap_or("");
    s.replace("**", "").trim().to_string()
}

fn cmp_or<'a>(a: &'a str, b: &'a str) -> &'a str {
    if a.is_empty() { b } else { a }
}

/// Whether a JSON key names a Go struct field (`json` folds the case of
/// names, ſ and K included).
fn names_field(key: &str, field: &str) -> bool {
    let folded: String = key
        .chars()
        .map(|c| match c {
            'ſ' => 's',
            'K' => 'k',
            c => c.to_ascii_lowercase(),
        })
        .collect();
    folded == field
}

/// `genericEvent`: a generic hook's request: JSON with "message" (or
/// "text"), and "title", "event" and "url" if it likes; or plain text.
fn generic_event(content_type: &str, event_type: &[u8], body: &[u8]) -> Result<Event, &'static str> {
    let mut ev = Event {
        source: "generic".into(),
        event: valid_utf8(&clip_bytes(trim_bytes(event_type), 60)),
        text: String::new(),
        test: false,
    };
    let mt = crate::web::media_type(content_type).0;
    let trimmed = trim_bytes(body);
    if mt == "application/json" || mt.ends_with("+json") || (mt.is_empty() && trimmed.starts_with(b"{")) {
        let bad = r#"the body is JSON like {"message": "…"}"#;
        let mut f: HashMap<&str, String> = HashMap::new();
        match Val::parse(body).ok_or(bad)? {
            Val::Null => {}
            Val::Obj(_) => {
                for (k, v) in crate::goval::object_members(body).ok_or(bad)? {
                    let Some(field) =
                        ["message", "text", "title", "event", "url"].into_iter().find(|f| names_field(&k, f))
                    else {
                        continue;
                    };
                    match v {
                        Val::Str(s) => {
                            f.insert(field, s);
                        }
                        Val::Null => {}
                        _ => return Err(bad),
                    }
                }
            }
            _ => return Err(bad),
        }
        let get = |k: &str| f.get(k).map(|s| s.trim()).unwrap_or("");
        let msg = cmp_or(get("message"), get("text"));
        if msg.is_empty() {
            return Err(r#"nothing to say: give "message" (or "text")"#);
        }
        if !f.get("event").is_none_or(|e| e.is_empty()) {
            ev.event = crate::clients::clip(get("event"), 60);
        }
        let mut b = String::new();
        let t = get("title");
        if !t.is_empty() {
            b += &format!("**{}**\n\n", crate::clients::clip(t, 200));
        }
        b += msg;
        let u = get("url");
        if u.starts_with("https://") || u.starts_with("http://") {
            b += &format!("\n\n{}", crate::clients::clip(u, 500));
        }
        ev.text = b;
        return Ok(ev);
    }
    if trimmed.is_empty() {
        return Err(r#"nothing to say: send JSON like {"message": "…"}, or text"#);
    }
    ev.text = valid_utf8(trimmed);
    Ok(ev)
}

// ---------------------------------------------------------------------------
// GitHub's events, in a few lines each.

/// `ghObj.obj`.
fn obj<'a>(v: &'a Val, k: &str) -> &'a Val {
    static NULL: Val = Val::Null;
    match v.get(k) {
        Some(o @ Val::Obj(_)) => o,
        _ => &NULL,
    }
}

/// `ghObj.str`: a string, a number (`'f', -1`) or a bool as text.
fn gstr(v: &Val, k: &str) -> String {
    match v.get(k) {
        Some(Val::Str(s)) => s.clone(),
        Some(Val::Num(n)) => format!("{n}"),
        Some(Val::Bool(b)) => b.to_string(),
        _ => String::new(),
    }
}

/// `ghObj.list`: the objects of a list.
fn list<'a>(v: &'a Val, k: &str) -> Vec<&'a Val> {
    match v.get(k) {
        Some(Val::Arr(a)) => a.iter().filter(|x| matches!(x, Val::Obj(_))).collect(),
        _ => Vec::new(),
    }
}

/// `stringsOf`.
fn strings_of(v: Option<&Val>) -> Vec<String> {
    match v {
        Some(Val::Arr(a)) => {
            a.iter().filter_map(|x| if let Val::Str(s) = x { Some(s.clone()) } else { None }).collect()
        }
        _ => Vec::new(),
    }
}

/// `githubEvent`.
fn github_event(event: &str, body: &[u8]) -> Result<Event, &'static str> {
    use crate::clients::clip;
    let event = event.trim();
    if event.is_empty() {
        return Err("no X-GitHub-Event: this hook takes GitHub's webhooks");
    }
    let bad = "GitHub's payload is JSON (content type application/json)";
    let p = Val::parse(body).ok_or(bad)?;
    if !matches!(p, Val::Obj(_) | Val::Null) {
        return Err(bad);
    }
    let repo = gstr(obj(&p, "repository"), "full_name");
    let sender = gstr(obj(&p, "sender"), "login");
    let action = gstr(&p, "action");
    let name = if action.is_empty() { event.to_string() } else { format!("{event}.{action}") };
    let mut b = format!("**GitHub · {name}**");
    if !repo.is_empty() {
        b += &format!(" · {repo}");
    }
    b += "\n\n";
    let mut link = String::new();
    match event {
        "ping" => {
            b += &format!("GitHub webhook connected (ping). {}", gstr(&p, "zen"));
            let h = obj(&p, "hook");
            if !gstr(h, "type").is_empty() {
                b += &format!("\nHook {}, events: {}", gstr(h, "id"), strings_of(h.get("events")).join(", "));
            }
        }
        "push" => {
            let commits = list(&p, "commits");
            let r = gstr(&p, "ref");
            let r = r.strip_prefix("refs/heads/").unwrap_or(&r);
            let r = r.strip_prefix("refs/tags/").unwrap_or(r);
            b += &format!(
                "{} pushed {} commit(s) to {r}",
                cmp_or(&gstr(obj(&p, "pusher"), "name"), &sender),
                commits.len()
            );
            if gstr(&p, "forced") == "true" {
                b += " (forced)";
            }
            for (i, c) in commits.iter().enumerate() {
                if i == 5 {
                    b += &format!("\n- … {} more", commits.len() - 5);
                    break;
                }
                let id = gstr(c, "id");
                let short = valid_utf8(&id.as_bytes()[..id.len().min(7)]);
                b += &format!("\n- {short} {}", clip(&first_line(&gstr(c, "message")), 100));
            }
            link = gstr(&p, "compare");
        }
        "pull_request" | "pull_request_review" | "pull_request_review_comment" => {
            let pr = obj(&p, "pull_request");
            let verb =
                if action == "closed" && gstr(pr, "merged") == "true" { "merged".to_string() } else { action.clone() };
            let title = clip(&gstr(pr, "title"), 200);
            match event {
                "pull_request" => {
                    b += &format!("PR #{} {verb} by {sender}: {title}", gstr(pr, "number"));
                    link = gstr(pr, "html_url");
                }
                "pull_request_review" => {
                    let r = obj(&p, "review");
                    b += &format!("{sender} reviewed PR #{} ({}): {title}", gstr(pr, "number"), gstr(r, "state"));
                    let t = gstr(r, "body");
                    if !t.trim().is_empty() {
                        b += &format!("\n> {}", clip(t.trim(), 300));
                    }
                    link = gstr(r, "html_url");
                }
                _ => {
                    let c = obj(&p, "comment");
                    b += &format!(
                        "{sender} commented on PR #{}: {title}\n> {}",
                        gstr(pr, "number"),
                        clip(gstr(c, "body").trim(), 300)
                    );
                    link = gstr(c, "html_url");
                }
            }
        }
        "issues" => {
            let is = obj(&p, "issue");
            b += &format!("Issue #{} {action} by {sender}: {}", gstr(is, "number"), clip(&gstr(is, "title"), 200));
            link = gstr(is, "html_url");
        }
        "issue_comment" => {
            let (is, c) = (obj(&p, "issue"), obj(&p, "comment"));
            b += &format!(
                "{sender} commented on #{}: {}\n> {}",
                gstr(is, "number"),
                clip(&gstr(is, "title"), 200),
                clip(gstr(c, "body").trim(), 300)
            );
            link = gstr(c, "html_url");
        }
        "workflow_run" => {
            let wr = obj(&p, "workflow_run");
            b += &format!(
                "Workflow {} {} on {}: {}",
                gstr(wr, "name"),
                cmp_or(&gstr(wr, "conclusion"), &gstr(wr, "status")),
                gstr(wr, "head_branch"),
                clip(&first_line(&gstr(wr, "display_title")), 120)
            );
            link = gstr(wr, "html_url");
        }
        "check_run" | "check_suite" => {
            let c = obj(&p, event);
            b += &format!(
                "{} {action}: {}",
                cmp_or(&gstr(c, "name"), event),
                cmp_or(&gstr(c, "conclusion"), &gstr(c, "status"))
            );
            link = gstr(c, "html_url");
        }
        "release" => {
            let r = obj(&p, "release");
            b += &format!("Release {} {action} by {sender}: {}", gstr(r, "tag_name"), clip(&gstr(r, "name"), 200));
            link = gstr(r, "html_url");
        }
        _ => {
            b += &format!("GitHub event {name}");
            if !sender.is_empty() {
                b += &format!(" by {sender}");
            }
        }
    }
    if !link.is_empty() {
        b += &format!("\n{link}");
    }
    Ok(Event { source: "github".into(), event: name, text: b, test: false })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_bytes_as_go() {
        assert_eq!(valid_utf8(b"a\xe4\xbd\xffb\xff"), "a\u{FFFD}b\u{FFFD}");
        assert_eq!(trim_bytes(b" \t\xffx \n"), b"\xffx");
        assert_eq!(clip_bytes(b"  a   b\xff ", 10), b"a b\xff");
        assert_eq!(String::from_utf8(clip_bytes(b"ab\xffcd", 3)).unwrap(), "ab\u{FFFD}…");
        assert_eq!(first_line("## **Hi** there\nmore"), "Hi there");
        assert!(names_field("MeſſAGE", "message") && names_field("URL", "url") && !names_field("msg", "message"));
        assert_eq!(gstr(&Val::parse(br#"{"n":1e21,"f":0.5,"b":true}"#).unwrap(), "n"), "1000000000000000000000");
    }
}
