//! Claude plan usage (docs/claude-usage.md). aided reads the
//! account's OAuth token on the machine ([`super::tokencache`]), asks
//! Anthropic's usage endpoint how full each rate-limit window is, and, when
//! auto-renew is on, refreshes the token in place before it expires. The
//! scheduler paces work by the result; the token itself never leaves the
//! machine.

use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, SystemTime};

use regex::Regex;
use serde::{Serialize, Serializer};
use serde_json::{Map, Value};

use super::Log;
use super::oscrypt::KeyFn;
use super::tokencache::{OauthToken, find_token};

/// Default endpoints (undocumented and liable to change; overridable for
/// tests and in case they move).
const DEFAULT_USAGE_URL: &str = "https://api.anthropic.com/api/oauth/usage";
const DEFAULT_TOKEN_URL: &str = "https://console.anthropic.com/v1/oauth/token";
pub(super) const OAUTH_BETA_HEADER: &str = "oauth-2025-04-20";

/// `renewLeeway`: a token is refreshed this long before it would expire.
const RENEW_LEEWAY: Duration = Duration::from_secs(10 * 60);

/// `Window`: one rate-limit window's reading: the same as an agent's check
/// says it ([`crate::UsageWindow`], 工单 #143), so both are one reading.
pub type Window = crate::UsageWindow;

/// `Usage`: a reading of the account's plan usage. Marshalled as Go's
/// struct without tags is (its field names, the zero time for none).
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct Usage {
    #[serde(serialize_with = "nil_slice")]
    pub windows: Vec<Window>,
    #[serde(serialize_with = "go_time")]
    pub fetched_at: Option<SystemTime>,
    /// Empty on success, else why there is no reading: "signed_out",
    /// "no_token", "api_error", "parse_error", "unsupported" (and the
    /// sources' own: [`super::CACHE_NONE`], [`super::CLI_FAILED`], …).
    /// parse_error: the endpoint answered, but not with a JSON object.
    pub unavailable: String,
    /// The last auto-renew outcome: "", "renewed", "renew_failed".
    pub renew: String,
    /// The one-line diagnosis behind api_error / parse_error (and a failed
    /// renew): the HTTP status and a summary of the answer, or the
    /// transport error with its host. Never a token, header or URL path.
    pub detail: String,
    /// Where a reading came from: "claude_code_cache" ([`super::CacheUsage`],
    /// 工单 #104), "claude_code" ([`super::CliUsage`]), "claude_code_check"
    /// (asked at Claude Code's check, get_usage, 工单 #143) or "api"
    /// ([`UsageReader`]); set by whoever chose between them.
    pub source: String,
    /// The plan, when the source says it ("max"; get_usage does).
    pub plan: String,
}

fn nil_slice<S: Serializer>(v: &[Window], s: S) -> Result<S::Ok, S::Error> {
    if v.is_empty() { s.serialize_none() } else { s.collect_seq(v) }
}

fn go_time<S: Serializer>(t: &Option<SystemTime>, s: S) -> Result<S::Ok, S::Error> {
    match t.and_then(|t| jiff::Timestamp::try_from(t).ok()) {
        None => s.serialize_str("0001-01-01T00:00:00Z"),
        Some(t) => s.serialize_str(&t.to_string()),
    }
}

/// `UsageReader`: reads plan usage. The default works (real endpoints,
/// real token sources, no auto-renew); set the fields to override a seam.
#[derive(Default)]
pub struct UsageReader {
    /// Refreshes an expiring token and writes it back.
    pub auto_renew: bool,
    /// How long each request may take (None: 15 s, Go's client timeout).
    pub timeout: Option<Duration>,
    /// Override the endpoints ("": the defaults).
    pub usage_url: String,
    pub token_url: String,
    /// Overrides the clock (None: now).
    pub now: Option<Arc<dyn Fn() -> SystemTime + Send + Sync>>,
    /// Override discovery ("": from the OS).
    pub home: String,
    pub app_data: String,
    pub local_app_data: String,
    /// Where renew outcomes go (never a token); None: stderr.
    pub log: Option<Log>,
    /// Overrides the OSCrypt key lookup (None: the real one); tests supply
    /// a known key.
    pub(super) key_fn: Option<KeyFn>,
    /// A renewed token its source did not take (with_unsaved).
    unsaved: Mutex<Option<UnsavedToken>>,
}

