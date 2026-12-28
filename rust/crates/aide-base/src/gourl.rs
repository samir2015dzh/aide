//! What Aide needs of Go's net/url (Go 1.27): `url.Parse` (what it
//! accepts, its parts and its error texts), `URL.String`, `EscapedPath`,
//! `Hostname`, `Port`, `ParseQuery`, `Values.Encode`, `QueryEscape` and
//! `path.Clean`. Addresses go back to apps and servers as Go writes them,
//! and what Go refuses is refused, saying so in Go's words.

use std::collections::BTreeMap;

use crate::goquote::quote;

/// `url.Userinfo`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Userinfo {
    pub username: String,
    pub password: Option<String>,
}

impl Userinfo {
    /// `Userinfo.String`.
    pub fn string(&self) -> String {
        let mut s = escape(&self.username, Mode::UserPassword);
        if let Some(p) = &self.password {
            s.push(':');
            s.push_str(&escape(p, Mode::UserPassword));
        }
        s
    }
}

/// `url.URL`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Url {
    /// Lowercased, as Go keeps it.
    pub scheme: String,
    pub opaque: String,
    pub user: Option<Userinfo>,
    /// The host and port, unescaped.
    pub host: String,
    /// The path, unescaped.
    pub path: String,
    /// The path as written, where Go's default escaping of path differs.
    pub raw_path: String,
    pub omit_host: bool,
    pub force_query: bool,
    pub raw_query: String,
    pub fragment: String,
    pub raw_fragment: String,
}

/// `url.Error` of a parse: `parse "<url>": <why>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UrlError {
    pub url: String,
    pub err: String,
}

impl std::fmt::Display for UrlError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "parse {}: {}", quote(&self.url), self.err)
    }
}

impl std::error::Error for UrlError {}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    Path,
    Host,
    Zone,
    UserPassword,
    QueryComponent,
    Fragment,
}

fn ishex(c: u8) -> bool {
    c.is_ascii_hexdigit()
}

fn unhex(c: u8) -> u8 {
    match c {
        b'0'..=b'9' => c - b'0',
        b'a'..=b'f' => c - b'a' + 10,
        b'A'..=b'F' => c - b'A' + 10,
        _ => 0,
    }
}

/// `shouldEscape`.
fn should_escape(c: u8, mode: Mode) -> bool {
    if c.is_ascii_alphanumeric() {
        return false;
    }
    if (mode == Mode::Host || mode == Mode::Zone)
        && matches!(
            c,
            b'!' | b'$'
                | b'&'
                | b'\''
                | b'('
                | b')'
                | b'*'
                | b'+'
                | b','
                | b';'
                | b'='
                | b':'
                | b'['
                | b']'
                | b'<'
                | b'>'
                | b'"'
        )
    {
        return false;
    }
    match c {
        b'-' | b'_' | b'.' | b'~' => return false,
        b'$' | b'&' | b'+' | b',' | b'/' | b':' | b';' | b'=' | b'?' | b'@' => {
            return match mode {
                Mode::Path => c == b'?',
                Mode::UserPassword => c == b'@' || c == b'/' || c == b'?' || c == b':',
                Mode::QueryComponent => true,
                Mode::Fragment => false,
                _ => true,
            };
        }
        _ => {}
    }
    !(mode == Mode::Fragment && matches!(c, b'!' | b'(' | b')' | b'*'))
}

