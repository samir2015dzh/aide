//! What the gateway needs of Go's net/url: `url.Parse` (what it accepts,
//! and its parts), `URL.String`, `Hostname`, `Port`, `ParseQuery`,
//! `Values.Encode` and `QueryEscape`. An agent product's redirect URI goes
//! back to it as Go's gateway writes it, and what Go refuses is refused.

use std::collections::BTreeMap;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Url {
    /// Lowercased, as Go keeps it.
    pub scheme: String,
    pub opaque: String,
    /// The userinfo as written ("" with `has_user` false for none).
    pub user: String,
    pub has_user: bool,
    /// The host and port as written (Go unescapes and escapes it again,
    /// which gives the same text for any host it accepts here).
    pub host: String,
    /// The path as written: what Go's EscapedPath gives back for one that
    /// is validly escaped.
    pub raw_path: String,
    /// The path unescaped.
    pub path: String,
    pub omit_host: bool,
    pub force_query: bool,
    pub raw_query: String,
    /// The fragment as written, and whether there was one.
    pub raw_fragment: String,
    pub fragment: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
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

/// `unescape`: None where Go errs.
fn unescape(s: &str, mode: Mode) -> Option<String> {
    let b = s.as_bytes();
    let mut i = 0;
    let mut n = 0;
    let mut has_plus = false;
    while i < b.len() {
        match b[i] {
            b'%' => {
                n += 1;
                if i + 2 >= b.len() || !ishex(b[i + 1]) || !ishex(b[i + 2]) {
                    return None;
                }
                if mode == Mode::Host && unhex(b[i + 1]) < 8 && &s[i..i + 3] != "%25" {
                    return None;
                }
                if mode == Mode::Zone {
                    let v = unhex(b[i + 1]) << 4 | unhex(b[i + 2]);
                    if &s[i..i + 3] != "%25" && v != b' ' && should_escape(v, Mode::Host) {
                        return None;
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
                    return None;
                }
                i += 1;
            }
        }
    }
    if n == 0 && !has_plus {
        return Some(s.to_string());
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
    Some(String::from_utf8_lossy(&out).into_owned())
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
pub(crate) fn query_escape(s: &str) -> String {
    escape(s, Mode::QueryComponent)
}

/// `url.QueryUnescape`.
pub(crate) fn query_unescape(s: &str) -> Option<String> {
    unescape(s, Mode::QueryComponent)
}

/// `url.ParseQuery`: the values, and whether any pair was refused (Go's
/// error; the others are kept).
pub(crate) fn parse_query(q: &str) -> (BTreeMap<String, Vec<String>>, bool) {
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
pub(crate) fn encode_query(v: &BTreeMap<String, Vec<String>>) -> String {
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
pub(crate) fn get<'a>(v: &'a BTreeMap<String, Vec<String>>, k: &str) -> &'a str {
    v.get(k).and_then(|x| x.first()).map(String::as_str).unwrap_or("")
}

fn valid_optional_port(p: &str) -> bool {
    if p.is_empty() {
        return true;
    }
    let Some(d) = p.strip_prefix(':') else { return false };
    d.bytes().all(|c| c.is_ascii_digit())
}

/// `parseHost`.
fn parse_host(host: &str) -> Option<String> {
    if host.starts_with('[') {
        let i = host.rfind(']')?;
        let colon_port = &host[i + 1..];
        if !valid_optional_port(colon_port) {
            return None;
        }
        let zone = host[..i].find("%25");
        if let Some(z) = zone {
            unescape(&host[..z], Mode::Host)?;
            unescape(&host[z..i], Mode::Zone)?;
            unescape(&host[i..], Mode::Host)?;
            return Some(host.to_string());
        }
    } else if let Some(i) = host.rfind(':')
        && !valid_optional_port(&host[i..])
    {
        return None;
    }
    unescape(host, Mode::Host)?;
    Some(host.to_string())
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

/// `getScheme`: (scheme, rest), None where Go errs.
fn get_scheme(raw: &str) -> Option<(&str, &str)> {
    for (i, c) in raw.bytes().enumerate() {
        if c.is_ascii_alphabetic() {
            continue;
        }
        if c.is_ascii_digit() || c == b'+' || c == b'-' || c == b'.' {
            if i == 0 {
                return Some(("", raw));
            }
            continue;
        }
        if c == b':' {
            if i == 0 {
                return None;
            }
            return Some((&raw[..i], &raw[i + 1..]));
        }
        return Some(("", raw));
    }
    Some(("", raw))
}

impl Url {
    /// `url.Parse`; None where it errs.
    pub(crate) fn parse(raw: &str) -> Option<Url> {
        let (rest, frag) = match raw.split_once('#') {
            Some((r, f)) => (r, Some(f)),
            None => (raw, None),
        };
        let mut u = Url::parse_rest(rest)?;
        if let Some(f) = frag {
            u.fragment = unescape(f, Mode::Fragment)?;
            u.raw_fragment = f.to_string();
        }
        Some(u)
    }

    fn parse_rest(raw: &str) -> Option<Url> {
        if raw.bytes().any(|c| c < 0x20 || c == 0x7f) {
            return None;
        }
        let mut u = Url::default();
        if raw == "*" {
            u.path = "*".into();
            u.raw_path = "*".into();
            return Some(u);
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
                return Some(u);
            }
            let seg = rest.split('/').next().unwrap_or("");
            if seg.contains(':') {
                return None;
            }
        }
        if (!u.scheme.is_empty() || !rest.starts_with("///")) && rest.starts_with("//") {
            let after = &rest[2..];
            let (authority, r) = match after.find('/') {
                Some(i) => (&after[..i], &after[i..]),
                None => (after, ""),
            };
            match authority.rfind('@') {
                None => u.host = parse_host(authority)?,
                Some(i) => {
                    let userinfo = &authority[..i];
                    if !valid_userinfo(userinfo) {
                        return None;
                    }
                    match userinfo.split_once(':') {
                        None => {
                            unescape(userinfo, Mode::UserPassword)?;
                        }
                        Some((a, b)) => {
                            unescape(a, Mode::UserPassword)?;
                            unescape(b, Mode::UserPassword)?;
                        }
                    }
                    u.user = userinfo.to_string();
                    u.has_user = true;
                    u.host = parse_host(&authority[i + 1..])?;
                }
            }
            rest = r;
        } else if !u.scheme.is_empty() && rest.starts_with('/') {
            u.omit_host = true;
        }
        u.path = unescape(rest, Mode::Path)?;
        u.raw_path = rest.to_string();
        Some(u)
    }

    /// `Hostname`.
    pub(crate) fn hostname(&self) -> String {
        let (h, _) = split_host_port(&self.host);
        h.strip_prefix('[').and_then(|x| x.strip_suffix(']')).unwrap_or(h).to_string()
    }

    /// `Port`.
    pub(crate) fn port(&self) -> String {
        split_host_port(&self.host).1.to_string()
    }

    /// `String`.
    pub(crate) fn string(&self) -> String {
        let mut out = String::new();
        if !self.scheme.is_empty() {
            out.push_str(&self.scheme);
            out.push(':');
        }
        if !self.opaque.is_empty() {
            out.push_str(&self.opaque);
        } else {
            if !self.scheme.is_empty() || !self.host.is_empty() || self.has_user {
                if self.omit_host && self.host.is_empty() && !self.has_user {
                    // no authority
                } else {
                    if !self.host.is_empty() || !self.path.is_empty() || self.has_user {
                        out.push_str("//");
                    }
                    if self.has_user {
                        out.push_str(&self.user);
                        out.push('@');
                    }
                    out.push_str(&self.host);
                }
            }
            let path = &self.raw_path;
            if !path.is_empty() && !path.starts_with('/') && !self.host.is_empty() {
                out.push('/');
            }
            if out.is_empty() {
                let seg = path.split('/').next().unwrap_or("");
                if seg.contains(':') {
                    out.push_str("./");
                }
            }
            out.push_str(path);
        }
        if self.force_query || !self.raw_query.is_empty() {
            out.push('?');
            out.push_str(&self.raw_query);
        }
        if !self.fragment.is_empty() {
            out.push('#');
            out.push_str(&self.raw_fragment);
        }
        out
    }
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
pub(crate) fn clean_path(p: &str) -> String {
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
        assert!(Url::parse("http://a b/").is_none());
        assert!(Url::parse("http://host:x/").is_none());
        assert!(Url::parse("http://h/%zz").is_none());
        assert!(Url::parse(":nope").is_none());
        assert!(Url::parse("a:b/c").unwrap().opaque == "b/c");
        assert_eq!(Url::parse("x\n").map(|_| ()), None);
        let u = Url::parse("https://u:p@h/").unwrap();
        assert!(u.has_user);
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