/// `unsavedToken`: a renewed token whose write-back failed, and the
/// refresh token spent on it, which its source still holds.
struct UnsavedToken {
    tok: OauthToken,
    spent: String,
}

/// What a request to an endpoint gave.
struct Answer {
    status: u16,
    content_type: String,
    body: Vec<u8>,
}

impl UsageReader {
    fn now(&self) -> SystemTime {
        self.now.as_ref().map_or_else(SystemTime::now, |f| f())
    }

    fn warn(&self, msg: &str, attr: &str, v: &str) {
        let log = self.log.clone().unwrap_or_else(super::stderr_log);
        log("WARN", msg, &[(attr, v.to_string())]);
    }

    fn home(&self) -> String {
        if !self.home.is_empty() { self.home.clone() } else { super::UserDirs::from_env().home }
    }

    fn app_data(&self) -> String {
        if !self.app_data.is_empty() { self.app_data.clone() } else { std::env::var("APPDATA").unwrap_or_default() }
    }

    fn local_app_data(&self) -> String {
        if !self.local_app_data.is_empty() {
            self.local_app_data.clone()
        } else {
            std::env::var("LOCALAPPDATA").unwrap_or_default()
        }
    }

    /// `Read`: one fetch. It never waits on more than the requests'
    /// timeout and never returns a token in any field.
    pub async fn read(&self) -> Usage {
        let now = self.now();
        let (tok, reason) = find_token(&self.home(), &self.app_data(), &self.local_app_data(), self.key_fn.clone());
        if !reason.is_empty() {
            return Usage { unavailable: reason, fetched_at: Some(now), ..Default::default() };
        }
        let mut tok = self.with_unsaved(tok);
        let (mut renew, mut renew_detail) = (String::new(), String::new());
        if self.auto_renew && self.needs_renew(&tok) {
            match self.renew(&tok).await {
                (new_tok, Some(e)) if !new_tok.access.is_empty() => {
                    // Renewed, but its source did not take it: kept
                    // (with_unsaved).
                    (tok, renew, renew_detail) = (new_tok, "renewed".into(), format!("renew: {e}"));
                    self.warn(
                        "Claude usage: renewed the access token but could not save it; it is kept, and saved at a later reading",
                        "err",
                        &e,
                    );
                }
                (_, Some(e)) => {
                    (renew, renew_detail) = ("renew_failed".into(), format!("renew: {e}"));
                    self.warn(
                        "Claude usage: could not renew the access token; the owner may need to sign in to Claude Desktop again",
                        "err",
                        &e,
                    );
                    if tok.expires_at.is_some_and(|t| t <= now) {
                        // Already expired and it could not be renewed:
                        // nothing to read.
                        return Usage {
                            unavailable: "signed_out".into(),
                            fetched_at: Some(now),
                            renew,
                            detail: renew_detail,
                            ..Default::default()
                        };
                    }
                    // Not yet expired: the current token is tried anyway.
                }
                (new_tok, None) => (tok, renew) = (new_tok, "renewed".into()),
            }
        }
        match self.fetch_usage(&tok.access).await {
            Ok(windows) => Usage { windows, fetched_at: Some(now), renew, detail: renew_detail, ..Default::default() },
            Err((parse, e)) => {
                let detail = join_detail(&e, &renew_detail);
                let unavailable = if parse {
                    self.warn("Claude usage: the usage endpoint's answer could not be parsed", "detail", &detail);
                    "parse_error"
                } else {
                    self.warn("Claude usage: the usage endpoint failed", "detail", &detail);
                    "api_error"
                };
                Usage { unavailable: unavailable.into(), fetched_at: Some(now), renew, detail, ..Default::default() }
            }
        }
    }

    fn needs_renew(&self, t: &OauthToken) -> bool {
        match t.expires_at {
            Some(at) if !t.refresh.is_empty() => at <= self.now() + RENEW_LEEWAY,
            _ => false,
        }
    }

    fn usage_url(&self) -> String {
        if !self.usage_url.is_empty() {
            return self.usage_url.clone();
        }
        // A stand-in endpoint for tests and diagnosis (docs/claude-usage.md).
        match std::env::var("AIDE_CLAUDE_USAGE_URL") {
            Ok(u) if !u.is_empty() => u,
            _ => DEFAULT_USAGE_URL.into(),
        }
    }

