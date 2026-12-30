//! Fetching without reaching private networks (`guardedClient`): every
//! address dialled is checked (no DNS rebinding), redirects are not
//! followed, and the whole exchange takes at most 5 seconds. Errors read as
//! Go's net/http writes them.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;

use bytes::Bytes;
use http::{HeaderMap, Method, Request, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper_util::rt::TokioIo;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;

use crate::gateway::{prefix_contains, unmap};
use crate::gourl::Url;

pub(crate) const TIMEOUT: Duration = Duration::from_secs(5);

/// Which addresses a fetch may connect to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Allowed {
    /// Public addresses only (`safeHTTPClient`).
    Public,
    /// Public or tailnet ones (`doorbellHTTPClient`, 工单 #229).
    Doorbell,
    /// Any (tests: `AIDE_MCP_LOCAL_WEBHOOKS=1`).
    Any,
}

/// What stopped a fetch, as `ringFailure` tells the errors apart.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// The dial was refused for its address (`refusedAddr`).
    Refused(IpAddr),
    /// The name did not resolve (`net.DNSError`).
    Dns(String),
    /// The certificate was not trusted: why, as `certReason` says it.
    Cert(String),
    /// A redirect (`errRedirect`), with its status.
    Redirect(u16),
    /// Nothing takes connections on the port (`ECONNREFUSED`).
    ConnRefused,
    /// No answer in time.
    Timeout,
    Other,
}

/// A failed fetch: Go's error text, and what kind of failure it was.
#[derive(Clone, Debug)]
pub(crate) struct FetchError {
    pub kind: Kind,
    pub msg: String,
}

impl std::fmt::Display for FetchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.msg)
    }
}

fn ferr(kind: Kind, msg: String) -> FetchError {
    FetchError { kind, msg }
}

pub(crate) struct Fetched {
    pub status: StatusCode,
    pub headers: HeaderMap,
    /// At most the limit asked for, and one byte more.
    pub body: Bytes,
}

fn v4(a: u8, b: u8, c: u8, d: u8) -> IpAddr {
    IpAddr::V4(Ipv4Addr::new(a, b, c, d))
}

fn v6(segs: [u16; 8]) -> IpAddr {
    IpAddr::V6(Ipv6Addr::from(segs))
}

/// `publicAddr`.
pub(crate) fn public_addr(ip: IpAddr) -> bool {
    let ip = unmap(ip);
    if !global_unicast(ip) || private(ip) || ip.is_loopback() || link_local_unicast(ip) {
        return false;
    }
    let blocks: [(IpAddr, u8); 10] = [
        (v4(100, 64, 0, 0), 10),
        (v6([0x64, 0xff9b, 0, 0, 0, 0, 0, 0]), 96),
        (v6([0x64, 0xff9b, 1, 0, 0, 0, 0, 0]), 48),
        (v4(0, 0, 0, 0), 8),
        (v4(192, 0, 0, 0), 24),
        (v4(198, 18, 0, 0), 15),
        (v4(240, 0, 0, 0), 4),
        (v6([0; 8]), 96),
        (v6([0x100, 0, 0, 0, 0, 0, 0, 0]), 64),
        (v6([0x2002, 0, 0, 0, 0, 0, 0, 0]), 16),
    ];
    !blocks.iter().any(|(p, b)| prefix_contains(*p, *b, ip))
}

/// `doorbellAddr`.
pub(crate) fn doorbell_addr(ip: IpAddr) -> bool {
    let ip = unmap(ip);
    public_addr(ip) || prefix_contains(v4(100, 64, 0, 0), 10, ip)
}

/// netip's IsGlobalUnicast.
fn global_unicast(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(a) => {
            !(a.is_unspecified()
                || a.is_broadcast()
                || a.is_loopback()
                || a.is_multicast()
                || a.octets()[0] == 169 && a.octets()[1] == 254)
        }
        IpAddr::V6(a) => {
            !(a.is_unspecified() || a.is_loopback() || a.is_multicast() || (a.segments()[0] & 0xffc0) == 0xfe80)
        }
    }
}

fn private(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(a) => a.is_private(),
        IpAddr::V6(a) => (a.segments()[0] & 0xfe00) == 0xfc00,
    }
}

fn link_local_unicast(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(a) => a.octets()[0] == 169 && a.octets()[1] == 254,
        IpAddr::V6(a) => (a.segments()[0] & 0xffc0) == 0xfe80,
    }
}

impl Allowed {
    fn allows(self, ip: IpAddr) -> bool {
        match self {
            Allowed::Public => public_addr(ip),
            Allowed::Doorbell => doorbell_addr(ip),
            Allowed::Any => true,
        }
    }
}

fn host_port(ip: IpAddr, port: u16) -> String {
    match ip {
        IpAddr::V6(a) => format!("[{a}]:{port}"),
        IpAddr::V4(a) => format!("{a}:{port}"),
    }
}

