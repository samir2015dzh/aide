//! Doorbells (Go doorbells.go, wakerequests.go; docs/agent-names.md §7): a
//! webhook per address, an agent or a name under it, rung when messages
//! wait for it. The gateway keeps them for every kind of agent, their keys
//! in its vault, and serves the relay's doorbell calls. A sender puts the
//! name of a woken address on the envelope; that is how the gateway knows
//! whom to wake without opening anything. A ring carries no message: it
//! says only that some wait, and how to read them.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aide_proto::aide::relay::v1 as pb;
use base64::Engine;
use buffa::MessageField;
use buffa_types::google::protobuf::Timestamp;
use bytes::Bytes;
use hmac::{Hmac, Mac};
use http::{HeaderMap, HeaderValue, Method};
use sha2::{Digest, Sha256};

use crate::clients::go_quote;
use crate::connections::agent_id;
use crate::fetch::{self, Allowed, FetchError, Kind};
use crate::gateway::{Gateway, random_bytes, ulid_lower};
use crate::goval::{Val, val_obj};
use crate::mcp::CallResult;
use crate::store::{Connection, Doorbell, STATE_ACTIVE, WAKE_LINK_TTL_MS, WakeLink, WakeProblem, WakeRing};
use crate::tools::failure;

/// `wakeDescription`.
pub(crate) const WAKE_DESCRIPTION: &str = include_str!("wake_description.txt");

/// `inboxURIScheme`.
pub(crate) const INBOX_URI_SCHEME: &str = "aide://inbox/";

const MINUTE: i64 = 60_000;

/// `ringAgain`: a doorbell whose messages still wait rings again this long
/// after its last ring, then this long.
pub(crate) const RING_AGAIN: [i64; 2] = [15 * MINUTE, 60 * MINUTE];

/// `loopEvery`: the gateway's loop's beat.
pub(crate) const LOOP_EVERY: Duration = Duration::from_secs(5);

/// `maxLiveWakeLinks`.
const MAX_LIVE_WAKE_LINKS: usize = 32;

/// The code of an error the relay's doorbell calls answer with (a connect
/// code), or none: an error of the store's or the vault's, which the relay
/// answers Unknown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallCode {
    InvalidArgument,
    NotFound,
    ResourceExhausted,
    FailedPrecondition,
    AlreadyExists,
    Plain,
}

/// An error of the relay's doorbell and hook calls.
#[derive(Debug, Clone)]
pub struct CallError {
    pub code: CallCode,
    pub message: String,
}

impl CallError {
    fn new(code: CallCode, message: impl Into<String>) -> CallError {
        CallError { code, message: message.into() }
    }

    fn plain(e: impl std::fmt::Display) -> CallError {
        CallError::new(CallCode::Plain, e.to_string())
    }

    /// The error's text as Go's `err.Error()` writes it: a connect error's
    /// with its code first.
    pub fn go_error(&self) -> String {
        let code = match self.code {
            CallCode::InvalidArgument => "invalid_argument",
            CallCode::NotFound => "not_found",
            CallCode::ResourceExhausted => "resource_exhausted",
            CallCode::FailedPrecondition => "failed_precondition",
            CallCode::AlreadyExists => "already_exists",
            CallCode::Plain => return self.message.clone(),
        };
        format!("{code}: {}", self.message)
    }
}

impl std::fmt::Display for CallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// `ringState`: one address's ringing.
struct RingState {
    /// Tells a state from the one that replaced it (Go compares pointers).
    id: u64,
    last: i64,
    /// A ring waits for the minute to pass.
    pending: bool,
    /// Rings since the last new message.
    again: usize,
}

/// `ringer` and `wakeBusy`: what the gateway's doorbells keep in memory.
#[derive(Default)]
pub(crate) struct Bells {
    rings: Mutex<(u64, HashMap<String, RingState>)>,
    wake_busy: Mutex<HashSet<String>>,
}

fn bell_key(owner_id: &str, inbox: &str, name: &str) -> String {
    format!("{owner_id}\x00{inbox}\x00{name}")
}

fn doorbell_aad(d: &Doorbell, what: &str) -> Vec<u8> {
    format!("{}{what}\x00{}", aide_identity::legacy::MCP_DOORBELL, bell_key(&d.owner_id, &d.inbox, &d.name))
        .into_bytes()
}

/// `linkAAD`: seals the key an agent gave with its wake link.
fn link_aad(code_hash: &str) -> Vec<u8> {
    format!("{}request\x00{code_hash}", aide_identity::legacy::MCP_DOORBELL).into_bytes()
}

/// `linkSecretAAD`: seals the signing secret an agent gave with it.
fn link_secret_aad(code_hash: &str) -> Vec<u8> {
    format!("{}request-secret\x00{code_hash}", aide_identity::legacy::MCP_DOORBELL).into_bytes()
}

/// `hashCode`.
fn hash_code(code: &str) -> String {
    hex(&Sha256::digest(format!("{}{code}", aide_identity::legacy::WAKE_LINK)))
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Lower-case base32 (RFC 4648 alphabet) without padding.
fn base32_lower(b: &[u8]) -> String {
    const A: &[u8] = b"abcdefghijklmnopqrstuvwxyz234567";
    let (mut out, mut acc, mut bits) = (String::new(), 0u32, 0);
    for &x in b {
        acc = (acc << 8) | x as u32;
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(A[((acc >> bits) & 31) as usize] as char);
        }
    }
    if bits > 0 {
        out.push(A[((acc << (5 - bits)) & 31) as usize] as char);
    }
    out
}

pub(crate) fn stamp(ms: i64) -> Timestamp {
    Timestamp { seconds: ms.div_euclid(1000), nanos: (ms.rem_euclid(1000) * 1_000_000) as i32, ..Default::default() }
}

/// `wakeName`: a name under an agent in its one form; "" stays the agent.
fn wake_name_call(name: &str) -> Result<String, CallError> {
    if name.is_empty() {
        return Ok(String::new());
    }
    aide_identity::normalize_name(name)
        .map_err(|e| CallError::new(CallCode::InvalidArgument, format!("name {}: {e}", go_quote(name))))
}

/// `wakeName`, for a tool: the error as Go's connect error reads.
pub(crate) fn wake_name(name: &str) -> Result<String, String> {
    wake_name_call(name).map_err(|e| e.go_error())
}

/// `inboxURI`: the address of an inbox's resource.
pub(crate) fn inbox_uri(client_id: &str, name: &str) -> String {
    let mut u = format!("{INBOX_URI_SCHEME}{client_id}");
    if !name.is_empty() {
        u += "?as=";
        u += &crate::gourl::query_escape(name);
    }
    u
}

