//! Client registration (`clients.go`): Client ID Metadata Documents (an
//! https URL as client_id, fetched by the gateway) and, for older agent
//! products, Dynamic Client Registration (RFC 7591). Both make public
//! clients only.

use std::net::IpAddr;
use std::sync::Arc;

use bytes::Bytes;
use http::{HeaderMap, HeaderValue, Method, StatusCode};
use serde_json::{Map, Value, json};

use crate::fetch::{self, Allowed};
use crate::gateway::*;
use crate::gourl::Url;
use crate::store::Client;
use crate::web::{Req, Resp, media_type, oauth_error, write_json};

pub(crate) const MAX_CIMD_BYTES: usize = 16 << 10;
const MIN_CIMD_CACHE: i64 = 5 * 60 * 1000;
const MAX_CIMD_CACHE: i64 = 24 * 60 * 60 * 1000;
const HOUR: i64 = 60 * 60 * 1000;

/// `isCIMD`.
pub(crate) fn is_cimd(client_id: &str) -> bool {
    client_id.starts_with("https://")
}

/// `clientMetadata`: the part of a client's metadata the gateway reads.
#[derive(Default, Debug)]
pub(crate) struct ClientMetadata {
    pub client_id: String,
    pub client_name: String,
    pub client_uri: String,
    pub redirect_uris: Vec<String>,
    pub token_endpoint_auth_method: String,
    pub token_endpoint_auth_methods: Vec<String>,
    pub grant_types: Vec<String>,
}

/// A field of a JSON object as encoding/json finds it: the key exactly, or
/// else one equal to it case-insensitively.
fn field<'a>(m: &'a Map<String, Value>, name: &str) -> Option<&'a Value> {
    m.get(name).or_else(|| m.iter().find(|(k, _)| k.to_lowercase() == name).map(|(_, v)| v))
}

fn string_field(m: &Map<String, Value>, name: &str) -> Result<String, String> {
    match field(m, name) {
        None | Some(Value::Null) => Ok(String::new()),
        Some(Value::String(s)) => Ok(s.clone()),
        Some(v) => {
            Err(format!("json: cannot unmarshal {} into Go struct field clientMetadata.{name} of type string", kind(v)))
        }
    }
}

fn strings_field(m: &Map<String, Value>, name: &str) -> Result<Vec<String>, String> {
    match field(m, name) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(a)) => a
            .iter()
            .map(|v| match v {
                Value::Null => Ok(String::new()),
                Value::String(s) => Ok(s.clone()),
                v => Err(format!(
                    "json: cannot unmarshal {} into Go struct field clientMetadata.{name} of type string",
                    kind(v)
                )),
            })
            .collect(),
        Some(v) => Err(format!(
            "json: cannot unmarshal {} into Go struct field clientMetadata.{name} of type []string",
            kind(v)
        )),
    }
}

fn kind(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "bool",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

impl ClientMetadata {
    fn from_value(v: &Value) -> Result<ClientMetadata, String> {
        let m = match v {
            Value::Null => return Ok(ClientMetadata::default()),
            Value::Object(m) => m,
            v => return Err(format!("json: cannot unmarshal {} into Go value of type mcpgw.clientMetadata", kind(v))),
        };
        Ok(ClientMetadata {
            client_id: string_field(m, "client_id")?,
            client_name: string_field(m, "client_name")?,
            client_uri: string_field(m, "client_uri")?,
            redirect_uris: strings_field(m, "redirect_uris")?,
            token_endpoint_auth_method: string_field(m, "token_endpoint_auth_method")?,
            token_endpoint_auth_methods: strings_field(m, "token_endpoint_auth_methods_supported")?,
            grant_types: strings_field(m, "grant_types")?,
        })
    }

    /// `json.Unmarshal`: the whole body is one value.
    pub(crate) fn unmarshal(b: &[u8]) -> Result<ClientMetadata, String> {
        let v: Value = serde_json::from_slice(b).map_err(|e| e.to_string())?;
        ClientMetadata::from_value(&v)
    }

    /// `json.Decoder.Decode`: the first value of the body.
    pub(crate) fn decode(b: &[u8]) -> Result<ClientMetadata, String> {
        let mut it = serde_json::Deserializer::from_slice(b).into_iter::<Value>();
        match it.next() {
            Some(Ok(v)) => ClientMetadata::from_value(&v),
            Some(Err(e)) => Err(e.to_string()),
            None => Err("EOF".into()),
        }
    }
}

/// `cacheFor`: how long a document may be reused, within [5 min, 24 h].
pub(crate) fn cache_for(h: &HeaderMap) -> i64 {
    let mut d = MIN_CIMD_CACHE;
    let cc = h.get(http::header::CACHE_CONTROL).and_then(|v| v.to_str().ok()).unwrap_or("");
    for part in cc.split(',') {
        let p = part.trim();
        let (k, v) = p.split_once('=').unwrap_or((p, ""));
        if k.eq_ignore_ascii_case("max-age")
            && let Ok(n) = v.parse::<i64>()
        {
            d = n.saturating_mul(1000);
        }
    }
    d.clamp(MIN_CIMD_CACHE, MAX_CIMD_CACHE)
}

/// `clip`: whitespace runs made one space, at most n characters.
pub(crate) fn clip(s: &str, n: usize) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() > n {
        let mut out: String = s.chars().take(n).collect();
        out.push('…');
        return out;
    }
    s
}