/// `unescape`, with Go's errors (`EscapeError`, `InvalidHostError`).
fn unescape(s: &str, mode: Mode) -> Result<String, String> {
    let b = s.as_bytes();
    let mut i = 0;
    let mut n = 0;
    let mut has_plus = false;
    while i < b.len() {
        match b[i] {
            b'%' => {
                n += 1;
                if i + 2 >= b.len() || !ishex(b[i + 1]) || !ishex(b[i + 2]) {
                    let rest = &b[i..];
                    let e = &rest[..rest.len().min(3)];
                    return Err(format!("invalid URL escape {}", quote(&String::from_utf8_lossy(e))));
                }
                if mode == Mode::Host && unhex(b[i + 1]) < 8 && &s[i..i + 3] != "%25" {
                    return Err(format!("invalid URL escape {}", quote(&s[i..i + 3])));
                }
                if mode == Mode::Zone {
                    let v = unhex(b[i + 1]) << 4 | unhex(b[i + 2]);
                    if &s[i..i + 3] != "%25" && v != b' ' && should_escape(v, Mode::Host) {
                        return Err(format!("invalid URL escape {}", quote(&s[i..i + 3])));
                    }
                }
                i += 3;
            }
            b'+' => {
                has_plus = mode == Mode::QueryComponent;
                i += 1;
            }
            c => {
                if (mode == Mode::Host || mode == Mode::Zone) && c < 0x80 && should_escape(c, mode) {
                    return Err(format!("invalid character {} in host name", quote(&s[i..i + 1])));
                }
                i += 1;
            }
        }
    }
    if n == 0 && !has_plus {
        return Ok(s.to_string());
    }
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' => {
                out.push(unhex(b[i + 1]) << 4 | unhex(b[i + 2]));
                i += 3;
            }
            b'+' if mode == Mode::QueryComponent => {
                out.push(b' ');
                i += 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    // Go keeps bytes that are not UTF-8 as they are; a Rust string can't.
    Ok(String::from_utf8_lossy(&out).into_owned())
}

fn escape(s: &str, mode: Mode) -> String {
    let mut out = String::with_capacity(s.len());
    for &c in s.as_bytes() {
        if should_escape(c, mode) {
            if c == b' ' && mode == Mode::QueryComponent {
                out.push('+');
            } else {
                out.push_str(&format!("%{c:02X}"));
            }
        } else {
            out.push(c as char);
        }
    }
    out
}

/// `url.QueryEscape`.
pub fn query_escape(s: &str) -> String {
    escape(s, Mode::QueryComponent)
}

/// `url.QueryUnescape`.
pub fn query_unescape(s: &str) -> Option<String> {
    unescape(s, Mode::QueryComponent).ok()
}

/// `url.ParseQuery`: the values, and whether any pair was refused (Go's
/// error; the others are kept).
pub fn parse_query(q: &str) -> (BTreeMap<String, Vec<String>>, bool) {
    let mut m: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut bad = false;
    for kv in q.split('&') {
        if kv.is_empty() {
            continue;
        }
        if kv.contains(';') {
            bad = true;
            continue;
        }
        let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
        let (Some(k), Some(v)) = (query_unescape(k), query_unescape(v)) else {
            bad = true;
            continue;
        };
        m.entry(k).or_default().push(v);
    }
    (m, bad)
}

/// `Values.Encode`.
pub fn encode_query(v: &BTreeMap<String, Vec<String>>) -> String {
    let mut out = String::new();
    for (k, vs) in v {
        let ke = query_escape(k);
        for x in vs {
            if !out.is_empty() {
                out.push('&');
            }
            out.push_str(&ke);
            out.push('=');
            out.push_str(&query_escape(x));
        }
    }
    out
}

/// `Values.Get`.
pub fn get<'a>(v: &'a BTreeMap<String, Vec<String>>, k: &str) -> &'a str {
    v.get(k).and_then(|x| x.first()).map(String::as_str).unwrap_or("")
}

fn valid_optional_port(p: &str) -> bool {
    if p.is_empty() {
        return true;
    }
    let Some(d) = p.strip_prefix(':') else { return false };
    d.bytes().all(|c| c.is_ascii_digit())
}

/// `parseHost`, for scheme.
fn parse_host(scheme: &str, host: &str) -> Result<String, String> {
    match host.rfind('[') {
        Some(i) if i > 0 => return Err("invalid IP-literal".into()),
        Some(_) => {
            let Some(close) = host.rfind(']') else { return Err("missing ']' in host".into()) };
            let colon_port = &host[close + 1..];
            if !valid_optional_port(colon_port) {
                return Err(format!("invalid port {} after host", quote(colon_port)));
            }
            let colon_port = unescape(colon_port, Mode::Host)?;
            let name = &host[1..close];
            let name = match name.find("%25") {
                Some(z) => unescape(&name[..z], Mode::Host)? + &unescape(&name[z..], Mode::Zone)?,
                None => unescape(name, Mode::Host)?,
            };
            // Only an IPv6 address may be in brackets (an IPv4-mapped one
            // too).
            let addr = crate::netip::parse_addr(&name).map_err(|e| format!("invalid host: {e}"))?;
            if addr.is4() {
                return Err("invalid IP-literal".into());
            }
            return Ok(format!("[{name}]{colon_port}"));
        }
        None => {}
    }
    if let Some(first) = host.find(':') {
        let last = host.rfind(':').unwrap();
        // Strict colons for http and https (go.dev/issue/75223): a second
        // colon is part of what must be a port.
        let i = if first != last && scheme != "http" && scheme != "https" { last } else { first };
        let colon_port = &host[i..];
        if !valid_optional_port(colon_port) {
            return Err(format!("invalid port {} after host", quote(colon_port)));
        }
    }
    unescape(host, Mode::Host)
}