/// `ringText`.
pub(crate) fn ring_text(name: &str) -> String {
    if name.is_empty() {
        return "Messages are waiting for you in Aide: call message_list, with as set to your own name if you use one (or run: aide message list), handle them, then acknowledge each.".into();
    }
    format!(
        "Messages are waiting for {name} in Aide: call message_list with as {} (or run: aide message list --as {name}), handle them, then acknowledge each.",
        go_quote(name)
    )
}

/// `tryText`: what a try the owner asked for says.
fn try_text(name: &str) -> String {
    if name.is_empty() {
        return "Aide is trying this webhook, which your owner just set up. Read any messages waiting for you: call message_list, with as set to your own name if you use one (or run: aide message list), handle them, then acknowledge each.".into();
    }
    format!(
        "Aide is trying this webhook, which your owner just set up. Read any messages waiting for {name}: call message_list with as {} (or run: aide message list --as {name}), handle them, then acknowledge each.",
        go_quote(name)
    )
}

/// `ringBody`, as json.Marshal writes it.
pub(crate) fn ring_body(kind: &str, as_name: &str, waiting: usize, text: &str) -> Vec<u8> {
    let mut out = String::from("{\"type\":");
    crate::goval::write_string(&mut out, kind);
    if !as_name.is_empty() {
        out.push_str(",\"as\":");
        crate::goval::write_string(&mut out, as_name);
    }
    if waiting != 0 {
        out.push_str(&format!(",\"waiting\":{waiting}"));
    }
    out.push_str(",\"text\":");
    crate::goval::write_string(&mut out, text);
    out.push('}');
    out.into_bytes()
}

/// `authorizationValue`: the Authorization value a webhook takes, from
/// what the owner pasted.
fn authorization_value(s: &str) -> String {
    let mut s = s.trim().to_string();
    if let Some(i) = s.to_ascii_lowercase().find("authorization:") {
        s = s[i + "authorization:".len()..].trim().to_string();
    }
    loop {
        let low = s.to_ascii_lowercase();
        if low.starts_with("bearer ") && s[7..].trim().to_ascii_lowercase().starts_with("bearer ") {
            s = s[7..].trim().to_string();
        } else {
            return s;
        }
    }
}

/// `stops`: a 4xx other than 429 stops a doorbell.
fn stops(status: i64) -> bool {
    (400..500).contains(&status) && status != 429
}

/// `wakeReason`: why a webhook that answered didn't take a ring.
fn wake_reason(status: i64) -> String {
    match status {
        400 => "the webhook answered 400: is the routine turned on?".into(),
        401 | 403 => format!("the webhook answered {status}: the key is wrong"),
        404 | 410 => format!("the webhook answered {status}: no such webhook, check the URL"),
        429 => "the webhook is busy (429): try again in a while".into(),
        s if s >= 500 => format!("the webhook failed ({s}): try again in a while"),
        s if s >= 300 => format!("the webhook answered {s}"),
        _ => String::new(),
    }
}

/// `lastErr`: the innermost words of an error.
fn last_err(s: &str) -> String {
    match s.rfind(": ") {
        Some(i) => s[i + 2..].to_string(),
        None => s.to_string(),
    }
}

/// `ringFailure`: where a ring to target stopped (the step, the host or
/// address, and why, for the owner); none when it got through.
fn ring_failure(target: &str, status: i64, err: Option<&FetchError>) -> (String, String, String) {
    let host = match crate::gourl::Url::parse(target) {
        Some(u) if !u.host.is_empty() => u.host.clone(),
        _ => target.to_string(),
    };
    let Some(e) = err else {
        if (200..300).contains(&status) {
            return (String::new(), String::new(), String::new());
        }
        return ("http".into(), host, wake_reason(status));
    };
    match &e.kind {
        Kind::Refused(ip) => (
            "address".into(),
            ip.to_string(),
            format!(
                "Aide's relay won't ring {host}: it resolves to {ip}, neither a public address nor a tailnet one (100.64.0.0/10)"
            ),
        ),
        Kind::Dns(name) => {
            ("dns".into(), host, format!("Aide's relay can't find {name}: its name doesn't resolve from the relay"))
        }
        Kind::Cert(why) => {
            let r = format!("Aide's relay reached {host} but can't trust its certificate: {why}");
            ("tls".into(), host, r)
        }
        Kind::Redirect(_) => {
            let r = format!(
                "{host} answered with a redirect, which Aide's relay doesn't follow: give the address it redirects to"
            );
            ("redirect".into(), host, r)
        }
        Kind::ConnRefused => {
            let r = format!("Aide's relay reached {host}, but nothing takes connections on its port");
            ("connect".into(), host, r)
        }
        Kind::Timeout => {
            let r = format!("Aide's relay got no answer from {host} in time: is it reachable from the relay?");
            ("timeout".into(), host, r)
        }
        Kind::Other => {
            let r = format!("Aide's relay couldn't connect to {host}: {}", last_err(&e.msg));
            ("connect".into(), host, r)
        }
    }
}

fn problem(field: &str, code: &str, msg: String) -> WakeProblem {
    WakeProblem { field: field.into(), code: code.into(), message: msg }
}

/// `wakeProblems`: what is wrong with a doorbell's webhook as given.
fn wake_problems(raw: &str, auth: &str, tests: bool) -> Vec<WakeProblem> {
    let mut out = Vec::new();
    if !raw.is_empty() {
        match crate::gourl::Url::parse(raw) {
            Some(u) if !u.host.is_empty() && raw.len() <= 2000 => {
                if u.has_user {
                    out.push(problem(
                        "url",
                        "credentials_in_url",
                        "the webhook URL carries a user name or password: give the key as its Authorization value instead"
                            .into(),
                    ));
                } else if u.scheme != "https" && !(tests && u.scheme == "http") {
                    out.push(problem(
                        "url",
                        "not_https",
                        "the webhook URL must start https:// (Aide rings webhooks only over TLS)".into(),
                    ));
                } else if let Ok(ip) = u.hostname().trim_matches(|c| c == '[' || c == ']').parse::<std::net::IpAddr>()
                    && !fetch::doorbell_addr(ip)
                    && !tests
                {
                    out.push(problem(
                        "url",
                        "private_address",
                        format!(
                            "the webhook's address {ip} is neither public nor on a tailnet (100.64.0.0/10): Aide's relay can't ring it"
                        ),
                    ));
                }
            }
            _ => out.push(problem(
                "url",
                "invalid",
                "the webhook URL isn't a URL: give the whole address, starting https://".into(),
            )),
        }
    }
    if auth.len() > 4096 || auth.contains(['\r', '\n']) {
        out.push(problem(
            "authorization",
            "invalid",
            "the key is not one header value: give it on one line, as the endpoint expects it in Authorization".into(),
        ));
    }
    out
}

