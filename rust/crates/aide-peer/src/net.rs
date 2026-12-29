//! The way out to a relay, as Go's `http.DefaultTransport` takes it: through
//! the proxy the environment names, trusting the system's roots. Failures
//! are in Go's words.

use std::io;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use aide_base::proxy::Proxy;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::relayconn::BoxIo;

fn timed_out(what: String) -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, what)
}

/// host:port as a dial takes it.
fn joined(host: &str, port: u16) -> String {
    if host.contains(':') { format!("[{host}]:{port}") } else { format!("{host}:{port}") }
}

/// Dials host's addresses in turn; the first one's failure is told.
async fn tcp(host: &str, port: u16) -> io::Result<TcpStream> {
    let lost = |e: io::Error| io::Error::new(e.kind(), format!("dial tcp: lookup {host}: no such host"));
    let dial = async {
        let mut first = None;
        for at in tokio::net::lookup_host((host, port)).await.map_err(lost)? {
            match TcpStream::connect(at).await {
                Ok(tcp) => return Ok(tcp),
                Err(e) => {
                    first.get_or_insert(io::Error::new(e.kind(), format!("dial tcp {at}: connect: {}", said(&e))))
                }
            };
        }
        Err(first.unwrap_or_else(|| lost(io::ErrorKind::NotFound.into())))
    };
    let dial = tokio::time::timeout(Duration::from_secs(5), dial).await;
    let tcp = dial.map_err(|_| timed_out(format!("dial tcp {}: i/o timeout", joined(host, port))))??;
    let _ = tcp.set_nodelay(true);
    Ok(tcp)
}

/// The system's error as Go says it, where Rust does otherwise.
fn said(e: &io::Error) -> String {
    match e.kind() {
        io::ErrorKind::ConnectionRefused if cfg!(unix) => "connection refused".into(),
        io::ErrorKind::NetworkUnreachable if cfg!(unix) => "network is unreachable".into(),
        io::ErrorKind::HostUnreachable if cfg!(unix) => "no route to host".into(),
        _ => e.to_string(),
    }
}

/// A failed TLS handshake.
fn untrusted(e: io::Error) -> io::Error {
    let why = match e.get_ref().and_then(|e| e.downcast_ref::<rustls::Error>()) {
        Some(rustls::Error::InvalidCertificate(rustls::CertificateError::UnknownIssuer)) => {
            "failed to verify certificate: x509: certificate signed by unknown authority".into()
        }
        Some(e) => e.to_string(),
        None => return e,
    };
    io::Error::new(e.kind(), format!("tls: {why}"))
}

/// A connection to host, TLS or not. Through a proxy both are tunnels
/// (CONNECT): Go asks a proxy for a plain http URL whole instead, and a
/// proxy that refuses to CONNECT there refuses this.
pub(crate) async fn connect(tls: bool, host: &str, port: u16) -> io::Result<BoxIo> {
    let tcp = match aide_base::proxy::for_host(tls, host, port) {
        None => tcp(host, port).await?,
        Some(p) => {
            let proxied = tcp(&p.host, p.port).await;
            let proxied = proxied.map_err(|e| io::Error::new(e.kind(), format!("proxyconnect tcp: {e}")))?;
            tunnel(proxied, &joined(host, port), &p).await?
        }
    };
    if !tls {
        return Ok(Box::new(tcp));
    }
    let name = rustls::pki_types::ServerName::try_from(host.to_string()).map_err(io::Error::other)?;
    let shake = tokio_rustls::TlsConnector::from(tls_config()?).connect(name, tcp);
    let tls = tokio::time::timeout(Duration::from_secs(5), shake)
        .await
        .map_err(|_| timed_out("net/http: TLS handshake timeout".into()))?
        .map_err(untrusted)?;
    Ok(Box::new(tls))
}

/// Asks the proxy for a tunnel to target.
async fn tunnel(mut tcp: TcpStream, target: &str, p: &Proxy) -> io::Result<TcpStream> {
    let auth = p.auth.as_ref().map(|a| format!("Proxy-Authorization: {a}\r\n")).unwrap_or_default();
    let ask = format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\nUser-Agent: Go-http-client/1.1\r\n{auth}\r\n");
    tcp.write_all(ask.as_bytes()).await?;
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() > 64 << 10 {
            return Err(io::Error::other("header too long"));
        }
        head.push(tcp.read_u8().await?);
    }
    let head = String::from_utf8_lossy(&head);
    let status = head.lines().next().unwrap_or_default().split_once(' ').map(|(_, s)| s).unwrap_or_default();
    match status.split_once(' ') {
        _ if status.starts_with("200") => Ok(tcp),
        Some((_, text)) => Err(io::Error::other(text.to_string())),
        None => Err(io::Error::other("unknown status code")),
    }
}

/// Mozilla's roots, and the system's where they are files.
fn tls_config() -> io::Result<Arc<rustls::ClientConfig>> {
    use rustls::pki_types::{CertificateDer, pem::PemObject};
    static KEPT: OnceLock<Arc<rustls::ClientConfig>> = OnceLock::new();
    if let Some(cfg) = KEPT.get() {
        return Ok(cfg.clone());
    }
    let mut roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
    let certs = |f: &String| CertificateDer::pem_file_iter(f).map(|c| c.flatten().collect::<Vec<_>>()).ok();
    if let Some(certs) = aide_base::proxy::root_files().iter().filter_map(certs).find(|c| !c.is_empty()) {
        roots.add_parsable_certificates(certs);
    }
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let cfg = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(io::Error::other)?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(KEPT.get_or_init(|| Arc::new(cfg)).clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tunnel asked for as Go asks, with the proxy's user; and a refusal
    /// in the proxy's words.
    #[tokio::test]
    async fn through_a_proxy() {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = l.local_addr().unwrap();
        for (answer, want) in [
            ("HTTP/1.1 200 Connection established\r\n\r\nhi", Ok("hi".to_string())),
            ("HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n", Err("Forbidden".to_string())),
        ] {
            let p = Proxy { host: at.ip().to_string(), port: at.port(), auth: Some("Basic YTpi".into()) };
            let ask = async {
                let mut c = tunnel(tcp(&p.host, p.port).await.unwrap(), "relay.example:443", &p).await?;
                let mut b = String::new();
                c.read_to_string(&mut b).await?;
                Ok(b)
            };
            let serve = async {
                let (mut c, _) = l.accept().await.unwrap();
                let mut asked = vec![0; 4096];
                let n = c.read(&mut asked).await.unwrap();
                c.write_all(answer.as_bytes()).await.unwrap();
                String::from_utf8_lossy(&asked[..n]).into_owned()
            };
            let (got, asked) = tokio::join!(ask, serve);
            assert_eq!(got.map_err(|e: io::Error| e.to_string()), want);
            let want = "CONNECT relay.example:443 HTTP/1.1\r\nHost: relay.example:443\r\n\
                        User-Agent: Go-http-client/1.1\r\nProxy-Authorization: Basic YTpi\r\n\r\n";
            assert_eq!(asked, want);
        }
    }
}
