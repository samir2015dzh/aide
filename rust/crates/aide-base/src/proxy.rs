//! The proxy the environment names, as Go's net/http reads it
//! (`http.ProxyFromEnvironment`).

use std::net::IpAddr;

use base64::Engine;

use crate::gourl::Url;

/// How a proxy is spoken to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Http,
    /// As Http, over TLS.
    Https,
    /// SOCKS 5, which looks names up itself ("socks5" as "socks5h").
    Socks5,
}

/// A proxy the environment names.
#[derive(Clone, Debug, PartialEq)]
pub struct Proxy {
    pub kind: Kind,
    pub host: String,
    pub port: u16,
    /// The proxy URL's user and password.
    pub user: Option<(String, String)>,
}

impl Proxy {
    /// `Proxy-Authorization` for an HTTP proxy, from the URL's user.
    pub fn auth(&self) -> Option<String> {
        let (user, password) = self.user.as_ref()?;
        Some(format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{user}:{password}"))))
    }

    /// The proxy a variable's value names: a URL, or a host (and port)
    /// alone, which is an http one.
    pub fn parse(raw: &str) -> Option<Proxy> {
        let p = Url::parse(&if raw.contains("://") { raw.into() } else { format!("http://{raw}") }).ok()?;
        let (kind, port) = match p.scheme.as_str() {
            "http" => (Kind::Http, 80),
            "https" => (Kind::Https, 443),
            "socks5" | "socks5h" => (Kind::Socks5, 1080),
            _ => return None,
        };
        let user = p.user.as_ref().map(|u| (u.username.clone(), u.password.clone().unwrap_or_default()));
        Some(Proxy { kind, host: p.hostname(), port: p.port().parse().unwrap_or(port), user })
    }
}

/// `http.ProxyFromEnvironment`: HTTPS_PROXY for https, HTTP_PROXY for http
/// (upper or lower case), unless NO_PROXY covers the host; never for this
/// computer's own addresses.
pub fn for_host(https: bool, host: &str, port: u16) -> Option<Proxy> {
    let env =
        |k: &str| [k.to_uppercase(), k.into()].iter().find_map(|k| std::env::var(k).ok().filter(|v| !v.is_empty()));
    let raw = env(if https { "https_proxy" } else { "http_proxy" })?;
    let host = host.to_lowercase();
    if host == "localhost" || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback()) {
        return None;
    }
    if env("no_proxy").is_some_and(|no| excepted(&no, &host, port)) {
        return None;
    }
    Proxy::parse(&raw)
}

/// Whether NO_PROXY covers host at port: "*", a name and its subdomains
/// (".name" and "*.name" only the latter), an address, or a range of them.
fn excepted(list: &str, host: &str, port: u16) -> bool {
    let ip = host.parse::<IpAddr>().ok();
    list.split(',').map(|e| e.trim().to_lowercase()).filter(|e| !e.is_empty()).any(|e| {
        if e == "*" {
            return true;
        }
        if let Some((net, bits)) = e.split_once('/')
            && let (Ok(net), Ok(bits)) = (net.parse(), bits.parse())
        {
            return ip.is_some_and(|ip| within(ip, net, bits));
        }
        let (name, at) = match e.rsplit_once(':') {
            Some((n, p)) if !n.contains(':') || n.ends_with(']') => (n, p),
            _ => (e.as_str(), ""),
        };
        if !at.is_empty() && at != port.to_string() {
            return false;
        }
        let name = name.trim_matches(['[', ']']);
        if let (Some(ip), Ok(it)) = (ip, name.parse::<IpAddr>()) {
            return ip == it;
        }
        let name = name.strip_prefix('*').filter(|n| n.starts_with('.')).unwrap_or(name);
        match name.strip_prefix('.') {
            Some(_) => host.ends_with(name),
            None => host == name || host.ends_with(&format!(".{name}")),
        }
    })
}

/// Whether ip is in net/bits.
fn within(ip: IpAddr, net: IpAddr, bits: u32) -> bool {
    match (ip, net) {
        (IpAddr::V4(ip), IpAddr::V4(net)) if bits <= 32 => {
            (u32::from(ip) ^ u32::from(net)).checked_shr(32 - bits).unwrap_or(0) == 0
        }
        (IpAddr::V6(ip), IpAddr::V6(net)) if bits <= 128 => {
            (u128::from(ip) ^ u128::from(net)).checked_shr(128 - bits).unwrap_or(0) == 0
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_proxy_lists() {
        for (list, host, port, want) in [
            ("*", "a.example", 443, true),
            ("example.com", "example.com", 443, true),
            ("example.com", "x.example.com", 443, true),
            ("example.com", "notexample.com", 443, false),
            (".example.com", "example.com", 443, false),
            (".example.com", "x.example.com", 443, true),
            ("*.example.com", "x.example.com", 443, true),
            ("other.com, example.org:8080", "example.org", 443, false),
            ("example.org:443", "example.org", 443, true),
            ("10.0.0.0/8, 192.168.1.1", "10.9.8.7", 443, true),
            ("10.0.0.0/8, 192.168.1.1", "192.168.1.1", 443, true),
            ("10.0.0.0/8, 192.168.1.1", "11.0.0.1", 443, false),
            ("0.0.0.0/0", "11.0.0.1", 443, true),
            ("fd00::/8,[::2]:443", "fd12::1", 443, true),
            ("fd00::/8,[::2]:443", "::2", 443, true),
        ] {
            assert_eq!(excepted(list, host, port), want, "{list:?} {host}:{port}");
        }
    }

    #[test]
    fn proxies() {
        let p = |kind, host: &str, port, user: Option<(&str, &str)>| {
            Some(Proxy { kind, host: host.into(), port, user: user.map(|(u, p)| (u.into(), p.into())) })
        };
        for (raw, want) in [
            ("proxy.example:3128", p(Kind::Http, "proxy.example", 3128, None)),
            ("http://a:b%20c@proxy.example", p(Kind::Http, "proxy.example", 80, Some(("a", "b c")))),
            ("https://proxy.example", p(Kind::Https, "proxy.example", 443, None)),
            ("socks5://a@[::1]", p(Kind::Socks5, "::1", 1080, Some(("a", "")))),
            ("socks5h://proxy.example:9", p(Kind::Socks5, "proxy.example", 9, None)),
            ("ftp://proxy.example", None),
        ] {
            assert_eq!(Proxy::parse(raw), want, "{raw}");
        }
        assert_eq!(Proxy::parse("http://a:b@x").unwrap().auth().as_deref(), Some("Basic YTpi"));
    }
}