/// `authHint`: how the owner sees a key, never the key.
fn auth_hint(auth: &str) -> String {
    if auth.is_empty() {
        return String::new();
    }
    let (mut scheme, mut key) = (String::new(), auth.to_string());
    if let Some((s, k)) = auth.split_once(' ')
        && !s.contains(['=', ':'])
    {
        scheme = format!("{s} ");
        key = k.trim().to_string();
    }
    let r: Vec<char> = key.chars().collect();
    let shown = if r.len() >= 12 {
        format!("{}…{}", r[..4].iter().collect::<String>(), r[r.len() - 4..].iter().collect::<String>())
    } else {
        "••••".to_string()
    };
    format!("{scheme}{shown} · sha256 {}", hex(&Sha256::digest(auth.as_bytes())[..4]))
}

/// `parseSigningSecret`: a Standard Webhooks signing secret.
fn parse_signing_secret(s: &str) -> Result<Vec<u8>, String> {
    let t = s.trim();
    let t: String = t.strip_prefix("whsec_").unwrap_or(t).chars().filter(|c| *c != '\r' && *c != '\n').collect();
    let engine = base64::engine::GeneralPurpose::new(
        &base64::alphabet::STANDARD,
        base64::engine::GeneralPurposeConfig::new().with_decode_allow_trailing_bits(true),
    );
    match engine.decode(t) {
        Ok(b) if (16..=64).contains(&b.len()) => Ok(b),
        _ => {
            Err("the signing secret isn't a Standard Webhooks secret: give it as whsec_ and its base64, 16 to 64 bytes"
                .into())
        }
    }
}

fn pb_problem(p: &WakeProblem) -> pb::WakeProblem {
    pb::WakeProblem { field: p.field.clone(), code: p.code.clone(), message: p.message.clone(), ..Default::default() }
}

/// `WakeTell`: what an agent tells its owner about a wake link.
pub fn wake_tell(link: &str, given: bool) -> String {
    let where_ = if link.starts_with("aide://") || link.contains("/wake/") {
        "on a device with the Aide app"
    } else {
        "signed in to Aide"
    };
    let what = if given {
        "check the webhook and its key's fingerprint there, and approve"
    } else {
        "paste the webhook's URL and key there"
    };
    format!(
        "It is waiting in your Aide app (Needs You); or open {link} {where_}. Then {what} (it works once, for 30 minutes)."
    )
}

/// `wakeCodeRE`: a wake link's code, 15 random bytes in lower-case base32.
pub(crate) fn wake_code(s: &str) -> bool {
    s.len() == 24 && s.bytes().all(|c| c.is_ascii_lowercase() || (b'2'..=b'7').contains(&c))
}

/// `wakePage`, for a code.
pub(crate) fn wake_page(code: &str) -> String {
    let app = format!("aide://wake?code={code}");
    include_str!("wake_page.html").replacen("%s", &app, 1).replacen("%s", &app, 1)
}

impl Gateway {
    /// `localWebhooks`: a webhook client that may reach this computer
    /// (tests), whose doorbells may be http and private.
    pub(crate) fn local_webhooks(&self) -> bool {
        self.webhooks == Allowed::Any
    }

    fn get_bell(&self, owner_id: &str, inbox: &str, name: &str) -> Result<Option<Doorbell>, CallError> {
        self.db.get_doorbell(owner_id, inbox, name).map_err(CallError::plain)
    }

    // -----------------------------------------------------------------------
    // The ringer.

    /// `onMessage`: hears of every message the post office takes in, with
    /// the doorbell its sender asked to ring, if any.
    pub fn on_message(self: &Arc<Self>, owner_id: &str, inbox: &str, ring: Option<&str>) {
        if !inbox.starts_with("c_") {
            return;
        }
        let want = match ring {
            Some(r) if !r.is_empty() => aide_identity::normalize_name(r).unwrap_or_default(),
            _ => String::new(),
        };
        let inbox_ref = inbox;
        let (g, owner, inbox, name) = (self.clone(), owner_id.to_string(), inbox.to_string(), want.clone());
        tokio::spawn(async move { g.ring_for(owner, inbox, name, 0) });
        self.push_for(owner_id, inbox_ref, &want); // and over its own MCP connection (push.rs)
    }

    /// `ringFor`: rings the doorbell a message to name rings; a lookup that
    /// failed is tried again a few times, on the loop's beat.
    fn ring_for(self: Arc<Self>, owner_id: String, inbox: String, name: String, tries: u32) {
        let d = match self.doorbell_for(&owner_id, &inbox, &name) {
            Ok(d) => d,
            Err(e) => {
                self.warn(
                    "mcp: looking up a doorbell to ring",
                    &[("owner", owner_id.clone()), ("inbox", inbox.clone()), ("err", e.to_string())],
                );
                if tries < 3 {
                    tokio::spawn(async move {
                        tokio::time::sleep(LOOP_EVERY).await;
                        self.ring_for(owner_id, inbox, name, tries + 1)
                    });
                }
                return;
            }
        };
        if let Some(d) = d
            && d.broken.is_empty()
        {
            self.ring_soon(bell_key(&d.owner_id, &d.inbox, &d.name), true);
        }
    }

