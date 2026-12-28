//! What the gateway's handlers need of Go's net/http: answers as
//! `writeJSON`, `http.Redirect` and `http.SetCookie` write them, request
//! cookies, `ParseForm` and `mime.ParseMediaType`.

use std::collections::BTreeMap;
use std::convert::Infallible;

use bytes::Bytes;
use http::{HeaderMap, HeaderValue, Method, Response, StatusCode, header};
use http_body_util::Full;
use serde::Serialize;

use crate::gourl;

pub type Resp = Response<Full<Bytes>>;

/// The body of an answer as the gateway gives it: whole, or written as it
/// comes (chunked, as Go's flushed answers are).
pub type Body = http_body_util::combinators::UnsyncBoxBody<Bytes, Infallible>;

/// Marks an answer Go writes as it comes (it flushes): its body goes
/// chunked, with no Content-Length.
#[derive(Clone, Copy)]
pub(crate) struct Flushed;

/// A whole body that does not say its size.
struct Chunked(Full<Bytes>);

impl http_body::Body for Chunked {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<http_body::Frame<Bytes>, Infallible>>> {
        std::pin::Pin::new(&mut self.0).poll_frame(cx)
    }
}

/// Marks an answer whose body is written as it comes, from a channel (a
/// listen's event stream), until the channel closes or the client goes.
#[derive(Clone)]
pub(crate) struct Streamed(std::sync::Arc<std::sync::Mutex<Option<tokio::sync::mpsc::UnboundedReceiver<Bytes>>>>);

impl Streamed {
    pub(crate) fn new(rx: tokio::sync::mpsc::UnboundedReceiver<Bytes>) -> Streamed {
        Streamed(std::sync::Arc::new(std::sync::Mutex::new(Some(rx))))
    }
}

/// The body a channel writes.
struct Channel(tokio::sync::mpsc::UnboundedReceiver<Bytes>);

impl http_body::Body for Channel {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<http_body::Frame<Bytes>, Infallible>>> {
        self.0.poll_recv(cx).map(|b| b.map(|b| Ok(http_body::Frame::data(b))))
    }
}

/// An answer, as the gateway gives it.
pub(crate) fn boxed(r: Resp) -> Response<Body> {
    use http_body_util::BodyExt;
    if let Some(rx) = r.extensions().get::<Streamed>().and_then(|s| s.0.lock().unwrap().take()) {
        return r.map(|_| Channel(rx).boxed_unsync());
    }
    let flushed = r.extensions().get::<Flushed>().is_some();
    r.map(|b| if flushed { Chunked(b).boxed_unsync() } else { b.boxed_unsync() })
}

/// A request as the gateway's handlers read it: its body already read (at
/// most what the endpoint takes).
pub struct Req {
    pub method: Method,
    /// The path as sent, still escaped.
    pub path: String,
    pub raw_query: String,
    pub headers: HeaderMap,
    pub body: Bytes,
    /// The peer's address ("ip:port").
    pub remote: String,
}

impl Req {
    pub fn header(&self, name: &str) -> &str {
        self.headers.get(name).and_then(|v| v.to_str().ok()).unwrap_or("")
    }

    /// `URL.Query()`: what parses of it.
    pub fn query(&self) -> BTreeMap<String, Vec<String>> {
        gourl::parse_query(&self.raw_query).0
    }

    /// `Cookie(name)`: the first valid cookie of that name.
    pub fn cookie(&self, name: &str) -> Option<String> {
        for v in self.headers.get_all(header::COOKIE) {
            let Ok(v) = v.to_str() else { continue };
            for part in v.split(';') {
                let part = part.trim_matches(|c| c == ' ' || c == '\t');
                if part.is_empty() {
                    continue;
                }
                let (n, val) = part.split_once('=').unwrap_or((part, ""));
                if n != name || !valid_cookie_name(n) {
                    continue;
                }
                let val = match val.strip_prefix('"').and_then(|x| x.strip_suffix('"')) {
                    Some(q) if val.len() > 1 => q,
                    _ => val,
                };
                if val.bytes().all(valid_cookie_value_byte) {
                    return Some(val.to_string());
                }
            }
        }
        None
    }

    /// `ParseForm`, for a POST: the body's values when it is a form, and
    /// whether Go's ParseForm erred (the body or the query).
    pub fn post_form(&self) -> (BTreeMap<String, Vec<String>>, bool) {
        let mut bad = gourl::parse_query(&self.raw_query).1;
        let mut ct = self.header("content-type").to_string();
        if ct.is_empty() {
            ct = "application/octet-stream".into();
        }
        let (mt, ok) = media_type(&ct);
        bad |= !ok;
        let mut vs = BTreeMap::new();
        if mt == "application/x-www-form-urlencoded" {
            if self.body.len() > MAX_FORM {
                return (BTreeMap::new(), true);
            }
            let (v, b) = gourl::parse_query(&String::from_utf8_lossy(&self.body));
            vs = v;
            bad |= b;
        }
        (vs, bad)
    }