fn valid_userinfo(s: &str) -> bool {
    s.bytes().all(|c| {
        c.is_ascii_alphanumeric()
            || matches!(
                c,
                b'-' | b'.'
                    | b'_'
                    | b':'
                    | b'~'
                    | b'!'
                    | b'$'
                    | b'&'
                    | b'\''
                    | b'('
                    | b')'
                    | b'*'
                    | b'+'
                    | b','
                    | b';'
                    | b'='
                    | b'%'
                    | b'@'
            )
    })
}

/// `getScheme`: (scheme, rest).
fn get_scheme(raw: &str) -> Result<(&str, &str), String> {
    for (i, c) in raw.bytes().enumerate() {
        if c.is_ascii_alphabetic() {
            continue;
        }
        if c.is_ascii_digit() || c == b'+' || c == b'-' || c == b'.' {
            if i == 0 {
                return Ok(("", raw));
            }
            continue;
        }
        if c == b':' {
            if i == 0 {
                return Err("missing protocol scheme".into());
            }
            return Ok((&raw[..i], &raw[i + 1..]));
        }
        return Ok(("", raw));
    }
    Ok(("", raw))
}

/// `validEncoded`, for a path.
fn valid_encoded_path(s: &str) -> bool {
    s.bytes().all(|c| {
        matches!(
            c,
            b'!' | b'$'
                | b'&'
                | b'\''
                | b'('
                | b')'
                | b'*'
                | b'+'
                | b','
                | b';'
                | b'='
                | b':'
                | b'@'
                | b'['
                | b']'
                | b'%'
        ) || !should_escape(c, Mode::Path)
    })
}

impl Url {
    /// `url.Parse`.
    pub fn parse(raw: &str) -> Result<Url, UrlError> {
        let (rest, frag) = match raw.split_once('#') {
            Some((r, f)) => (r, f),
            None => (raw, ""),
        };
        let mut u = Url::parse_rest(rest).map_err(|err| UrlError { url: rest.into(), err })?;
        if frag.is_empty() {
            return Ok(u);
        }
        u.set_fragment(frag).map_err(|err| UrlError { url: raw.into(), err })?;
        Ok(u)
    }

    fn parse_rest(raw: &str) -> Result<Url, String> {
        if raw.bytes().any(|c| c < 0x20 || c == 0x7f) {
            return Err("net/url: invalid control character in URL".into());
        }
        let mut u = Url::default();
        if raw == "*" {
            u.path = "*".into();
            return Ok(u);
        }
        let (scheme, mut rest) = get_scheme(raw)?;
        u.scheme = scheme.to_ascii_lowercase();
        if rest.ends_with('?') && rest.matches('?').count() == 1 {
            u.force_query = true;
            rest = &rest[..rest.len() - 1];
        } else if let Some((r, q)) = rest.split_once('?') {
            rest = r;
            u.raw_query = q.to_string();
        }
        if !rest.starts_with('/') {
            if !u.scheme.is_empty() {
                u.opaque = rest.to_string();
                return Ok(u);
            }
            if rest.split('/').next().unwrap_or("").contains(':') {
                return Err("first path segment in URL cannot contain colon".into());
            }
        }
        if (!u.scheme.is_empty() || !rest.starts_with("///")) && rest.starts_with("//") {
            let after = &rest[2..];
            let (authority, r) = match after.find('/') {
                Some(i) => (&after[..i], &after[i..]),
                None => (after, ""),
            };
            let at = authority.rfind('@');
            u.host = parse_host(&u.scheme, &authority[at.map_or(0, |i| i + 1)..])?;
            if let Some(i) = at {
                let userinfo = &authority[..i];
                if !valid_userinfo(userinfo) {
                    return Err("net/url: invalid userinfo".into());
                }
                u.user = Some(match userinfo.split_once(':') {
                    None => Userinfo { username: unescape(userinfo, Mode::UserPassword)?, password: None },
                    Some((a, b)) => Userinfo {
                        username: unescape(a, Mode::UserPassword)?,
                        password: Some(unescape(b, Mode::UserPassword)?),
                    },
                });
            }
            rest = r;
        } else if !u.scheme.is_empty() && rest.starts_with('/') {
            u.omit_host = true;
        }
        u.set_path(rest)?;
        Ok(u)
    }