    /// `ringSoon`: rings a doorbell now, or once a minute has passed since
    /// its last ring.
    fn ring_soon(self: &Arc<Self>, key: String, fresh: bool) {
        let (id, wait) = {
            let mut r = self.bells.rings.lock().unwrap();
            let (next, state) = &mut *r;
            let st = state.entry(key.clone()).or_insert_with(|| {
                *next += 1;
                RingState { id: *next, last: 0, pending: false, again: 0 }
            });
            if fresh {
                st.again = 0;
            }
            if st.pending {
                return;
            }
            st.pending = true;
            let since = if st.last == 0 { i64::MAX } else { self.now() - st.last };
            (st.id, (MINUTE.saturating_sub(since)).max(0))
        };
        let g = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(wait as u64)).await;
            {
                let mut r = g.bells.rings.lock().unwrap();
                match r.1.get_mut(&key) {
                    // Forgotten while it waited (the doorbell was cleared):
                    // what rings now, if anything, is newer ringing's.
                    Some(st) if st.id == id => {
                        st.pending = false;
                        st.last = g.now();
                    }
                    _ => return,
                }
            }
            // One node: its minute is its own (claimRing).
            g.ring(&key).await;
        });
    }

    /// `ringAgainDue`: rings the doorbells whose messages still wait 15
    /// minutes, then an hour, after their last ring (the loop's).
    pub(crate) fn ring_again_due(self: &Arc<Self>) {
        let now = self.now();
        let mut due = Vec::new();
        {
            let mut r = self.bells.rings.lock().unwrap();
            r.1.retain(|key, st| {
                if st.pending {
                    return true;
                }
                if st.again >= RING_AGAIN.len() {
                    return now - st.last < RING_AGAIN[RING_AGAIN.len() - 1];
                }
                if now - st.last >= RING_AGAIN[st.again] {
                    st.again += 1;
                    due.push(key.clone());
                }
                true
            });
        }
        for key in due {
            self.ring_soon(key, false);
        }
    }

    /// `recallRings`: takes up, on start, the rings the doorbells may still
    /// owe (工单 #239 G-02).
    pub(crate) fn recall_rings(self: &Arc<Self>) {
        let now = self.now();
        let since = now - RING_AGAIN[RING_AGAIN.len() - 1];
        let bells = match self.db.ringing_doorbells(since) {
            Ok(b) => b,
            Err(e) => {
                self.warn("mcp: recalling the doorbells' rings", &[("err", e.to_string())]);
                return;
            }
        };
        for d in bells {
            if !d.broken.is_empty() || d.last_ring_at <= since {
                continue;
            }
            if self.covered(&d).values().sum::<usize>() == 0 {
                continue;
            }
            let key = bell_key(&d.owner_id, &d.inbox, &d.name);
            {
                let mut r = self.bells.rings.lock().unwrap();
                let (next, state) = &mut *r;
                state.entry(key.clone()).or_insert_with(|| {
                    *next += 1;
                    RingState { id: *next, last: d.last_ring_at, pending: false, again: 0 }
                });
            }
            if now - d.last_ring_at < MINUTE {
                self.ring_soon(key, false);
            }
        }
    }

    /// Tests: a doorbell's ringing, as if it last rang at last.
    #[cfg(test)]
    pub(crate) fn rang_at(&self, owner_id: &str, inbox: &str, name: &str, last: i64) -> String {
        let key = bell_key(owner_id, inbox, name);
        let mut r = self.bells.rings.lock().unwrap();
        let (next, state) = &mut *r;
        *next += 1;
        state.insert(key.clone(), RingState { id: *next, last, pending: false, again: 0 });
        key
    }

    /// Tests: whether a doorbell's ringing is known (`rings.state[key]`).
    #[cfg(test)]
    pub(crate) fn ringing(&self, owner_id: &str, inbox: &str, name: &str) -> bool {
        self.bells.rings.lock().unwrap().1.contains_key(&bell_key(owner_id, inbox, name))
    }

    /// Tests: `ringSoon` and `quiet`, by key.
    #[cfg(test)]
    pub(crate) fn ring_soon_for(self: &Arc<Self>, key: &str) {
        self.ring_soon(key.into(), true)
    }
    #[cfg(test)]
    pub(crate) fn quiet_for(&self, key: &str) {
        self.quiet(key)
    }

    /// Tests: a doorbell's secret, sealed as the store keeps it.
    #[cfg(test)]
    pub(crate) fn seal_doorbell_secret(&self, d: &Doorbell, secret: &[u8]) -> Vec<u8> {
        self.vault.seal(secret, &doorbell_aad(d, "secret")).unwrap()
    }

    /// `quiet`: forgets a doorbell's ringing.
    fn quiet(&self, key: &str) {
        self.bells.rings.lock().unwrap().1.remove(key);
    }

    /// `doorbellFor`: the doorbell a message to name rings, the name's own,
    /// else its agent's.
    fn doorbell_for(&self, owner_id: &str, inbox: &str, name: &str) -> Result<Option<Doorbell>, CallError> {
        let d = self.get_bell(owner_id, inbox, name)?;
        if d.is_some() || name.is_empty() {
            return Ok(d);
        }
        self.get_bell(owner_id, inbox, "")
    }

    /// `covered`: by name, the messages waiting for a doorbell.
    fn covered(&self, d: &Doorbell) -> HashMap<String, usize> {
        let mut by_name = self.relay.rings_waiting(&d.owner_id, &d.inbox);
        if !d.name.is_empty() {
            let n = by_name.get(&d.name).copied().unwrap_or(0);
            return HashMap::from([(d.name.clone(), n)]);
        }
        for b in self.db.list_doorbells(&d.owner_id, &d.inbox).unwrap_or_default() {
            if !b.name.is_empty() {
                by_name.remove(&b.name);
            }
        }
        by_name
    }

    /// `tried`: the messages a try told of count as rung just now.
    pub(crate) fn tried(&self, d: &Doorbell) {
        if self.covered(d).values().sum::<usize>() == 0 {
            return;
        }
        let now = self.now();
        let key = bell_key(&d.owner_id, &d.inbox, &d.name);
        let mut r = self.bells.rings.lock().unwrap();
        let (next, state) = &mut *r;
        match state.get_mut(&key) {
            None => {
                *next += 1;
                state.insert(key, RingState { id: *next, last: now, pending: false, again: 0 });
            }
            Some(st) if !st.pending => {
                st.last = now;
                st.again = 0;
            }
            Some(_) => {}
        }
    }

    /// `ring`: rings the doorbell of a name if messages wait for it.
    async fn ring(self: &Arc<Self>, key: &str) {
        let mut parts = key.splitn(3, '\x00');
        let (owner_id, inbox, name) =
            (parts.next().unwrap_or(""), parts.next().unwrap_or(""), parts.next().unwrap_or(""));
        let d = match self.doorbell_for(owner_id, inbox, name) {
            Ok(Some(d)) if d.broken.is_empty() => d,
            Ok(_) => {
                self.quiet(key); // gone or stopped: nothing to ring again
                return;
            }
            Err(_) => return,
        };
        let covered = self.covered(&d);
        let (mut waiting, mut single, mut distinct) = (0, String::new(), 0);
        for (n, cnt) in &covered {
            if *cnt == 0 {
                continue;
            }
            waiting += cnt;
            distinct += 1;
            if distinct == 1 {
                single = n.clone();
            }
        }
        if waiting == 0 {
            self.quiet(key);
            return;
        }
        let mut as_name = d.name.clone();
        if as_name.is_empty()
            && distinct == 1
            && !single.is_empty()
            && let Ok(n) = aide_identity::normalize_name(&single)
        {
            as_name = n;
        }
        let body = ring_body("aide.message", &as_name, waiting, &ring_text(&as_name));
        let res = tokio::time::timeout(Duration::from_secs(30), self.deliver(&d, body, 3)).await;
        let (status, err) = match res {
            Ok(r) => r,
            Err(_) => (0, Some(FetchError { kind: Kind::Timeout, msg: "context deadline exceeded".into() })),
        };
        self.rang(d, &as_name, status, err.as_ref());
    }

    /// `deliver`: posts body to a doorbell's webhook, trying again on 429,
    /// 5xx and network failures; the last answer.
    async fn deliver(&self, d: &Doorbell, body: Vec<u8>, attempts: u32) -> (i64, Option<FetchError>) {
        let plain = |e: String| (0, Some(FetchError { kind: Kind::Other, msg: e }));
        let secret = match self.vault.open(&d.sealed_secret, &doorbell_aad(d, "secret")) {
            Ok(s) => s,
            Err(e) => return plain(e.to_string()),
        };
        let auth = match &d.sealed_auth {
            None => None,
            Some(a) => match self.vault.open(a, &doorbell_aad(d, "auth")) {
                Ok(a) => Some(a),
                Err(e) => return plain(e.to_string()),
            },
        };
        let mut last = (0, None);
        for attempt in 0..attempts {
            last = self.post(&d.url, &body, &secret, auth.as_deref()).await;
            if last.1.is_none() && (last.0 < 300 || stops(last.0)) {
                return last;
            }
            if attempt + 1 < attempts {
                tokio::time::sleep(Duration::from_secs(2 * (attempt as u64 + 1))).await;
            }
        }
        last
    }

    /// `post`: one ring, signed as Standard Webhooks.
    async fn post(&self, target: &str, body: &[u8], secret: &[u8], auth: Option<&[u8]>) -> (i64, Option<FetchError>) {
        let msg_id = format!("ring_{}", ulid_lower());
        let t = (self.now().div_euclid(1000)).to_string();
        let mut mac = Hmac::<Sha256>::new_from_slice(secret).expect("any key");
        mac.update(format!("{msg_id}.{t}.").as_bytes());
        mac.update(body);
        let sig = base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes());
        let mut h = HeaderMap::new();
        h.insert(http::header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
        let set = |h: &mut HeaderMap, k: &'static str, v: &[u8]| {
            if let Ok(v) = HeaderValue::from_bytes(v) {
                h.insert(k, v);
            }
        };
        set(&mut h, "webhook-id", msg_id.as_bytes());
        set(&mut h, "webhook-timestamp", t.as_bytes());
        set(&mut h, "webhook-signature", format!("v1,{sig}").as_bytes());
        if let Some(a) = auth {
            set(&mut h, "authorization", a);
        }
        match fetch::fetch(Method::POST, target, h, Bytes::copy_from_slice(body), self.webhooks, 0).await {
            Ok(r) => (r.status.as_u16() as i64, None),
            // The tests' client takes a redirect as the answer
            // (http.ErrUseLastResponse).
            Err(FetchError { kind: Kind::Redirect(st), .. }) if self.local_webhooks() => (st as i64, None),
            Err(e) => (0, Some(e)),
        }
    }

    /// `rang`: records a ring's answer, for name: a 4xx other than 429
    /// stops the doorbell.
    pub(crate) fn rang(&self, mut d: Doorbell, name: &str, status: i64, err: Option<&FetchError>) {
        let prev_updated = d.updated_at;
        let now = self.now();
        (d.last_ring_at, d.last_status, d.updated_at) = (now, status, now);
        let (step, _, why) = ring_failure(&d.url, status, err);
        let mut stopped = false;
        if err.is_none() && stops(status) {
            (d.broken, d.failing, d.fail_step, d.failures) = (why, String::new(), step, 0);
            stopped = true;
            self.info(
                "mcp: a doorbell stopped",
                &[
                    ("owner", d.owner_id.clone()),
                    ("inbox", d.inbox.clone()),
                    ("name", d.name.clone()),
                    ("status", status.to_string()),
                ],
            );
        } else if !step.is_empty() {
            // It still rings, but its owner sees that it isn't getting
            // through (工单 #229): never broken in silence.
            (d.failing, d.fail_step, d.failures) = (why, step, d.failures + 1);
            let e = err.map(|e| e.msg.clone()).unwrap_or_else(|| "<nil>".into());
            self.warn(
                "mcp: a doorbell's webhook did not answer",
                &[
                    ("owner", d.owner_id.clone()),
                    ("inbox", d.inbox.clone()),
                    ("name", d.name.clone()),
                    ("status", status.to_string()),
                    ("err", e),
                ],
            );
        } else {
            (d.failing, d.fail_step, d.failures) = (String::new(), String::new(), 0);
        }
        let _ = self.db.update_doorbell_health(&d, prev_updated);
        if !self.still_ringing(&d, now) {
            // The answer is an earlier webhook's (工单 #239 G-L02).
            return;
        }
        self.add_ring(&d, false, name, if err.is_some() { 0 } else { status });
        if stopped {
            self.quiet(&bell_key(&d.owner_id, &d.inbox, &d.name));
        }
    }

    /// `stillRinging`: d, which rang and was updated at now, is still the
    /// doorbell.
    fn still_ringing(&self, d: &Doorbell, now: i64) -> bool {
        matches!(self.db.get_doorbell(&d.owner_id, &d.inbox, &d.name), Ok(Some(cur)) if cur.url == d.url && cur.updated_at == now)
    }

    fn add_ring(&self, d: &Doorbell, check: bool, name: &str, status: i64) {
        let r = WakeRing { at: self.now(), check, as_name: name.into(), status };
        if let Err(e) = self.db.add_ring(d, &r) {
            self.warn("mcp: a ring was not recorded", &[("err", e.to_string())]);
        }
    }

    /// `check`: rings a doorbell once, from the relay, as every ring goes.
    async fn check(&self, d: &Doorbell) -> pb::WakeCheck {
        let body = ring_body("aide.check", &d.name, 0, &try_text(&d.name));
        let (status, err) = self.deliver(d, body, 1).await;
        let status = if err.is_some() { 0 } else { status };
        let (step, at, why) = ring_failure(&d.url, status, err.as_ref());
        pb::WakeCheck {
            ok: step.is_empty(),
            status: status as i32,
            reason: why,
            step,
            target: at,
            ..Default::default()
        }
    }

    // -----------------------------------------------------------------------
    // The relay's doorbell calls (relay.Doorbells).

    /// `Woken`: by agent, the names with a doorbell ("" for the agent).
    pub fn woken(&self, owner_id: &str) -> Result<HashMap<String, Vec<String>>, CallError> {
        let mut out: HashMap<String, Vec<String>> = HashMap::new();
        for d in self.db.list_doorbells(owner_id, "").map_err(CallError::plain)? {
            out.entry(d.inbox).or_default().push(d.name);
        }
        Ok(out)
    }

    /// `WakeLink`: a one-time link for the owner to set the doorbell of an
    /// agent's name up (工单 #228).
    pub fn wake_link(
        &self,
        owner_id: &str,
        inbox: &str,
        name: &str,
        webhook: &str,
        authorization: &str,
        signing_secret: &str,
    ) -> Result<pb::WakeLinkResponse, CallError> {
        let name = wake_name_call(name)?;
        let now = self.now();
        if let Ok(existing) = self.db.list_wake_links(owner_id, now) {
            let mut other = 0;
            for old in existing {
                if old.inbox == inbox && old.name == name {
                    let _ = self.db.delete_wake_link(&old.code_hash, crate::gateway::wall_ms());
                } else {
                    other += 1;
                }
            }
            if other >= MAX_LIVE_WAKE_LINKS {
                return Err(CallError::new(
                    CallCode::ResourceExhausted,
                    "too many pending wake requests; wait for the owner to handle or let older ones expire",
                ));
            }
        }
        let (webhook, auth) = (webhook.trim().to_string(), authorization_value(authorization));
        let mut problems = wake_problems(&webhook, &auth, self.local_webhooks());
        let code = base32_lower(&random_bytes(15));
        let expires = now + WAKE_LINK_TTL_MS;
        let mut l = WakeLink {
            code_hash: hash_code(&code),
            owner_id: owner_id.into(),
            inbox: inbox.into(),
            name: name.clone(),
            expires_at: expires,
            url: webhook,
            ..Default::default()
        };
        if !auth.is_empty() && !problems.iter().any(|p| p.field == "authorization") {
            l.sealed_auth = Some(self.vault.seal(auth.as_bytes(), &link_aad(&l.code_hash)).map_err(CallError::plain)?);
            l.auth_hint = auth_hint(&auth);
        }
        let s = signing_secret.trim();
        if !s.is_empty() {
            match parse_signing_secret(s) {
                Err(e) => problems.push(problem("signing_secret", "invalid", e)),
                Ok(secret) => {
                    l.sealed_secret =
                        Some(self.vault.seal(&secret, &link_secret_aad(&l.code_hash)).map_err(CallError::plain)?)
                }
            }
        }
        l.problems = problems.clone();
        self.db.put_wake_link(&l).map_err(CallError::plain)?;
        // Without a console page, the link opens the Aide app; the relay's
        // page opens it from a chat (工单 #228).
        let (mut link, mut page) = (format!("aide://wake?code={code}"), String::new());
        if !self.wake_page.is_empty() {
            link = format!("{}{code}", self.wake_page);
        } else if self.issuer_str.starts_with("https://") || self.local_webhooks() {
            page = format!("{}/wake/{code}", self.issuer_str.trim_end_matches('/'));
        }
        Ok(pb::WakeLinkResponse {
            link,
            expires_at: MessageField::some(stamp(expires)),
            problems: problems.iter().map(pb_problem).collect(),
            page,
            ..Default::default()
        })
    }

    /// `openLink`: a live wake link of the owner's, by its code or its
    /// request id.
    fn open_link(&self, owner_id: &str, code: &str, request_id: &str) -> Result<WakeLink, CallError> {
        let h = if code.is_empty() { request_id.to_string() } else { hash_code(code) };
        match self.db.get_wake_link(&h).map_err(CallError::plain)? {
            Some(l) if l.owner_id == owner_id && self.now() <= l.expires_at => Ok(l),
            _ => Err(CallError::new(
                CallCode::NotFound,
                "this wake link is used, expired or not yours: ask the agent for a new one",
            )),
        }
    }

    /// `OpenWakeLink`.
    pub fn open_wake_link(
        &self,
        owner_id: &str,
        code: &str,
        request_id: &str,
    ) -> Result<pb::OpenWakeLinkResponse, CallError> {
        let l = self.open_link(owner_id, code, request_id)?;
        let r = self.wake_request_proto(&l);
        Ok(pb::OpenWakeLinkResponse {
            client_id: l.inbox.clone(),
            name: l.name.clone(),
            expires_at: MessageField::some(stamp(l.expires_at)),
            url: r.url,
            authorization_hint: r.authorization_hint,
            problems: r.problems,
            request_id: r.request_id,
            signing_secret_hint: r.signing_secret_hint,
            ..Default::default()
        })
    }

    /// `wakeProto`.
    fn wake_proto(&self, d: &Doorbell) -> pb::Wake {
        let waiting: usize = self.covered(d).values().sum();
        let mut w = pb::Wake {
            client_id: d.inbox.clone(),
            name: d.name.clone(),
            url: d.url.clone(),
            state: "on".into(),
            reason: d.broken.clone(),
            last_status: d.last_status as i32,
            waiting: waiting as u32,
            step: d.fail_step.clone(),
            failures: d.failures as u32,
            ..Default::default()
        };
        if !d.broken.is_empty() {
            w.state = "broken".into();
        } else if d.failures > 0 {
            w.state = "failing".into();
            w.reason = d.failing.clone();
        }
        if d.last_ring_at != 0 {
            w.last_ring_at = MessageField::some(stamp(d.last_ring_at));
        }
        for r in self.db.list_rings(&d.owner_id, &d.inbox, &d.name).unwrap_or_default() {
            w.recent.push(pb::WakeRing {
                at: MessageField::some(stamp(r.at)),
                check: r.check,
                r#as: r.as_name,
                status: r.status as i32,
                ..Default::default()
            });
        }
        w
    }

    /// `ListWakes`.
    pub fn list_wakes(&self, owner_id: &str, inbox: &str) -> Result<Vec<pb::Wake>, CallError> {
        let bells = self.db.list_doorbells(owner_id, inbox).map_err(CallError::plain)?;
        Ok(bells.iter().map(|d| self.wake_proto(d)).collect())
    }

    /// `SetWake`: sets a doorbell up, after a check ring.
    pub async fn set_wake(
        self: &Arc<Self>,
        owner_id: &str,
        req: &pb::SetWakeRequest,
    ) -> Result<pb::SetWakeResponse, CallError> {
        let (mut inbox, mut name) = (req.client_id.clone(), req.name.clone());
        let (mut webhook, mut auth) = (req.url.trim().to_string(), authorization_value(&req.authorization));
        let mut link = None;
        let mut edited_url = false;
        let mut _busy = None;
        if !req.code.is_empty() || !req.request_id.is_empty() {
            let h = if req.code.is_empty() { req.request_id.clone() } else { hash_code(&req.code) };
            if !self.bells.wake_busy.lock().unwrap().insert(h.clone()) {
                return Err(CallError::new(CallCode::FailedPrecondition, "this wake link is already being checked"));
            }
            _busy = Some(Busy(self.clone(), h));
            let l = self.open_link(owner_id, &req.code, &req.request_id)?;
            (inbox, name) = (l.inbox.clone(), l.name.clone());
            // What the agent gave, unless the owner gave another URL; then
            // the agent's key and secret go nowhere else (工单 #228).
            if webhook.is_empty() {
                webhook = l.url.clone();
            } else if webhook != l.url {
                edited_url = true;
            }
            if !edited_url
                && auth.is_empty()
                && let Some(a) = &l.sealed_auth
            {
                let b = self.vault.open(a, &link_aad(&l.code_hash)).map_err(CallError::plain)?;
                auth = String::from_utf8_lossy(&b).into_owned();
            }
            link = Some(l);
        }
        let name = wake_name_call(&name)?;
        if !self.relay.is_agent(owner_id, &inbox) {
            return Err(CallError::new(CallCode::NotFound, format!("no agent {inbox} of this owner")));
        }
        if webhook.is_empty() {
            return Err(CallError::new(
                CallCode::InvalidArgument,
                "no webhook URL: give the one the agent's endpoint takes",
            ));
        }
        if let Some(p) = wake_problems(&webhook, &auth, self.local_webhooks()).first() {
            return Err(CallError::new(CallCode::InvalidArgument, p.message.clone()));
        }
        let mut d = Doorbell {
            owner_id: owner_id.into(),
            inbox: inbox.clone(),
            name: name.clone(),
            url: webhook,
            updated_at: self.now(),
            ..Default::default()
        };
        // The secret rings are signed with: the one the endpoint checks,
        // else a new one, shown once (工单 #231).
        let mut made = false;
        let secret = if !req.signing_secret.trim().is_empty() {
            parse_signing_secret(&req.signing_secret).map_err(|e| CallError::new(CallCode::InvalidArgument, e))?
        } else if let Some(l) = link.as_ref().filter(|_| !edited_url)
            && let Some(s) = &l.sealed_secret
        {
            self.vault.open(s, &link_secret_aad(&l.code_hash)).map_err(CallError::plain)?
        } else {
            made = true;
            random_bytes(24)
        };
        d.sealed_secret = self.vault.seal(&secret, &doorbell_aad(&d, "secret")).map_err(CallError::plain)?;
        if !auth.is_empty() {
            d.sealed_auth =
                Some(self.vault.seal(auth.as_bytes(), &doorbell_aad(&d, "auth")).map_err(CallError::plain)?);
        }
        let check = self.check(&d).await;
        if !check.ok && !req.keep {
            return Ok(pb::SetWakeResponse { check: MessageField::some(check), ..Default::default() });
        }
        (d.last_ring_at, d.last_status) = (self.now(), check.status as i64);
        if !check.ok {
            if check.step == "http" && stops(check.status as i64) {
                (d.broken, d.fail_step) = (check.reason.clone(), check.step.clone());
            } else {
                (d.failing, d.fail_step, d.failures) = (check.reason.clone(), check.step.clone(), 1);
            }
        }
        self.db.put_doorbell(&d).map_err(CallError::plain)?;
        self.add_ring(&d, true, &name, check.status as i64);
        let wall = crate::gateway::wall_ms();
        if let Some(l) = &link {
            let _ = self.db.delete_wake_link(&l.code_hash, wall);
        }
        // Any wake request for this doorbell goes too.
        if let Ok(links) = self.db.list_wake_links(owner_id, 0) {
            for l in links {
                if l.inbox == inbox && l.name == name {
                    let _ = self.db.delete_wake_link(&l.code_hash, wall);
                }
            }
        }
        if check.ok {
            self.tried(&d);
        }
        let shown = if made {
            format!("whsec_{}", base64::engine::general_purpose::STANDARD.encode(&secret))
        } else {
            String::new()
        };
        Ok(pb::SetWakeResponse {
            wake: MessageField::some(self.wake_proto(&d)),
            check: MessageField::some(check),
            signing_secret: shown,
            ..Default::default()
        })
    }

    /// `CheckWake`: rings a doorbell once, for the owner.
    pub async fn check_wake(
        self: &Arc<Self>,
        owner_id: &str,
        inbox: &str,
        name: &str,
    ) -> Result<pb::CheckWakeResponse, CallError> {
        let name = wake_name_call(name)?;
        let Some(mut d) = self.get_bell(owner_id, inbox, &name)? else {
            return Err(CallError::new(CallCode::NotFound, "no such doorbell"));
        };
        let prev_updated = d.updated_at;
        let check = self.check(&d).await;
        let now = self.now();
        (d.last_ring_at, d.last_status, d.updated_at) = (now, check.status as i64, now);
        if check.ok {
            (d.broken, d.failing, d.fail_step, d.failures) = (String::new(), String::new(), String::new(), 0);
        } else if check.step == "http" && stops(check.status as i64) {
            (d.broken, d.failing, d.fail_step, d.failures) =
                (check.reason.clone(), String::new(), check.step.clone(), 0);
        } else {
            (d.broken, d.failing, d.fail_step) = (String::new(), check.reason.clone(), check.step.clone());
            d.failures += 1;
        }
        self.db.update_doorbell_health(&d, prev_updated).map_err(CallError::plain)?;
        // Set again, or cleared, while it was checked: the check is an
        // earlier webhook's, listed nowhere (工单 #239).
        if self.still_ringing(&d, now) {
            self.add_ring(&d, true, &name, check.status as i64);
            if check.ok {
                self.tried(&d);
            }
        }
        Ok(pb::CheckWakeResponse {
            wake: MessageField::some(self.wake_proto(&d)),
            check: MessageField::some(check),
            ..Default::default()
        })
    }

    /// `ClearWake`.
    pub fn clear_wake(&self, owner_id: &str, inbox: &str, name: &str) -> Result<(), CallError> {
        let name = wake_name_call(name)?;
        self.quiet(&bell_key(owner_id, inbox, &name));
        self.db.delete_doorbell(owner_id, inbox, &name).map_err(CallError::plain)
    }

    /// `forgetDoorbells`: the doorbells of an agent that ended.
    pub(crate) fn forget_doorbells(&self, owner_id: &str, inbox: &str) {
        let Ok(bells) = self.db.list_doorbells(owner_id, inbox) else { return };
        for d in bells {
            let _ = self.clear_wake(owner_id, inbox, &d.name);
        }
    }

    /// `wakeRequestProto`: a live wake link as its owner's apps list it.
    fn wake_request_proto(&self, l: &WakeLink) -> pb::WakeRequest {
        let mut problems = wake_problems(&l.url, "", self.local_webhooks());
        problems.extend(l.problems.iter().filter(|p| p.field != "url").cloned());
        let mut r = pb::WakeRequest {
            request_id: l.code_hash.clone(),
            client_id: l.inbox.clone(),
            name: l.name.clone(),
            url: l.url.clone(),
            authorization_hint: l.auth_hint.clone(),
            problems: problems.iter().map(pb_problem).collect(),
            requested_at: MessageField::some(stamp(l.expires_at - WAKE_LINK_TTL_MS)),
            expires_at: MessageField::some(stamp(l.expires_at)),
            ..Default::default()
        };
        if let Some(s) = &l.sealed_secret
            && let Ok(secret) = self.vault.open(s, &link_secret_aad(&l.code_hash))
        {
            r.signing_secret_hint = format!("sha256 {}", hex(&Sha256::digest(&secret)[..4]));
        }
        r
    }

    /// `ListWakeRequests`: the doorbells the owner's agents asked for and
    /// the owner hasn't set up yet, oldest first.
    pub fn list_wake_requests(&self, owner_id: &str) -> Result<Vec<pb::WakeRequest>, CallError> {
        let links = self.db.list_wake_links(owner_id, self.now()).map_err(CallError::plain)?;
        Ok(links
            .iter()
            .filter(|l| self.relay.is_agent(owner_id, &l.inbox))
            .map(|l| self.wake_request_proto(l))
            .collect())
    }

    // -----------------------------------------------------------------------
    // The message_wake tool and aide_status.

    /// `wakeTool`: message_wake.
    pub(crate) async fn wake_tool(self: &Arc<Self>, c: &Connection, args: Option<&[u8]>) -> CallResult {
        if c.state != STATE_ACTIVE {
            return CallResult::doc(failure(3, "revoked", &crate::connections::status_next(c), "", false));
        }
        let why = self.limits.check(&c.id, false, self.now());
        if !why.is_empty() {
            return CallResult::doc(failure(7, "rate_limit", why, "wait a little, then try again", true));
        }
        let Some(f) = string_fields(args, &["as", "url", "authorization", "signing_secret"]) else {
            return CallResult::doc(failure(2, "usage", "the arguments are not a JSON object", "", false));
        };
        let name = match wake_name(&f[0]) {
            Ok(n) => n,
            Err(e) => return CallResult::doc(failure(2, "usage", &e, "", false)),
        };
        let res = match self.wake_link(&c.owner_id, &agent_id(c), &name, &f[1], &f[2], &f[3]) {
            Ok(r) => r,
            Err(e) => return CallResult::doc(failure(1, "internal", &e.go_error(), "", true)),
        };
        let expires = res.expires_at.as_option().map(|t| t.seconds * 1000).unwrap_or(0);
        let mut wake = val_obj! {"link" => res.link.clone(), "expires_at" => crate::uploads::rfc3339(expires)};
        let Val::Obj(w) = &mut wake else { unreachable!() };
        if !res.page.is_empty() {
            w.insert("page".into(), Val::Str(res.page.clone()));
        }
        if !res.problems.is_empty() {
            w.insert("problems".into(), Val::Arr(res.problems.iter().map(|p| Val::Str(p.message.clone())).collect()));
        }
        let shown = if res.page.is_empty() { &res.link } else { &res.page };
        let mut out = val_obj! {"ok" => true, "exit_code" => 0, "error" => Val::Null, "wake" => wake,
        "tell_owner" => wake_tell(shown, !f[1].trim().is_empty())};
        if !name.is_empty() {
            let Val::Obj(o) = &mut out else { unreachable!() };
            o.insert("as".into(), Val::Str(name));
        }
        CallResult::doc(out.indented())
    }

    /// `doorbellStatus`: where the connection's doorbell (for a name, if
    /// any) stands.
    pub(crate) fn doorbell_status(&self, c: &Connection, name: &str) -> Val {
        let client = agent_id(c);
        let mut out = val_obj! {"doorbell" => "none"};
        let Val::Obj(o) = &mut out else { unreachable!() };
        if name.is_empty() {
            o.insert("waiting".into(), Val::Num(self.relay.inbox_waiting(&c.owner_id, &client) as f64));
        }
        let Ok(Some(d)) = self.db.get_doorbell(&c.owner_id, &client, name) else { return out };
        let (state, reason) = if !d.broken.is_empty() {
            ("broken", Some(d.broken.clone()))
        } else if d.failures > 0 {
            ("failing", Some(d.failing.clone()))
        } else {
            ("on", None)
        };
        o.insert("doorbell".into(), Val::Str(state.into()));
        if let Some(r) = reason {
            o.insert("reason".into(), Val::Str(r));
        }
        out
    }
}