    pub fn user_agent(&self) -> &str {
        self.header("user-agent")
    }
}

/// Go's limit of a form body (10 MB).
pub const MAX_FORM: usize = 10 << 20;

fn valid_cookie_name(n: &str) -> bool {
    !n.is_empty() && n.bytes().all(|c| c.is_ascii_graphic() && !b"()<>@,;:\\\"/[]?={}".contains(&c))
}

fn valid_cookie_value_byte(b: u8) -> bool {
    (0x20..0x7f).contains(&b) && b != b'"' && b != b';' && b != b'\\'
}

fn is_token_char(c: char) -> bool {
    c.is_ascii() && c > ' ' && c != '\x7f' && !"()<>@,;:\\\"/[]?=".contains(c)
}

/// `mime.ParseMediaType`'s media type, lowercased, and whether it parsed
/// (parameters included).
pub fn media_type(v: &str) -> (String, bool) {
    let (base, params) = v.split_once(';').unwrap_or((v, ""));
    let mt = base.trim().to_ascii_lowercase();
    let (typ, sub) = match mt.split_once('/') {
        Some((t, s)) => (t, Some(s)),
        None => (mt.as_str(), None),
    };
    let mut ok = !typ.is_empty() && typ.chars().all(is_token_char);
    if let Some(s) = sub {
        ok &= !s.is_empty() && s.chars().all(is_token_char);
    }
    if !ok {
        return (String::new(), false);
    }
    let mut rest = params;
    while !rest.trim().is_empty() {
        let p = rest.trim_start();
        let Some((k, after)) = p.split_once('=') else { return (mt, false) };
        if k.trim_end() != k || k.is_empty() || !k.chars().all(is_token_char) {
            return (mt, false);
        }
        let (val_ok, next) = if let Some(q) = after.strip_prefix('"') {
            let mut esc = false;
            let mut end = None;
            for (i, c) in q.char_indices() {
                if esc {
                    esc = false;
                } else if c == '\\' {
                    esc = true;
                } else if c == '"' {
                    end = Some(i);
                    break;
                }
            }
            match end {
                Some(i) => (true, &q[i + 1..]),
                None => (false, ""),
            }
        } else {
            let n = after.find(|c: char| !is_token_char(c)).unwrap_or(after.len());
            (n > 0, &after[n..])
        };
        if !val_ok {
            return (mt, false);
        }
        let next = next.trim_start();
        if next.is_empty() {
            break;
        }
        let Some(n) = next.strip_prefix(';') else { return (mt, false) };
        rest = n;
    }
    (mt, true)
}

/// Go's JSON of a value as `writeJSON` encodes it: keys sorted, no HTML
/// escapes, U+2028 and U+2029 escaped, a newline after.
pub fn go_json<T: Serialize + ?Sized>(v: &T) -> String {
    let s = serde_json::to_string(v).unwrap_or_else(|_| "null".into());
    let mut out = s.replace('\u{2028}', "\\u2028").replace('\u{2029}', "\\u2029");
    out.push('\n');
    out
}

fn resp(status: StatusCode, body: impl Into<Bytes>) -> Resp {
    let mut r = Response::new(Full::new(body.into()));
    *r.status_mut() = status;
    r
}

/// `writeJSON`.
pub fn write_json<T: Serialize + ?Sized>(status: StatusCode, v: &T) -> Resp {
    let mut r = resp(status, go_json(v));
    let h = r.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}

/// `oauthError`.
pub fn oauth_error(status: StatusCode, code: &str, desc: &str) -> Resp {
    let mut body = BTreeMap::new();
    body.insert("error", code);
    if !desc.is_empty() {
        body.insert("error_description", desc);
    }
    write_json(status, &body)
}

/// An empty answer.
pub fn status_only(status: StatusCode) -> Resp {
    resp(status, Bytes::new())
}

/// `htmlEscape` of net/http.
pub fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&#34;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

fn hex_escape_non_ascii(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b >= 0x80 {
            out.push_str(&format!("%{b:02x}"));
        } else {
            out.push(b as char);
        }
    }
    out
}

/// `http.Redirect` for a request (method, and its path as sent).
pub fn redirect(r: &Req, url: &str, status: StatusCode) -> Resp {
    redirect_with_headers(r, url, status, HeaderMap::new())
}