    /// `setPath`: the path p is written as.
    pub fn set_path(&mut self, p: &str) -> Result<(), String> {
        self.path = unescape(p, Mode::Path)?;
        self.raw_path = if escape(&self.path, Mode::Path) == p { String::new() } else { p.to_string() };
        Ok(())
    }

    /// `setFragment`.
    fn set_fragment(&mut self, f: &str) -> Result<(), String> {
        self.fragment = unescape(f, Mode::Fragment)?;
        self.raw_fragment = if escape(&self.fragment, Mode::Fragment) == f { String::new() } else { f.to_string() };
        Ok(())
    }

    /// `EscapedPath`.
    pub fn escaped_path(&self) -> String {
        if !self.raw_path.is_empty()
            && valid_encoded_path(&self.raw_path)
            && unescape(&self.raw_path, Mode::Path).is_ok_and(|p| p == self.path)
        {
            return self.raw_path.clone();
        }
        if self.path == "*" {
            return "*".into();
        }
        escape(&self.path, Mode::Path)
    }

    /// `EscapedFragment`.
    pub fn escaped_fragment(&self) -> String {
        if !self.raw_fragment.is_empty()
            && valid_encoded_fragment(&self.raw_fragment)
            && unescape(&self.raw_fragment, Mode::Fragment).is_ok_and(|f| f == self.fragment)
        {
            return self.raw_fragment.clone();
        }
        escape(&self.fragment, Mode::Fragment)
    }

    /// Whether it names a user (`User != nil`).
    pub fn has_user(&self) -> bool {
        self.user.is_some()
    }

    /// `Hostname`.
    pub fn hostname(&self) -> String {
        split_host_port(&self.host).0.to_string()
    }

    /// `Port`.
    pub fn port(&self) -> String {
        split_host_port(&self.host).1.to_string()
    }

    /// `RequestURI`: the path and query a request for it asks.
    pub fn request_uri(&self) -> String {
        let mut r = self.opaque.clone();
        if r.is_empty() {
            r = self.escaped_path();
            if r.is_empty() {
                r = "/".into();
            }
        } else if r.starts_with("//") {
            r = format!("{}:{r}", self.scheme);
        }
        if self.force_query || !self.raw_query.is_empty() {
            r.push('?');
            r.push_str(&self.raw_query);
        }
        r
    }

    /// `String`.
    pub fn string(&self) -> String {
        let mut out = String::new();
        if !self.scheme.is_empty() {
            out.push_str(&self.scheme);
            out.push(':');
        }
        if !self.opaque.is_empty() {
            out.push_str(&self.opaque);
        } else {
            if (!self.scheme.is_empty() || !self.host.is_empty() || self.user.is_some())
                && !(self.omit_host && self.host.is_empty() && self.user.is_none())
            {
                if !self.host.is_empty() || !self.path.is_empty() || self.user.is_some() {
                    out.push_str("//");
                }
                if let Some(u) = &self.user {
                    out.push_str(&u.string());
                    out.push('@');
                }
                out.push_str(&escape(&self.host, Mode::Host));
            }
            let mut path = self.escaped_path();
            if self.omit_host && self.host.is_empty() && self.user.is_none() && path.starts_with("//") {
                out.push_str("%2F");
                path.remove(0);
            }
            if !path.is_empty() && !path.starts_with('/') && !self.host.is_empty() {
                out.push('/');
            }
            if out.is_empty() && path.split('/').next().unwrap_or("").contains(':') {
                out.push_str("./");
            }
            out.push_str(&path);
        }
        if self.force_query || !self.raw_query.is_empty() {
            out.push('?');
            out.push_str(&self.raw_query);
        }
        if !self.fragment.is_empty() {
            out.push('#');
            out.push_str(&self.escaped_fragment());
        }
        out
    }
}