    fn token_url(&self) -> String {
        if self.token_url.is_empty() { DEFAULT_TOKEN_URL.into() } else { self.token_url.clone() }
    }

    /// One request; the error is redacted as Go's `redactErr` has a
    /// `url.Error`: its op, the host and the cause, never the path.
    async fn request(&self, op: &str, url: &str, headers: &[(&str, &str)], body: Vec<u8>) -> Result<Answer, String> {
        let timeout = self.timeout.unwrap_or(Duration::from_secs(15));
        let method = op.to_ascii_uppercase();
        match tokio::time::timeout(timeout, crate::npm::request(&method, url, headers, body)).await {
            Err(_) => Err(redact_transport(
                op,
                url,
                "context deadline exceeded (Client.Timeout exceeded while awaiting headers)",
            )),
            Ok(Err(e)) => Err(redact_transport(op, url, &e)),
            Ok(Ok(r)) => Ok(Answer { status: r.status, content_type: r.content_type, body: r.body }),
        }
    }

    /// `fetchUsage`: the windows the endpoint says; the error is true when
    /// it answered 200 but no JSON object (`errUsageParse`).
    async fn fetch_usage(&self, access: &str) -> Result<Vec<Window>, (bool, String)> {
        let auth = format!("Bearer {access}");
        let headers =
            [("Authorization", auth.as_str()), ("anthropic-beta", OAUTH_BETA_HEADER), ("Accept", "application/json")];
        let a = self.request("Get", &self.usage_url(), &headers, Vec::new()).await.map_err(|e| (false, e))?;
        if a.status != 200 {
            return Err((false, format!("usage endpoint: HTTP {}: {}", a.status, body_summary(&a.body))));
        }
        windows_from_body(&a.body).map_err(|e| (true, format!("HTTP 200 ({}): {e}", a.content_type)))
    }

    /// `renew`: the refresh token exchanged for a new access token, written
    /// back to its source and the write confirmed. When the write fails the
    /// new token comes with the error, and is kept (with_unsaved): the
    /// token endpoint may have voided the refresh token it spent, the one
    /// the source still holds (工单 #239 P-04).
    async fn renew(&self, t: &OauthToken) -> (OauthToken, Option<String>) {
        let fail = |e: String| (OauthToken::default(), Some(e));
        let mut req = Map::new();
        req.insert("client_id".into(), Value::from(t.client_id.as_str()));
        req.insert("grant_type".into(), Value::from("refresh_token"));
        req.insert("refresh_token".into(), Value::from(t.refresh.as_str()));
        let body = serde_json::to_vec(&Value::Object(req)).unwrap_or_default();
        let headers = [("Content-Type", "application/json"), ("Accept", "application/json")];
        let a = match self.request("Post", &self.token_url(), &headers, body).await {
            Ok(a) => a,
            Err(e) => return fail(e),
        };
        if a.status != 200 {
            return fail(format!("token endpoint: HTTP {}: {}", a.status, error_summary(&a.body)));
        }
        let tr = match serde_json::from_slice::<Value>(&a.body) {
            Ok(Value::Object(m)) => m,
            _ => return fail("token endpoint: no access_token".into()),
        };
        let s = |k: &str| tr.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let access = s("access_token");
        if access.is_empty() {
            return fail("token endpoint: no access_token".into());
        }
        let mut refresh = s("refresh_token");
        if refresh.is_empty() {
            refresh = t.refresh.clone();
        }
        let mut expires_at = t.expires_at;
        if let Some(n) = tr.get("expires_in").and_then(Value::as_i64)
            && n > 0
        {
            // An absurd one, past what a time holds, is as good as 68 years.
            expires_at = Some(self.now() + Duration::from_secs(n.min(i32::MAX.into()) as u64));
        }
        let spent = t.refresh.clone();
        let mut t = t.clone();
        (t.access, t.refresh, t.expires_at) = (access, refresh, expires_at);
        if let Some(src) = &t.src
            && let Err(e) = src.write(&t.access, &t.refresh, t.expires_at)
        {
            self.keep_unsaved(t.clone(), spent);
            return (t, Some(format!("write-back: {e}")));
        }
        (t, None)
    }