/// `http.Redirect` after headers set before it (cookies).
pub fn redirect_with_headers(r: &Req, url: &str, status: StatusCode, before: HeaderMap) -> Resp {
    let mut url = url.to_string();
    if let Some(u) = gourl::Url::parse(&url)
        && u.scheme.is_empty()
        && u.host.is_empty()
    {
        let oldpath = if r.path.is_empty() { "/".to_string() } else { r.path.clone() };
        if url.is_empty() || !url.starts_with('/') {
            let dir = &oldpath[..oldpath.rfind('/').map(|i| i + 1).unwrap_or(0)];
            url = format!("{dir}{url}");
        }
        let (p, query) = match url.find('?') {
            Some(i) => (url[..i].to_string(), url[i..].to_string()),
            None => (url.clone(), String::new()),
        };
        let trailing = p.ends_with('/');
        let mut p = gourl::clean_path(&p);
        if trailing && !p.ends_with('/') {
            p.push('/');
        }
        url = p + &query;
    }
    let had_ct = before.contains_key(header::CONTENT_TYPE);
    let get = r.method == Method::GET;
    let body = if !had_ct && get {
        format!("<a href=\"{}\">{}</a>.\n\n", html_escape(&url), status.canonical_reason().unwrap_or(""))
    } else {
        String::new()
    };
    let mut out = resp(status, body);
    *out.headers_mut() = before;
    let h = out.headers_mut();
    if let Ok(v) = HeaderValue::from_str(&hex_escape_non_ascii(&url)) {
        h.insert(header::LOCATION, v);
    }
    if !had_ct && (get || r.method == Method::HEAD) {
        h.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/html; charset=utf-8"));
    }
    out
}

/// A cookie as `http.Cookie.String` writes it (the fields the gateway sets).
pub struct Cookie<'a> {
    pub name: &'a str,
    pub value: &'a str,
    pub path: &'a str,
    pub max_age: i64,
    pub http_only: bool,
    pub secure: bool,
    pub same_site_lax: bool,
}

impl Cookie<'_> {
    pub fn header(&self) -> HeaderValue {
        let mut s = format!("{}={}", self.name, self.value);
        if !self.path.is_empty() {
            s.push_str("; Path=");
            s.push_str(self.path);
        }
        if self.max_age > 0 {
            s.push_str(&format!("; Max-Age={}", self.max_age));
        } else if self.max_age < 0 {
            s.push_str("; Max-Age=0");
        }
        if self.http_only {
            s.push_str("; HttpOnly");
        }
        if self.secure {
            s.push_str("; Secure");
        }
        if self.same_site_lax {
            s.push_str("; SameSite=Lax");
        }
        HeaderValue::from_str(&s).unwrap_or_else(|_| HeaderValue::from_static(""))
    }
}

pub fn never(i: Infallible) -> ! {
    match i {}
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(method: Method, path: &str) -> Req {
        Req {
            method,
            path: path.into(),
            raw_query: String::new(),
            headers: HeaderMap::new(),
            body: Bytes::new(),
            remote: "127.0.0.1:1".into(),
        }
    }

    #[test]
    fn redirects_as_go() {
        let r = redirect(&req(Method::GET, "/oauth/authorize"), "/oauth/consent?id=a+b", StatusCode::FOUND);
        assert_eq!(r.headers()["location"], "/oauth/consent?id=a+b");
        assert_eq!(r.headers()["content-type"], "text/html; charset=utf-8");
        let body = r.into_body();
        let _ = body;
        let r = redirect(&req(Method::POST, "/oauth/consent"), "http://127.0.0.1:5/cb?é=1", StatusCode::SEE_OTHER);
        assert_eq!(r.headers()["location"], "http://127.0.0.1:5/cb?%c3%a9=1");
        assert!(r.headers().get("content-type").is_none());
        let r = redirect(&req(Method::GET, "/a/b"), "c/../d/", StatusCode::FOUND);
        assert_eq!(r.headers()["location"], "/a/d/");
    }

    #[test]
    fn media_types_as_go() {
        assert_eq!(
            media_type("Application/X-WWW-Form-Urlencoded; charset=utf-8"),
            ("application/x-www-form-urlencoded".into(), true)
        );
        assert!(!media_type("text/").1);
        assert!(!media_type("a/b; c").1);
        assert!(media_type("a/b; c=\"d;e\"").1);
        assert_eq!(media_type("application/json").0, "application/json");
    }

    #[test]
    fn cookies_as_go() {
        let mut r = req(Method::GET, "/");
        r.headers.append(header::COOKIE, HeaderValue::from_static("a=1; aide_mcp_authz=\"xyz\"; b=2"));
        assert_eq!(r.cookie("aide_mcp_authz").as_deref(), Some("xyz"));
        assert_eq!(r.cookie("c"), None);
        let c = Cookie {
            name: "n",
            value: "",
            path: "/",
            max_age: -1,
            http_only: true,
            secure: false,
            same_site_lax: false,
        };
        assert_eq!(c.header(), "n=; Path=/; Max-Age=0; HttpOnly");
    }
}