/// `validEncoded`, for a fragment.
fn valid_encoded_fragment(s: &str) -> bool {
    s.bytes().all(|c| {
        matches!(
            c,
            b'!' | b'$'
                | b'&'
                | b'\''
                | b'('
                | b')'
                | b'*'
                | b'+'
                | b','
                | b';'
                | b'='
                | b':'
                | b'@'
                | b'['
                | b']'
                | b'%'
        ) || !should_escape(c, Mode::Fragment)
    })
}

/// `splitHostPort`: (host, port) as net/url splits them.
fn split_host_port(hostport: &str) -> (&str, &str) {
    let mut host = hostport;
    let mut port = "";
    if let Some(colon) = host.rfind(':')
        && valid_optional_port(&host[colon..])
    {
        port = &host[colon + 1..];
        host = &host[..colon];
    }
    if host.starts_with('[') && host.ends_with(']') {
        host = &host[1..host.len() - 1];
    }
    (host, port)
}

/// Go's `path.Clean`.
pub fn clean_path(p: &str) -> String {
    if p.is_empty() {
        return ".".into();
    }
    let rooted = p.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for seg in p.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if parts.last().is_some_and(|l| *l != "..") {
                    parts.pop();
                } else if !rooted {
                    parts.push("..");
                }
            }
            s => parts.push(s),
        }
    }
    let joined = parts.join("/");
    match (rooted, joined.is_empty()) {
        (true, _) => format!("/{joined}"),
        (false, true) => ".".into(),
        (false, false) => joined,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_as_go() {
        let u = Url::parse("https://Claude.AI:443/api/cb?a=1&b=2#x").unwrap();
        assert_eq!((u.scheme.as_str(), u.host.as_str(), u.path.as_str()), ("https", "Claude.AI:443", "/api/cb"));
        assert_eq!((u.hostname(), u.port()), ("Claude.AI".to_string(), "443".to_string()));
        assert_eq!(u.string(), "https://Claude.AI:443/api/cb?a=1&b=2#x");
        let u = Url::parse("http://[::1]:3000/cb").unwrap();
        assert_eq!(u.hostname(), "::1");
        let e = |s: &str| Url::parse(s).unwrap_err().to_string();
        assert_eq!(e("http://a b/"), r#"parse "http://a b/": invalid character " " in host name"#);
        assert_eq!(e("http://host:x/"), r#"parse "http://host:x/": invalid port ":x" after host"#);
        assert_eq!(e("http://h/%zz"), r#"parse "http://h/%zz": invalid URL escape "%zz""#);
        assert_eq!(e(":nope"), r#"parse ":nope": missing protocol scheme"#);
        assert_eq!(e("x\n"), r#"parse "x\n": net/url: invalid control character in URL"#);
        assert_eq!(e("http://[1.2.3.4]/"), r#"parse "http://[1.2.3.4]/": invalid IP-literal"#);
        assert!(Url::parse("a:b/c").unwrap().opaque == "b/c");
        let u = Url::parse("https://u:p@h/").unwrap();
        assert!(u.has_user());
        assert_eq!(u.string(), "https://u:p@h/");
    }

    #[test]
    fn queries_as_go() {
        let (q, bad) = parse_query("b=2&a=x+y&a=%7E&c&d=%zz&e;f=1");
        assert!(bad);
        assert_eq!(encode_query(&q), "a=x+y&a=~&b=2&c=");
        assert_eq!(query_escape("a b/c?d=é"), "a+b%2Fc%3Fd%3D%C3%A9");
    }

    #[test]
    fn cleans_as_go() {
        for (a, b) in [("/a/../b/./c//", "/b/c"), ("", "."), ("a/..", "."), ("/..", "/"), ("../x", "../x")] {
            assert_eq!(clean_path(a), b, "{a}");
        }
    }
}