/// `checkRedirectURI`: https, or http on a loopback host.
pub(crate) fn check_redirect_uri(raw: &str) -> Result<(), String> {
    let u = match Url::parse(raw) {
        Some(u) if !u.host.is_empty() && u.fragment.is_empty() => u,
        _ => return Err(format!("redirect URI {} is not valid", go_quote(raw))),
    };
    if u.scheme == "https" || u.scheme == "http" && is_loopback(&u.hostname()) {
        return Ok(());
    }
    Err(format!("redirect URI {} must be https, or http on a loopback address", go_quote(raw)))
}

/// Go's %q of a string (strconv.Quote).
pub(crate) fn go_quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\x07' => out.push_str("\\a"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            '\x0b' => out.push_str("\\v"),
            c if (c as u32) < 0x20 || c == '\x7f' => out.push_str(&format!("\\x{:02x}", c as u32)),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub(crate) fn is_loopback(host: &str) -> bool {
    host == "localhost" || host.parse::<IpAddr>().map(|ip| unmap(ip).is_loopback()).unwrap_or(false)
}

/// `redirectMatches`: exactly, except that a loopback URI may use any port
/// (RFC 8252 §7.3).
pub(crate) fn redirect_matches(registered: &str, requested: &str) -> bool {
    if registered == requested {
        return true;
    }
    let (Some(r), Some(q)) = (Url::parse(registered), Url::parse(requested)) else { return false };
    if r.scheme != "http" || q.scheme != "http" || !is_loopback(&r.hostname()) {
        return false;
    }
    r.hostname() == q.hostname() && r.path == q.path && r.raw_query == q.raw_query
}

pub(crate) fn allows_redirect(c: &Client, uri: &str) -> bool {
    c.redirect_uris.iter().any(|r| redirect_matches(r, uri))
}

/// `loopbackOnly`: every redirect URI is on this computer.
pub(crate) fn loopback_only(c: &Client) -> bool {
    c.redirect_uris.iter().all(|r| Url::parse(r).map(|u| is_loopback(&u.hostname())).unwrap_or(false))
}

impl Gateway {
    /// `client`: the client a client_id names, fetching its metadata
    /// document when it is one and the cached copy is stale. None: unknown.
    pub(crate) async fn client(&self, client_id: &str) -> Result<Option<Client>, String> {
        let c = self.db.get_client(client_id).map_err(|e| e.to_string())?;
        let now = self.now();
        if !is_cimd(client_id) || c.as_ref().is_some_and(|c| now < c.cache_until) {
            return Ok(c);
        }
        let mut fresh = match self.fetch_cimd(client_id).await {
            Ok(f) => f,
            Err(e) => {
                if let Some(c) = c
                    && self.now() < c.cache_until + MAX_CIMD_CACHE
                {
                    self.warn(
                        "mcp: refreshing a client metadata document failed; using the cached one",
                        &[("client", client_id.to_string()), ("err", e)],
                    );
                    return Ok(Some(c));
                }
                return Err(e);
            }
        };
        if let Some(c) = c {
            fresh.created_at = c.created_at;
            fresh.last_used = c.last_used;
        }
        self.db.put_client(&fresh).map_err(|e| e.to_string())?;
        Ok(Some(fresh))
    }

    /// `herClient`: her's own Client ID Metadata Document.
    fn her_client(&self) -> (String, Vec<String>) {
        (
            format!("{}/oauth/client.json", self.issuer_str),
            vec!["http://127.0.0.1/callback".into(), "http://localhost/callback".into()],
        )
    }