/// Dials host:port, checking each address (`net.Dialer` with Control):
/// the first error when none connects.
async fn dial(host: &str, port: u16, allowed: Allowed) -> Result<TcpStream, FetchError> {
    let no_host = || ferr(Kind::Dns(host.to_string()), format!("dial tcp: lookup {host}: no such host"));
    let addrs: Vec<SocketAddr> = match host.parse::<IpAddr>() {
        Ok(ip) => vec![SocketAddr::new(ip, port)],
        Err(_) => match tokio::net::lookup_host((host, port)).await {
            Ok(a) => a.collect(),
            Err(_) => return Err(no_host()),
        },
    };
    let mut first = None;
    for a in addrs {
        let ip = unmap(a.ip());
        let err = if !allowed.allows(a.ip()) {
            ferr(
                Kind::Refused(ip),
                format!("dial tcp {}: refusing to fetch from {}: not a public address", host_port(a.ip(), port), ip),
            )
        } else {
            match TcpStream::connect(a).await {
                Ok(s) => return Ok(s),
                Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused => ferr(
                    Kind::ConnRefused,
                    format!("dial tcp {}: connect: connection refused", host_port(a.ip(), port)),
                ),
                Err(e) => ferr(Kind::Other, format!("dial tcp {}: connect: {e}", host_port(a.ip(), port))),
            }
        };
        first.get_or_insert(err);
    }
    Err(first.unwrap_or_else(no_host))
}

/// `certReason`, for a certificate rustls did not trust.
fn cert_reason(e: &rustls::Error) -> Option<String> {
    use rustls::CertificateError as C;
    let rustls::Error::InvalidCertificate(c) = e else { return None };
    Some(match c {
        C::NotValidForName | C::NotValidForNameContext { .. } => "it is for another name".into(),
        C::UnknownIssuer => "no authority the relay trusts signed it".into(),
        C::Expired | C::ExpiredContext { .. } | C::NotValidYet | C::NotValidYetContext { .. } => {
            "it has expired or isn't valid yet".into()
        }
        other => format!("{other:?}"),
    })
}

async fn exchange<IO>(io: IO, req: Request<Full<Bytes>>, limit: usize) -> Result<Fetched, FetchError>
where
    IO: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let other = |e: hyper::Error| ferr(Kind::Other, e.to_string());
    let (mut send, conn) = hyper::client::conn::http1::handshake(TokioIo::new(io)).await.map_err(other)?;
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let res = send.send_request(req).await.map_err(other)?;
    let (parts, body) = res.into_parts();
    let mut out = Vec::new();
    let mut body = std::pin::pin!(body);
    while out.len() <= limit {
        match body.frame().await {
            Some(Ok(f)) => {
                if let Ok(d) = f.into_data() {
                    let room = limit + 1 - out.len();
                    out.extend_from_slice(&d[..d.len().min(room)]);
                }
            }
            Some(Err(e)) => return Err(other(e)),
            None => break,
        }
    }
    Ok(Fetched { status: parts.status, headers: parts.headers, body: Bytes::from(out) })
}