    /// `keepUnsaved`: keeps t, renewed with spent, whose write-back failed.
    fn keep_unsaved(&self, t: OauthToken, mut spent: String) {
        let mut g = self.unsaved.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(u) = g.as_ref()
            && u.tok.refresh == spent
        {
            spent = u.spent.clone(); // t renewed one not saved either: the source holds the one before
        }
        *g = Some(UnsavedToken { tok: t, spent });
    }

    /// `withUnsaved`: tok, or, while tok's source still holds the refresh
    /// token spent on it, the renewed token keep_unsaved kept, its
    /// write-back tried again.
    fn with_unsaved(&self, tok: OauthToken) -> OauthToken {
        let mut g = self.unsaved.lock().unwrap_or_else(|e| e.into_inner());
        let Some(u) = g.as_ref() else { return tok };
        if tok.refresh != u.spent {
            // The source moved on (renewed elsewhere, signed in again).
            *g = None;
            return tok;
        }
        let mut held = u.tok.clone();
        held.src = tok.src.clone();
        let saved = match &held.src {
            None => true,
            Some(src) => src.write(&held.access, &held.refresh, held.expires_at).is_ok(),
        };
        if saved {
            *g = None;
        }
        held
    }
}

/// `windowJSON`: one window in the endpoint's answer.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct WindowJson {
    pub utilization: f64,
    pub resets_at: Option<SystemTime>,
}

/// `errUsageParse`: the usage endpoint answered 200, but not with a JSON
/// object; told apart from the endpoint failing (parse_error, not
/// api_error).
const ERR_USAGE_PARSE: &str = "usage endpoint: the answer is not a JSON object";

/// An RFC 3339 time as Go's time.Time reads it from JSON; None for null or
/// anything else.
pub(super) fn parse_time(v: Option<&Value>) -> Option<SystemTime> {
    v.and_then(Value::as_str).and_then(parse_rfc3339)
}

pub(super) fn parse_rfc3339(s: &str) -> Option<SystemTime> {
    s.parse::<jiff::Timestamp>().ok().map(SystemTime::from)
}

/// `windowsFromBody`: the windows read out of the endpoint's answer,
/// leniently: the endpoint adds keys over time (limits,
/// weekly_scoped_shares and member_dashboard_available came as arrays and
/// a bool, and decoding every key as a window failed the whole reading). A
/// key is a window when its value is an object with a numeric
/// utilization; any other key is skipped, and a resets_at that is missing,
/// null or not a time leaves the time unknown rather than the window out.
/// Only an answer that is no JSON object at all is an error.
pub(super) fn windows_from_body(body: &[u8]) -> Result<Vec<Window>, String> {
    match serde_json::from_slice::<Value>(body) {
        Ok(v @ Value::Object(_)) => Ok(windows_from_value(&v).unwrap_or_default()),
        _ => Err(format!("{ERR_USAGE_PARSE}: {}", body_summary(body))),
    }
}

/// windows_from_body of a value already parsed; None when it is no object.
pub(super) fn windows_from_value(v: &Value) -> Option<Vec<Window>> {
    let Value::Object(top) = v else { return None };
    let mut raw = BTreeMap::new();
    for (k, v) in top {
        let Value::Object(w) = v else { continue }; // null, an array, a bool
        let Some(u) = w.get("utilization").and_then(Value::as_f64) else { continue }; // an object that is no window
        raw.insert(k.clone(), Some(WindowJson { utilization: u, resets_at: parse_time(w.get("resets_at")) }));
    }
    Some(windows_from_response(&raw))
}

/// `windowsFromResponse`: the answer's windows, nulls skipped, with
/// five_hour and seven_day first and the rest in name order (so the UI
/// and CLI are stable).
pub(super) fn windows_from_response(raw: &BTreeMap<String, Option<WindowJson>>) -> Vec<Window> {
    let order = |k: &str| match k {
        "five_hour" => 0,
        "seven_day" => 1,
        _ => 2,
    };
    let mut keys: Vec<&String> = raw.iter().filter(|(_, v)| v.is_some()).map(|(k, _)| k).collect();
    keys.sort_by(|a, b| order(a).cmp(&order(b)).then_with(|| a.cmp(b)));
    keys.into_iter()
        .filter_map(|k| {
            raw[k].as_ref().map(|w| Window {
                key: k.clone(),
                utilization: w.utilization,
                resets_at: w.resets_at,
                ..Default::default()
            })
        })
        .collect()
}