    pub(crate) fn handle_her_client(&self) -> Resp {
        let (id, redirects) = self.her_client();
        write_json(
            StatusCode::OK,
            &json!({
                "client_id": id, "client_name": "Her", "client_uri": self.issuer_str,
                "redirect_uris": redirects, "grant_types": ["authorization_code", "refresh_token"],
                "response_types": ["code"], "token_endpoint_auth_method": "none",
            }),
        )
    }

    /// `fetchCIMD`.
    async fn fetch_cimd(&self, client_id: &str) -> Result<Client, String> {
        let (her, her_redirects) = self.her_client();
        if client_id == her {
            let now = self.now();
            return Ok(Client {
                id: client_id.into(),
                source: "cimd".into(),
                name: "Her".into(),
                uri: self.issuer_str.clone(),
                redirect_uris: her_redirects,
                verified: true,
                cache_until: now + MAX_CIMD_CACHE,
                created_at: now,
                last_used: 0,
            });
        }
        let invalid = || format!("client_id {} is not a valid metadata document URL", go_quote(client_id));
        let u = Url::parse(client_id).ok_or_else(invalid)?;
        if u.scheme != "https"
            || u.host.is_empty()
            || u.has_user
            || !u.fragment.is_empty()
            || u.path.is_empty()
            || u.path == "/"
            || !u.port().is_empty() && u.port() != "443"
        {
            return Err(invalid());
        }
        let mut h = HeaderMap::new();
        h.insert(http::header::ACCEPT, HeaderValue::from_static("application/json"));
        let res = fetch::fetch(Method::GET, client_id, h, Bytes::new(), Allowed::Public, MAX_CIMD_BYTES)
            .await
            .map_err(|e| format!("fetch the client's metadata document: {e}"))?;
        if res.status != StatusCode::OK {
            return Err(format!("fetch the client's metadata document: HTTP {}", res.status.as_u16()));
        }
        let ct = res.headers.get(http::header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("");
        let (mt, ok) = media_type(ct);
        let mt = if ok { mt } else { String::new() };
        if mt != "application/json" && !mt.ends_with("+json") {
            return Err(format!("the client's metadata document is {}, not JSON", go_quote(&mt)));
        }
        if res.body.len() > MAX_CIMD_BYTES {
            return Err("the client's metadata document is too large".into());
        }
        let m = ClientMetadata::unmarshal(&res.body).map_err(|e| format!("the client's metadata document: {e}"))?;
        if m.client_id != client_id {
            return Err("the client's metadata document names another client_id".into());
        }
        if m.client_name.is_empty() || m.redirect_uris.is_empty() {
            return Err("the client's metadata document lacks client_name or redirect_uris".into());
        }
        if !m.token_endpoint_auth_method.is_empty()
            && m.token_endpoint_auth_method != "none"
            && !m.token_endpoint_auth_methods.iter().any(|x| x == "none")
        {
            return Err(format!(
                "client authentication {} is not supported; public clients only",
                go_quote(&m.token_endpoint_auth_method)
            ));
        }
        for r in &m.redirect_uris {
            check_redirect_uri(r)?;
        }
        let now = self.now();
        Ok(Client {
            id: client_id.into(),
            source: "cimd".into(),
            name: clip(&m.client_name, 80),
            uri: m.client_uri,
            redirect_uris: m.redirect_uris,
            verified: self.verified_host(&u.hostname()),
            cache_until: now + cache_for(&res.headers),
            created_at: now,
            last_used: 0,
        })
    }

    fn verified_host(&self, host: &str) -> bool {
        let host = host.to_lowercase();
        self.verified_clients.iter().any(|v| host == *v || host.ends_with(&format!(".{v}")))
    }

    /// `handleRegister`: Dynamic Client Registration, public clients only.
    pub(crate) fn handle_register(self: &Arc<Self>, r: &Req) -> Resp {
        if !self.allow_registration(&self.caller_ip(r)) {
            return oauth_error(
                StatusCode::TOO_MANY_REQUESTS,
                "invalid_request",
                "too many registrations; try again later",
            );
        }
        let Ok(m) = ClientMetadata::decode(&r.body) else {
            return oauth_error(
                StatusCode::BAD_REQUEST,
                "invalid_client_metadata",
                "the body is not client metadata JSON",
            );
        };
        if !m.token_endpoint_auth_method.is_empty() && m.token_endpoint_auth_method != "none" {
            return oauth_error(
                StatusCode::BAD_REQUEST,
                "invalid_client_metadata",
                "only public clients (token_endpoint_auth_method none) can register",
            );
        }
        if m.redirect_uris.is_empty() {
            return oauth_error(StatusCode::BAD_REQUEST, "invalid_redirect_uri", "redirect_uris is required");
        }
        for u in &m.redirect_uris {
            if let Err(e) = check_redirect_uri(u) {
                return oauth_error(StatusCode::BAD_REQUEST, "invalid_redirect_uri", &e);
            }
        }
        for gt in &m.grant_types {
            if gt != "authorization_code" && gt != "refresh_token" {
                return oauth_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_client_metadata",
                    &format!("grant type {gt} is not supported"),
                );
            }
        }
        let mut name = clip(&m.client_name, 80);
        if name.is_empty() {
            name = "Unnamed app".into();
        }
        let now = self.now();
        let c = Client {
            id: format!("dcr_{}", random_token(16)),
            source: "dcr".into(),
            name,
            uri: m.client_uri,
            redirect_uris: m.redirect_uris,
            created_at: now,
            ..Default::default()
        };
        if let Err(e) = self.db.put_client(&c) {
            self.error("mcp: register client", &[("err", e.to_string())]);
            return oauth_error(StatusCode::INTERNAL_SERVER_ERROR, "server_error", "");
        }
        write_json(
            StatusCode::CREATED,
            &json!({
                "client_id": c.id, "client_id_issued_at": now.div_euclid(1000), "client_name": c.name,
                "redirect_uris": c.redirect_uris, "token_endpoint_auth_method": "none",
                "grant_types": ["authorization_code", "refresh_token"], "response_types": ["code"],
            }),
        )
    }

