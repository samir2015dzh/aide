//! The way out to the web, as Go's `http.DefaultTransport` takes it: through
//! the proxy the environment names, trusting what the system trusts.
//! Failures are in Go's words.

mod proxied;
mod roots;

use std::io;
use std::time::Duration;

use aide_base::proxy::{Kind, Proxy};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;

pub use roots::client_config;

/// A connection: TCP, or TLS over it, through a proxy or not.
pub trait Io: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Io for T {}
pub type BoxIo = Box<dyn Io>;

/// A connection to host for one https request, or an http one; whichever
/// proxy stands between. A plain http request through an HTTP proxy is asked
/// of the proxy itself, by its whole URL: then the proxy comes with it, for
/// its `Proxy-Authorization`. `timeout` is for the dial and the proxy's
/// tunnel, and again for the TLS handshake.
pub async fn for_request(tls: bool, host: &str, port: u16, timeout: Duration) -> io::Result<(BoxIo, Option<Proxy>)> {
    match aide_base::proxy::for_host(tls, host, port) {
        Some(p) if !tls && p.kind != Kind::Socks5 => {
            let io = within(timeout, host, port, proxied::reach(&p)).await?;
            Ok((io, Some(p)))
        }
        p => Ok((through(p, tls, host, port, timeout).await?, None)),
    }
}

/// A connection to host, TLS or not. Through an HTTP proxy both are tunnels
/// (CONNECT), for what is no single request, as a WebSocket: Go asks a proxy
/// for a plain http URL whole there too, and a proxy that refuses to CONNECT
/// for http refuses this.
pub async fn connect(tls: bool, host: &str, port: u16, timeout: Duration) -> io::Result<BoxIo> {
    through(aide_base::proxy::for_host(tls, host, port), tls, host, port, timeout).await
}

async fn through(p: Option<Proxy>, tls: bool, host: &str, port: u16, timeout: Duration) -> io::Result<BoxIo> {
    let dial = async {
        match &p {
            None => Ok(Box::new(tcp(host, port).await?) as BoxIo),
            Some(p) => proxied::tunnel(p, host, port).await,
        }
    };
    let io = within(timeout, host, port, dial).await?;
    if !tls {
        return Ok(io);
    }
    tokio::time::timeout(timeout, handshake(io, host))
        .await
        .map_err(|_| timed_out("net/http: TLS handshake timeout".into()))?
}

async fn within<T>(
    timeout: Duration,
    host: &str,
    port: u16,
    dial: impl Future<Output = io::Result<T>>,
) -> io::Result<T> {
    let timed = tokio::time::timeout(timeout, dial).await;
    timed.map_err(|_| timed_out(format!("dial tcp {}: i/o timeout", host_port(host, port))))?
}

/// TLS over io, to host.
async fn handshake(io: BoxIo, host: &str) -> io::Result<BoxIo> {
    let name = rustls::pki_types::ServerName::try_from(host.to_string()).map_err(io::Error::other)?;
    let tls = tokio_rustls::TlsConnector::from(client_config()?).connect(name, io).await;
    Ok(Box::new(tls.map_err(untrusted)?))
}

fn timed_out(what: String) -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, what)
}

/// host:port as a dial takes it.
fn host_port(host: &str, port: u16) -> String {
    if host.contains(':') { format!("[{host}]:{port}") } else { format!("{host}:{port}") }
}

/// Dials host's addresses in turn; the first one's failure is told.
async fn tcp(host: &str, port: u16) -> io::Result<TcpStream> {
    let lost = |e: io::Error| io::Error::new(e.kind(), format!("dial tcp: lookup {host}: no such host"));
    let mut first = None;
    for at in tokio::net::lookup_host((host, port)).await.map_err(lost)? {
        match TcpStream::connect(at).await {
            Ok(tcp) => {
                let _ = tcp.set_nodelay(true);
                return Ok(tcp);
            }
            Err(e) => {
                first.get_or_insert(io::Error::new(e.kind(), format!("dial tcp {at}: connect: {}", said(&e))));
            }
        }
    }
    Err(first.unwrap_or_else(|| lost(io::ErrorKind::NotFound.into())))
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

#[cfg(test)]
mod tests;