/// `redactErr` of a transport error: op, the host, and the underlying
/// cause; never the path or any query.
pub(super) fn redact_transport(op: &str, url: &str, cause: &str) -> String {
    let host = match aide_base::gourl::Url::parse(url) {
        Ok(u) if !u.host.is_empty() => u.host.clone(),
        _ => url.to_string(),
    };
    format!("{op} {host}: {cause}")
}

/// `bodySummary`: a short, safe look at an answer for the diagnosis: the
/// error type and message when it is Anthropic's error JSON, else the
/// first bytes of the body with anything token-like masked.
pub(super) fn body_summary(body: &[u8]) -> String {
    let s = error_summary(body);
    if !s.is_empty() { s } else { clip(body) }
}

/// `errorSummary`: Anthropic's error shape, {"type":"error","error":
/// {"type":..., "message":...}}, or the OAuth one ({"error":...,
/// "error_description":...}); "" when the body is neither. Only the token
/// endpoint's errors use this alone: its successful answer carries tokens,
/// so its raw body is never shown.
pub(super) fn error_summary(body: &[u8]) -> String {
    let Ok(Value::Object(e)) = serde_json::from_slice::<Value>(body) else { return String::new() };
    let desc = match e.get("error_description") {
        None | Some(Value::Null) => "",
        Some(Value::String(s)) => s.as_str(),
        Some(_) => return String::new(),
    };
    match e.get("error") {
        Some(Value::Object(inner)) => {
            let f = |k: &str| match inner.get(k) {
                None | Some(Value::Null) => Some(""),
                Some(Value::String(s)) => Some(s.as_str()),
                Some(_) => None,
            };
            match (f("type"), f("message")) {
                (Some(t), Some(m)) if !t.is_empty() || !m.is_empty() => clip(join_detail_colon(t, m).as_bytes()),
                _ => String::new(),
            }
        }
        Some(Value::String(code)) if !code.is_empty() => clip(join_detail_colon(code, desc).as_bytes()),
        _ => String::new(),
    }
}

/// `summaryMax`: how much of an answer the diagnosis keeps.
pub(super) const SUMMARY_MAX: usize = 200;

/// `tokenLike`: masks anything that could be a credential if an answer
/// ever echoed one: Anthropic's key/token prefixes and any long unbroken
/// run of token characters.
static TOKEN_LIKE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"sk-ant-[A-Za-z0-9_\-]+|[A-Za-z0-9_\-\.+/=]{40,}").expect("token regexp"));

/// Go's `strings.ToValidUTF8(s, "?")`: each run of bytes that are no UTF-8
/// one "?".
fn to_valid_utf8(mut b: &[u8]) -> String {
    let mut out = String::with_capacity(b.len());
    let mut in_bad_run = false;
    loop {
        match std::str::from_utf8(b) {
            Ok(s) => {
                out.push_str(s);
                return out;
            }
            Err(e) => {
                let (good, rest) = b.split_at(e.valid_up_to());
                out.push_str(std::str::from_utf8(good).unwrap_or_default());
                if !in_bad_run || !good.is_empty() {
                    out.push('?');
                }
                in_bad_run = true;
                b = &rest[e.error_len().unwrap_or(rest.len())..];
            }
        }
    }
}

/// `clip`: whitespace collapsed, control characters dropped, token-like
/// runs masked, cut to SUMMARY_MAX.
pub(super) fn clip(body: &[u8]) -> String {
    if body.iter().all(|c| matches!(c, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c)) {
        return "(empty body)".into();
    }
    let s = to_valid_utf8(body).split_whitespace().collect::<Vec<_>>().join(" ");
    let s: String = s.chars().filter(|&c| c >= ' ' && c != '\x7f').collect();
    let s = TOKEN_LIKE.replace_all(&s, "[redacted]");
    let r: Vec<char> = s.chars().collect();
    if r.len() > SUMMARY_MAX {
        return r[..SUMMARY_MAX].iter().collect::<String>() + "…";
    }
    s.into_owned()
}

fn join_detail_colon(a: &str, b: &str) -> String {
    if a.is_empty() || b.is_empty() { format!("{a}{b}") } else { format!("{a}: {b}") }
}

fn join_detail(a: &str, b: &str) -> String {
    if a.is_empty() || b.is_empty() { format!("{a}{b}") } else { format!("{a}; {b}") }
}