    /// `allowRegistration`: at most 10 registrations per address per hour.
    pub(crate) fn allow_registration(&self, ip: &str) -> bool {
        let now = self.now();
        let mut st = self.mu.lock().unwrap();
        let recent: Vec<i64> = st.dcr.get(ip).into_iter().flatten().copied().filter(|t| now - t < HOUR).collect();
        if recent.len() >= 10 {
            st.dcr.insert(ip.to_string(), recent);
            return false;
        }
        let mut recent = recent;
        recent.push(now);
        st.dcr.insert(ip.to_string(), recent);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redirects_as_go() {
        assert!(check_redirect_uri("https://claude.ai/api/mcp/auth_callback").is_ok());
        assert!(check_redirect_uri("http://127.0.0.1:33418/callback").is_ok());
        assert!(check_redirect_uri("http://[::1]/cb").is_ok());
        assert_eq!(
            check_redirect_uri("http://example.com/cb").unwrap_err(),
            "redirect URI \"http://example.com/cb\" must be https, or http on a loopback address"
        );
        assert!(check_redirect_uri("https://a/cb#x").is_err());
        assert!(check_redirect_uri("myapp:/cb").is_err());
        assert!(redirect_matches("http://127.0.0.1/callback", "http://127.0.0.1:5555/callback"));
        assert!(!redirect_matches("http://127.0.0.1/callback", "http://localhost:5555/callback"));
        assert!(!redirect_matches("https://a.example/cb", "https://a.example:444/cb"));
    }

    #[test]
    fn metadata_as_encoding_json_reads_it() {
        let m =
            ClientMetadata::decode(br#"{"Client_Name":"X","redirect_uris":["https://a/b",null]} trailing"#).unwrap();
        assert_eq!(m.client_name, "X");
        assert_eq!(m.redirect_uris, vec!["https://a/b".to_string(), String::new()]);
        assert!(ClientMetadata::unmarshal(br#"{"a":1} x"#).is_err());
        assert!(ClientMetadata::decode(br#"{"redirect_uris":"x"}"#).is_err());
        assert!(ClientMetadata::decode(b"").is_err());
        assert_eq!(ClientMetadata::decode(b"null").unwrap().client_name, "");
    }

    #[test]
    fn cache_and_clip() {
        let mut h = HeaderMap::new();
        h.insert(http::header::CACHE_CONTROL, HeaderValue::from_static("public, max-age=3600"));
        assert_eq!(cache_for(&h), 3_600_000);
        h.insert(http::header::CACHE_CONTROL, HeaderValue::from_static("max-age=1"));
        assert_eq!(cache_for(&h), MIN_CIMD_CACHE);
        h.insert(http::header::CACHE_CONTROL, HeaderValue::from_static("max-age=99999999"));
        assert_eq!(cache_for(&h), MAX_CIMD_CACHE);
        assert_eq!(clip("  a \n b  ", 80), "a b");
        assert_eq!(clip("héllo", 2), "hé…");
    }
}
