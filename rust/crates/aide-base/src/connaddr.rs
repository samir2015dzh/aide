//! `internal/connaddr`: connection addresses such as
//! "relay.example.com/o_7k3m9x2q…", a relay URL plus the owner id that
//! agents and machines pin as their trust anchor, and the server a
//! command or app is pointed at. (`Discover`, which asks the server, is
//! with the HTTP clients.)

use crate::brandenv;
use crate::goquote::quote;
use crate::gourl::Url;

/// `ErrNoServer`.
pub const ERR_NO_SERVER: &str = "which server? give your server's address (relay.example.com) or a connection address (relay.example.com/o_…), or set $AIDE_SERVER";

/// `DiscoveryPath`: where a server says where its relay is.
pub const DISCOVERY_PATH: &str = "/.well-known/aide.json";

fn with_scheme(s: &str) -> String {
    let s = s.trim();
    if s.contains("://") { s.to_string() } else { format!("https://{s}") }
}

/// `Parse`: the relay URL and the owner id of a connection address.
pub fn parse(s: &str) -> Result<(String, String), String> {
    let s = with_scheme(s);
    let mut u = Url::parse(&s).map_err(|e| e.to_string())?;
    if u.scheme != "https" && u.scheme != "http" {
        return Err(format!("unsupported scheme {}", quote(&u.scheme)));
    }
    if u.host.is_empty() {
        return Err(format!("connection address has no host: {}", quote(&s)));
    }
    let path = u.path.trim_matches('/').to_string();
    let i = path.rfind('/');
    let owner = &path[i.map_or(0, |i| i + 1)..];
    if !owner.starts_with("o_") || owner.len() != 26 {
        return Err(format!("connection address must end with the owner id (o_…): {}", quote(&s)));
    }
    let owner = owner.to_string();
    // Go sets Path alone: RawPath, kept from the parse, counts only while
    // it still spells the new path.
    u.path = format!("/{}", &path[..i.unwrap_or(0)]);
    u.raw_query.clear();
    u.fragment.clear();
    u.raw_fragment.clear();
    let url = u.string();
    Ok((url.strip_suffix('/').unwrap_or(&url).to_string(), owner))
}

/// `ParseAny`: a connection address, or a bare hosted-center URL (its
/// owner id "": it is learned, and checked with a verification code, while
/// pairing).
pub fn parse_any(s: &str) -> Result<(String, String), String> {
    if let Ok(r) = parse(s) {
        return Ok(r);
    }
    let s = with_scheme(s);
    let mut u = Url::parse(&s).map_err(|e| e.to_string())?;
    if u.scheme != "https" && u.scheme != "http" || u.host.is_empty() {
        return Err(format!("not a center URL or connection address: {}", quote(&s)));
    }
    u.raw_query.clear();
    u.fragment.clear();
    u.raw_fragment.clear();
    let url = u.string();
    Ok((url.strip_suffix('/').unwrap_or(&url).to_string(), String::new()))
}

/// `Format`: the address; https is implied.
pub fn format(relay_url: &str, owner_id: &str) -> String {
    let r = relay_url.strip_suffix('/').unwrap_or(relay_url);
    format!("{}/{owner_id}", r.strip_prefix("https://").unwrap_or(r))
}

/// `Center`: the center a command is pointed at: arg, else AIDE_CENTER,
/// else the server (`Server`).
pub fn center(arg: &str) -> String {
    let arg = arg.trim();
    if !arg.is_empty() {
        return arg.into();
    }
    let env = brandenv::get("CENTER");
    if !env.trim().is_empty() {
        return env.trim().into();
    }
    server("")
}

/// `net.SplitHostPort`'s host, where it splits (the port may be empty).
fn split_host(hostport: &str) -> Option<&str> {
    let i = hostport.rfind(':')?;
    let (host, j, k) = if hostport.starts_with('[') {
        let end = hostport.find(']')?;
        if end + 1 != i {
            return None;
        }
        (&hostport[1..end], 1, end + 1)
    } else {
        let host = &hostport[..i];
        if host.contains(':') {
            return None;
        }
        (host, 0, 0)
    };
    if hostport[j..].contains('[') || hostport[k..].contains(']') {
        return None;
    }
    Some(host)
}

/// `Server`: the server a command or app is pointed at, as a URL: arg,
/// else AIDE_SERVER; "" for none. A bare address is https, but an IP
/// address's is plain HTTP (a server reached by its address has no
/// certificate: they are for domain names); a connection address gives
/// its relay.
pub fn server(arg: &str) -> String {
    for s in [arg.to_string(), brandenv::get("SERVER")] {
        let mut s = s.trim().to_string();
        if s.is_empty() {
            continue;
        }
        if !s.contains("://") {
            let mut host = s.split('/').next().unwrap_or("");
            if let Some(h) = split_host(host) {
                host = h;
            }
            let bare = host.trim_start_matches('[').trim_end_matches(']');
            s = if crate::netip::parse_ip(bare).is_some() { format!("http://{s}") } else { format!("https://{s}") };
        }
        if let Ok((relay, _)) = parse(&s) {
            return relay;
        }
        return s.strip_suffix('/').unwrap_or(&s).to_string();
    }
    String::new()
}
