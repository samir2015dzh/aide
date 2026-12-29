//! Connections through a proxy: an HTTP one's tunnels (CONNECT), and SOCKS 5
//! (net/http's socks_bundle.go).

use std::io;
use std::net::IpAddr;

use aide_base::proxy::{Kind, Proxy};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::{BoxIo, handshake, host_port, tcp};

/// A connection to the proxy itself.
pub(crate) async fn reach(p: &Proxy) -> io::Result<BoxIo> {
    let failed = |e: io::Error| io::Error::new(e.kind(), format!("proxyconnect tcp: {e}"));
    let io = Box::new(tcp(&p.host, p.port).await.map_err(failed)?);
    if p.kind == Kind::Https { handshake(io, &p.host).await.map_err(failed) } else { Ok(io) }
}

/// A connection through the proxy to host.
pub(crate) async fn tunnel(p: &Proxy, host: &str, port: u16) -> io::Result<BoxIo> {
    let mut io = reach(p).await?;
    if p.kind == Kind::Socks5 {
        let told = |e: io::Error| {
            let (from, to) = (host_port(&p.host, p.port), host_port(host, port));
            io::Error::new(e.kind(), format!("socks connect tcp {from}->{to}: {e}"))
        };
        socks5(&mut io, host, port, p.user.as_ref()).await.map_err(told)?;
    } else {
        connect(&mut io, &host_port(host, port), p.auth()).await?;
    }
    Ok(io)
}

/// Asks an HTTP proxy for a tunnel to target.
async fn connect(io: &mut BoxIo, target: &str, auth: Option<String>) -> io::Result<()> {
    let auth = auth.map(|a| format!("Proxy-Authorization: {a}\r\n")).unwrap_or_default();
    let ask = format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\nUser-Agent: Go-http-client/1.1\r\n{auth}\r\n");
    io.write_all(ask.as_bytes()).await?;
    let mut head = Vec::new();
    // A byte at a time: what follows the answer is the target's.
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() > 64 << 10 {
            return Err(io::Error::other("header too long"));
        }
        head.push(io.read_u8().await?);
    }
    let head = String::from_utf8_lossy(&head);
    let status = head.lines().next().unwrap_or_default().split_once(' ').map(|(_, s)| s).unwrap_or_default();
    match status.split_once(' ') {
        _ if status.starts_with("200") => Ok(()),
        Some((_, text)) => Err(io::Error::other(text.to_string())),
        None => Err(io::Error::other("unknown status code")),
    }
}

/// Has a SOCKS 5 proxy connect to host, which it looks up itself.
async fn socks5(io: &mut BoxIo, host: &str, port: u16, user: Option<&(String, String)>) -> io::Result<()> {
    const NONE: u8 = 0;
    const PASSWORD: u8 = 2;
    let version = |v: u8| match v {
        5 => Ok(()),
        v => Err(io::Error::other(format!("unexpected protocol version {v}"))),
    };
    io.write_all(if user.is_some() { &[5, 2, NONE, PASSWORD] } else { &[5, 1, NONE] }).await?;
    let mut b = [0; 2];
    io.read_exact(&mut b).await?;
    version(b[0])?;
    match (b[1], user) {
        (0xff, _) => return Err(io::Error::other("no acceptable authentication methods")),
        (PASSWORD, Some((user, password))) => {
            if user.is_empty() || user.len() > 255 || password.len() > 255 {
                return Err(io::Error::other("invalid username/password"));
            }
            let mut ask = vec![1, user.len() as u8];
            ask.extend_from_slice(user.as_bytes());
            ask.push(password.len() as u8);
            ask.extend_from_slice(password.as_bytes());
            io.write_all(&ask).await?;
            io.read_exact(&mut b).await?;
            if b[0] != 1 {
                return Err(io::Error::other("invalid username/password version"));
            }
            if b[1] != 0 {
                return Err(io::Error::other("username/password authentication failed"));
            }
        }
        (NONE, _) | (_, None) => {}
        (m, _) => return Err(io::Error::other(format!("unsupported authentication method {m}"))),
    }

    let mut ask = vec![5, 1, 0];
    match host.parse::<IpAddr>().map(|ip| ip.to_canonical()) {
        Ok(IpAddr::V4(ip)) => {
            ask.push(1);
            ask.extend_from_slice(&ip.octets());
        }
        Ok(IpAddr::V6(ip)) => {
            ask.push(4);
            ask.extend_from_slice(&ip.octets());
        }
        Err(_) if host.len() > 255 => return Err(io::Error::other("FQDN too long")),
        Err(_) => {
            ask.extend_from_slice(&[3, host.len() as u8]);
            ask.extend_from_slice(host.as_bytes());
        }
    }
    ask.extend_from_slice(&port.to_be_bytes());
    io.write_all(&ask).await?;
    let mut b = [0; 4];
    io.read_exact(&mut b).await?;
    version(b[0])?;
    let why = match b[1] {
        0 => "",
        1 => "general SOCKS server failure",
        2 => "connection not allowed by ruleset",
        3 => "network unreachable",
        4 => "host unreachable",
        5 => "connection refused",
        6 => "TTL expired",
        7 => "command not supported",
        8 => "address type not supported",
        n => &format!("unknown code: {n}"),
    };
    if !why.is_empty() {
        return Err(io::Error::other(format!("unknown error {why}")));
    }
    if b[2] != 0 {
        return Err(io::Error::other("non-zero reserved field"));
    }
    // The address it dialed from, which nothing here needs.
    let len = match b[3] {
        1 => 4,
        4 => 16,
        3 => io.read_u8().await? as usize,
        t => return Err(io::Error::other(format!("unknown address type {t}"))),
    };
    io.read_exact(&mut vec![0; len + 2]).await?;
    Ok(())
}
