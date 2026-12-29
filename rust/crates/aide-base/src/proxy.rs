//! What the environment says of the way out to the web, as Go's net/http
//! and crypto/x509 read it: the proxy (`http.ProxyFromEnvironment`) and the
//! system's root certificates.

use std::net::IpAddr;

use base64::Engine;

use crate::gourl::Url;

/// A proxy the environment names.
#[derive(Clone, Debug, PartialEq)]
pub struct Proxy {
    pub host: String,
    pub port: u16,
    /// `Proxy-Authorization`, from the proxy URL's user.
    pub auth: Option<String>,
}

/// `http.ProxyFromEnvironment`: HTTPS_PROXY for https, HTTP_PROXY for http
/// (upper or lower case), unless NO_PROXY covers the host; never for this
/// computer's own addresses. Only http:// proxies are used here.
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
    let p = Url::parse(&if raw.contains("://") { raw } else { format!("http://{raw}") }).ok()?;
    if p.scheme != "http" {
        return None;
    }
    let auth = p.user.as_ref().map(|u| {
        let pair = format!("{}:{}", u.username, u.password.as_deref().unwrap_or_default());
        format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(pair))
    });
    Some(Proxy { host: p.hostname(), port: p.port().parse().unwrap_or(80), auth })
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

/// The files the system's root certificates may be in, the first that has
/// any being the one: `SSL_CERT_FILE`, or the bundles Go looks for on Linux
/// and the BSDs.
pub fn root_files() -> Vec<String> {
    if let Some(f) = std::env::var("SSL_CERT_FILE").ok().filter(|f| !f.is_empty()) {
        return vec![f];
    }
    [
        "/etc/ssl/certs/ca-certificates.crt",
        "/etc/pki/tls/certs/ca-bundle.crt",
        "/etc/ssl/ca-bundle.pem",
        "/etc/pki/tls/cacert.pem",
        "/etc/pki/ca-trust/extracted/pem/tls-ca-bundle.pem",
        "/etc/ssl/cert.pem",
        "/usr/local/etc/ssl/cert.pem",
    ]
    .map(String::from)
    .into()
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
}