/// A wake link being checked (`claimWakeLink`): let go when dropped.
struct Busy(Arc<Gateway>, String);

impl Drop for Busy {
    fn drop(&mut self) {
        self.0.bells.wake_busy.lock().unwrap().remove(&self.1);
    }
}

/// The string fields of a tool's arguments, as encoding/json unmarshals
/// them into a struct of strings: keys matched without case, the last
/// given winning, null leaving a field be; none when the arguments are not
/// an object or a field is not a string.
fn string_fields(args: Option<&[u8]>, names: &[&str]) -> Option<Vec<String>> {
    let mut out = vec![String::new(); names.len()];
    let Some(a) = args.filter(|a| !a.is_empty()) else { return Some(out) };
    match Val::parse(a)? {
        Val::Null => Some(out),
        Val::Obj(_) => {
            for (k, v) in crate::goval::object_members(a)? {
                let Some(i) = names.iter().position(|n| n.eq_ignore_ascii_case(&k)) else { continue };
                match v {
                    Val::Str(s) => out[i] = s,
                    Val::Null => {}
                    _ => return None,
                }
            }
            Some(out)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts_as_go() {
        assert_eq!(base32_lower(&[0xff; 15]).len(), 24);
        assert_eq!(base32_lower(b"foobar"), "mzxw6ytboi");
        assert!(wake_code(&base32_lower(&random_bytes(15))));
        assert_eq!(authorization_value("Authorization: Bearer Bearer abc"), "Bearer abc");
        assert_eq!(authorization_value("  bearer x "), "bearer x");
        assert_eq!(
            String::from_utf8(ring_body("aide.message", "a-b", 2, &ring_text("a-b"))).unwrap(),
            r#"{"type":"aide.message","as":"a-b","waiting":2,"text":"Messages are waiting for a-b in Aide: call message_list with as \"a-b\" (or run: aide message list --as a-b), handle them, then acknowledge each."}"#
        );
        assert!(parse_signing_secret("whsec_AAAAAAAAAAAAAAAAAAAAAA==").is_ok());
        assert!(parse_signing_secret("whsec_AAAA").is_err());
        let p = wake_problems("http://10.0.0.1/x", "a\nb", false);
        assert_eq!(p.iter().map(|p| p.code.as_str()).collect::<Vec<_>>(), ["not_https", "invalid"]);
        let p = wake_problems("https://10.0.0.1/x", "", false);
        assert_eq!(p[0].code, "private_address");
        assert!(wake_problems("https://100.100.1.1/x", "", false).is_empty());
        assert_eq!(wake_problems("https://u:p@x.example/", "", false)[0].code, "credentials_in_url");
        assert_eq!(wake_problems("nope", "", false)[0].code, "invalid");
    }
}