/// One request, as the guarded client makes it: what the response says,
/// with at most limit+1 bytes of its body, or Go's error for it.
pub(crate) async fn fetch(
    method: Method,
    raw_url: &str,
    headers: HeaderMap,
    body: Bytes,
    allowed: Allowed,
    limit: usize,
) -> Result<Fetched, FetchError> {
    let op = if method == Method::GET {
        "Get"
    } else if method == Method::POST {
        "Post"
    } else {
        method.as_str()
    };
    let op = op.to_string();
    let wrap = |e: FetchError| FetchError { kind: e.kind, msg: format!("{op} \"{raw_url}\": {}", e.msg) };
    let uerr = |e: String| wrap(ferr(Kind::Other, e));
    // Go's http.NewRequest returns the parse error as it is.
    let u = Url::parse(raw_url).map_err(|e| ferr(Kind::Other, e.to_string()))?;
    let https = match u.scheme.as_str() {
        "https" => true,
        "http" => false,
        s => return Err(uerr(format!("unsupported protocol scheme \"{s}\""))),
    };
    let host = u.hostname();
    let port: u16 = match u.port().as_str() {
        "" => {
            if https {
                443
            } else {
                80
            }
        }
        p => p.parse().map_err(|_| uerr(format!("invalid port \":{p}\"")))?,
    };
    let path = u.request_uri();
    let mut req = Request::builder().method(method.clone()).uri(path);
    for (k, v) in &headers {
        req = req.header(k, v);
    }
    let mut req = req.body(Full::new(body)).map_err(|e| uerr(e.to_string()))?;
    let h = req.headers_mut();
    h.insert(http::header::HOST, http::HeaderValue::from_str(&u.host).map_err(|e| uerr(e.to_string()))?);
    if !h.contains_key(http::header::USER_AGENT) {
        h.insert(http::header::USER_AGENT, http::HeaderValue::from_static("Go-http-client/1.1"));
    }
    let run = async {
        let tcp = dial(&host, port, allowed).await?;
        if https {
            let name =
                rustls::pki_types::ServerName::try_from(host.clone()).map_err(|e| ferr(Kind::Other, e.to_string()))?;
            let trusted = aide_net::client_config().map_err(|e| ferr(Kind::Other, e.to_string()))?;
            let tls = tokio_rustls::TlsConnector::from(trusted).connect(name, tcp).await.map_err(|e| {
                let why = e.get_ref().and_then(|i| i.downcast_ref::<rustls::Error>()).and_then(cert_reason);
                match why {
                    Some(why) => ferr(Kind::Cert(why), format!("tls: failed to verify certificate: {e}")),
                    None => ferr(Kind::Other, format!("remote error: tls: {e}")),
                }
            })?;
            exchange(tls, req, limit).await
        } else {
            exchange(tcp, req, limit).await
        }
    };
    let res = match tokio::time::timeout(TIMEOUT, run).await {
        Err(_) => {
            return Err(wrap(ferr(
                Kind::Timeout,
                "context deadline exceeded (Client.Timeout exceeded while awaiting headers)".into(),
            )));
        }
        Ok(Err(e)) => return Err(wrap(e)),
        Ok(Ok(r)) => r,
    };
    if matches!(res.status.as_u16(), 301 | 302 | 303 | 307 | 308)
        && let Some(loc) = res.headers.get(http::header::LOCATION).and_then(|v| v.to_str().ok())
        && !loc.is_empty()
    {
        return Err(ferr(Kind::Redirect(res.status.as_u16()), format!("{op} \"{loc}\": redirects are not followed")));
    }
    Ok(res)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_as_go() {
        for (a, public, bell) in [
            ("8.8.8.8", true, true),
            ("127.0.0.1", false, false),
            ("10.1.2.3", false, false),
            ("192.168.1.1", false, false),
            ("169.254.1.1", false, false),
            ("100.100.1.1", false, true),
            ("0.1.2.3", false, false),
            ("198.18.0.1", false, false),
            ("240.0.0.1", false, false),
            ("224.0.0.1", false, false),
            ("::1", false, false),
            ("fd00::1", false, false),
            ("fe80::1", false, false),
            ("2606:4700::1111", true, true),
            ("64:ff9b::808:808", false, false),
            ("64:ff9b::7f00:1", false, false),
            ("64:ff9b:1::a00:1", false, false),
            ("192.0.0.1", false, false),
            ("100::1", false, false),
            ("2002:c000:201::1", false, false),
            ("100.64.0.1", false, true),
            ("100.127.255.254", false, true),
            ("100.128.0.1", true, true),
            ("172.16.0.1", false, false),
            ("fd7a:115c:a1e0::1", false, false),
            ("2002::1", false, false),
            ("::ffff:127.0.0.1", false, false),
            ("::ffff:8.8.8.8", true, true),
            ("::8.8.8.8", false, false),
        ] {
            let ip: IpAddr = a.parse().unwrap();
            assert_eq!(public_addr(ip), public, "{a}");
            assert_eq!(doorbell_addr(ip), bell, "{a}");
        }
    }

    #[tokio::test]
    async fn refuses_private_addresses() {
        // A ring neither: only a tailnet's private addresses are allowed.
        let e = fetch(Method::POST, "https://127.0.0.1:1/h", HeaderMap::new(), Bytes::new(), Allowed::Doorbell, 10)
            .await
            .err()
            .unwrap();
        assert_eq!(e.kind, Kind::Refused("127.0.0.1".parse().unwrap()));
        let e = fetch(Method::GET, "https://127.0.0.1/x.json", HeaderMap::new(), Bytes::new(), Allowed::Public, 10)
            .await
            .err()
            .unwrap();
        assert_eq!(
            (e.kind, e.msg.as_str()),
            (
                Kind::Refused("127.0.0.1".parse().unwrap()),
                "Get \"https://127.0.0.1/x.json\": dial tcp 127.0.0.1:443: refusing to fetch from 127.0.0.1: not a public address"
            )
        );
    }

    #[tokio::test]
    async fn follows_no_redirects() {
        let ln = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = ln.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut s, _) = ln.accept().await.unwrap();
            let mut buf = [0u8; 1024];
            let _ = tokio::io::AsyncReadExt::read(&mut s, &mut buf).await;
            let _ = tokio::io::AsyncWriteExt::write_all(
                &mut s,
                b"HTTP/1.1 302 Found\r\nLocation: http://elsewhere/\r\nContent-Length: 0\r\n\r\n",
            )
            .await;
        });
        let url = format!("http://{addr}/a");
        let e = fetch(Method::GET, &url, HeaderMap::new(), Bytes::new(), Allowed::Any, 10).await.err().unwrap();
        assert_eq!(
            (e.kind, e.msg.as_str()),
            (Kind::Redirect(302), "Get \"http://elsewhere/\": redirects are not followed")
        );
    }
}
