//! What the catalogs need of Go's net/http client: a GET over HTTP/1.1 or
//! HTTPS that follows redirects as `http.Client` does (at most 10, each one
//! checked by the caller's policy), goes through the proxy the environment
//! names (`http.ProxyFromEnvironment`) and trusts the system's roots, with
//! the body read as it arrives. Errors read as Go writes them.

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use aide_base::gourl::Url;
use bytes::Bytes;
use http::{Request, StatusCode};
use http_body_util::{BodyExt, Empty};
use hyper::body::Incoming;
use hyper_util::rt::TokioIo;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;

/// A redirect's check (`CheckRedirect`): the URL it goes to and how many
/// requests came before it; an error stops it.
pub(crate) type Redirects<'a> = &'a (dyn Fn(&Url, usize) -> Result<(), String> + Send + Sync);

/// `defaultCheckRedirect`.
pub(crate) fn default_redirects(_: &Url, via: usize) -> Result<(), String> {
    if via >= 10 {
        return Err("stopped after 10 redirects".into());
    }
    Ok(())
}

/// How a GET goes.
pub(crate) struct Get<'a> {
    pub headers: &'a [(&'static str, &'a str)],
    pub redirects: Redirects<'a>,
    /// Dialling and the TLS handshake (`Dialer.Timeout`, `TLSHandshakeTimeout`).
    pub connect_timeout: Duration,
    /// From the request sent to the response's headers (`ResponseHeaderTimeout`).
    pub header_timeout: Duration,
}

impl Default for Get<'_> {
    fn default() -> Self {
        Get {
            headers: &[],
            redirects: &default_redirects,
            connect_timeout: Duration::from_secs(30),
            header_timeout: Duration::from_secs(3600),
        }
    }
}

/// A response whose body is still to be read.
pub(crate) struct Response {
    pub status: StatusCode,
    body: Incoming,
}

impl Response {
    /// The body's next bytes; None at its end.
    pub async fn chunk(&mut self) -> Option<Result<Bytes, String>> {
        loop {
            match self.body.frame().await? {
                Err(e) => return Some(Err(body_err(&e))),
                Ok(f) => {
                    if let Ok(d) = f.into_data()
                        && !d.is_empty()
                    {
                        return Some(Ok(d));
                    }
                }
            }
        }
    }

    /// At most limit bytes of the body (`io.LimitReader`), the rest unread.
    pub async fn read_limited(&mut self, limit: usize) -> Result<Vec<u8>, String> {
        let mut out = Vec::new();
        while out.len() < limit {
            match self.chunk().await {
                None => break,
                Some(Err(e)) => return Err(e),
                Some(Ok(b)) => {
                    let take = b.len().min(limit - out.len());
                    out.extend_from_slice(&b[..take]);
                }
            }
        }
        Ok(out)
    }
}

fn body_err(e: &hyper::Error) -> String {
    if e.is_incomplete_message() { "unexpected EOF".into() } else { e.to_string() }
}

/// `http.Client.Get` with the request's headers: what the last request
/// answered, or why there is no answer (`Get "<url>": <why>`).
pub(crate) async fn get(raw_url: &str, g: &Get<'_>) -> Result<Response, String> {
    let mut url = Url::parse(raw_url).map_err(|e| e.to_string())?;
    let mut via = 0;
    loop {
        let shown = url.string();
        let res = once(&url, g).await.map_err(|e| format!("Get {}: {e}", quote(&shown)))?;
        let (res, location) = res;
        if !matches!(res.status.as_u16(), 301 | 302 | 303 | 307 | 308) {
            return Ok(res);
        }
        let Some(loc) = location else { return Ok(res) };
        let next = resolve(&url, &loc).map_err(|e| format!("Get {}: {e}", quote(&shown)))?;
        via += 1;
        if let Err(e) = (g.redirects)(&next, via) {
            return Err(format!("Get {}: {e}", quote(&next.string())));
        }
        url = next;
    }
}

fn quote(s: &str) -> String {
    format!("{s:?}")
}

/// `URL.ResolveReference` of a Location, as far as redirects need it.
fn resolve(base: &Url, loc: &str) -> Result<Url, String> {
    if let Ok(u) = Url::parse(loc)
        && !u.scheme.is_empty()
    {
        return Ok(u);
    }
    let full = if let Some(rest) = loc.strip_prefix("//") {
        format!("{}://{rest}", base.scheme)
    } else if loc.starts_with('/') {
        format!("{}://{}{loc}", base.scheme, base.host)
    } else {
        let p = base.escaped_path();
        let dir = match p.rfind('/') {
            Some(i) => &p[..=i],
            None => "/",
        };
        let (path, query) = match loc.split_once('?') {
            Some((p, q)) => (p, Some(q)),
            None => (loc, None),
        };
        let joined = if path.is_empty() {
            p.clone()
        } else {
            let c = aide_base::gourl::clean_path(&format!("{dir}{path}"));
            if path.ends_with('/') && !c.ends_with('/') { format!("{c}/") } else { c }
        };
        let q = match query {
            Some(q) => format!("?{q}"),
            None if path.is_empty() && !base.raw_query.is_empty() => format!("?{}", base.raw_query),
            None => String::new(),
        };
        format!("{}://{}{joined}{q}", base.scheme, base.host)
    };
    Url::parse(&full).map_err(|e| e.to_string())
}

/// One request: its response and its Location, if any.
async fn once(url: &Url, g: &Get<'_>) -> Result<(Response, Option<String>), String> {
    let https = match url.scheme.as_str() {
        "https" => true,
        "http" => false,
        s => return Err(format!("unsupported protocol scheme {}", quote(s))),
    };
    let host = url.hostname();
    if host.is_empty() {
        return Err("http: no Host in request URL".into());
    }
    let port: u16 = match url.port().as_str() {
        "" if https => 443,
        "" => 80,
        p => p.parse().map_err(|_| format!("invalid port \":{p}\" after host"))?,
    };
    let proxy = proxy_for(url, &host);
    let mut uri = url.request_uri();
    let connect = async {
        match &proxy {
            None => dial(&host, port).await,
            Some(p) => {
                let tcp = dial(&p.host, p.port).await.map_err(|e| format!("proxyconnect tcp: {e}"))?;
                if https { tunnel(tcp, &host, port, p).await } else { Ok(tcp) }
            }
        }
    };
    let tcp = tokio::time::timeout(g.connect_timeout, connect)
        .await
        .map_err(|_| format!("dial tcp {}: i/o timeout", host_port(&host, port)))??;
    if proxy.is_some() && !https {
        uri = url.string(); // a plain-http request to a proxy names the whole URL
    }
    let mut req = Request::builder().method("GET").uri(uri);
    req = req.header(http::header::HOST, &url.host);
    let mut has_ua = false;
    for (k, v) in g.headers {
        has_ua |= k.eq_ignore_ascii_case("user-agent");
        req = req.header(*k, *v);
    }
    if !has_ua {
        req = req.header(http::header::USER_AGENT, "Go-http-client/1.1");
    }
    if let (Some(p), false) = (&proxy, https)
        && let Some(auth) = &p.auth
    {
        req = req.header("Proxy-Authorization", auth);
    }
    let req = req.body(Empty::<Bytes>::new()).map_err(|e| e.to_string())?;
    let exchange = async {
        if https {
            let name = rustls::pki_types::ServerName::try_from(host.clone()).map_err(|e| e.to_string())?;
            let tls =
                tokio::time::timeout(g.connect_timeout, tokio_rustls::TlsConnector::from(tls()).connect(name, tcp))
                    .await
                    .map_err(|_| "net/http: TLS handshake timeout".to_string())?
                    .map_err(|e| format!("tls: {e}"))?;
            send(tls, req, g.header_timeout).await
        } else {
            send(tcp, req, g.header_timeout).await
        }
    };
    let res = exchange.await?;
    let location = res
        .headers()
        .get(http::header::LOCATION)
        .and_then(|v| v.to_str().ok())
        .filter(|v| !v.is_empty())
        .map(str::to_string);
    let status = res.status();
    Ok((Response { status, body: res.into_body() }, location))
}

async fn send<S>(
    io: S,
    req: Request<Empty<Bytes>>,
    header_timeout: Duration,
) -> Result<http::Response<Incoming>, String>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (mut tx, conn) = hyper::client::conn::http1::handshake(TokioIo::new(io)).await.map_err(|e| e.to_string())?;
    tokio::spawn(async move {
        let _ = conn.await;
    });
    match tokio::time::timeout(header_timeout, tx.send_request(req)).await {
        Err(_) => Err("net/http: timeout awaiting response headers".into()),
        Ok(Err(e)) if e.is_incomplete_message() => Err("EOF".into()),
        Ok(Err(e)) => Err(e.to_string()),
        Ok(Ok(r)) => Ok(r),
    }
}

fn host_port(host: &str, port: u16) -> String {
    if host.contains(':') { format!("[{host}]:{port}") } else { format!("{host}:{port}") }
}

/// Dials host:port, the first address that answers.
async fn dial(host: &str, port: u16) -> Result<TcpStream, String> {
    let addrs: Vec<std::net::SocketAddr> = match host.parse::<std::net::IpAddr>() {
        Ok(ip) => vec![std::net::SocketAddr::new(ip, port)],
        Err(_) => match tokio::net::lookup_host((host, port)).await {
            Ok(a) => a.collect(),
            Err(_) => return Err(format!("dial tcp: lookup {host}: no such host")),
        },
    };
    let mut first = None;
    for a in addrs {
        match TcpStream::connect(a).await {
            Ok(s) => return Ok(s),
            Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused => {
                first.get_or_insert(format!(
                    "dial tcp {}: connect: connection refused",
                    host_port(&a.ip().to_string(), port)
                ));
            }
            Err(e) => {
                first.get_or_insert(format!("dial tcp {}: connect: {e}", host_port(&a.ip().to_string(), port)));
            }
        }
    }
    Err(first.unwrap_or_else(|| format!("dial tcp: lookup {host}: no such host")))
}

/// A proxy the environment names.
struct Proxy {
    host: String,
    port: u16,
    /// `Proxy-Authorization`, from the proxy URL's user.
    auth: Option<String>,
}

/// `http.ProxyFromEnvironment`: HTTPS_PROXY for https, HTTP_PROXY for http
/// (upper or lower case), unless NO_PROXY covers the host; never for this
/// computer's own addresses.
fn proxy_for(url: &Url, host: &str) -> Option<Proxy> {
    let env = |k: &str| {
        std::env::var(k.to_ascii_uppercase())
            .ok()
            .filter(|v| !v.is_empty())
            .or_else(|| std::env::var(k.to_ascii_lowercase()).ok().filter(|v| !v.is_empty()))
    };
    let raw = if url.scheme == "https" { env("https_proxy")? } else { env("http_proxy")? };
    let lower = host.to_ascii_lowercase();
    if lower == "localhost" || lower.ends_with(".localhost") {
        return None;
    }
    if let Ok(ip) = lower.parse::<std::net::IpAddr>()
        && ip.is_loopback()
    {
        return None;
    }
    if let Some(no) = env("no_proxy")
        && no_proxy(&no, &lower, &url.port())
    {
        return None;
    }
    let with_scheme = if raw.contains("://") { raw.clone() } else { format!("http://{raw}") };
    let p = Url::parse(&with_scheme).ok()?;
    if p.scheme != "http" {
        return None; // https and socks5 proxies are not used here
    }
    let port = p.port().parse().unwrap_or(80);
    let auth = p.user.as_ref().map(|u| {
        use base64::Engine;
        let pair = format!("{}:{}", u.username, u.password.clone().unwrap_or_default());
        format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(pair))
    });
    Some(Proxy { host: p.hostname(), port, auth })
}

/// Whether NO_PROXY covers host (and port): "*", a name and its subdomains
/// (".name" only the latter), or an address.
fn no_proxy(list: &str, host: &str, port: &str) -> bool {
    for raw in list.split(',') {
        let e = raw.trim().to_ascii_lowercase();
        if e.is_empty() {
            continue;
        }
        if e == "*" {
            return true;
        }
        let (name, eport) = match e.rsplit_once(':') {
            Some((n, p)) if !n.contains(':') || n.ends_with(']') => {
                (n.trim_matches(|c| c == '[' || c == ']').to_string(), p)
            }
            _ => (e.clone(), ""),
        };
        if !eport.is_empty() && eport != port {
            continue;
        }
        if let Some(sub) = name.strip_prefix('.') {
            if host.ends_with(&format!(".{sub}")) {
                return true;
            }
        } else if host == name || host.ends_with(&format!(".{name}")) {
            return true;
        }
    }
    false
}

/// CONNECT host:port through the proxy.
async fn tunnel(mut tcp: TcpStream, host: &str, port: u16, p: &Proxy) -> Result<TcpStream, String> {
    let target = host_port(host, port);
    let mut req = format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\nUser-Agent: Go-http-client/1.1\r\n");
    if let Some(a) = &p.auth {
        req.push_str(&format!("Proxy-Authorization: {a}\r\n"));
    }
    req.push_str("\r\n");
    tcp.write_all(req.as_bytes()).await.map_err(|e| format!("proxyconnect tcp: {e}"))?;
    let mut head = Vec::new();
    let mut b = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() > 64 << 10 {
            return Err("proxyconnect tcp: header too long".into());
        }
        let n = tcp.read(&mut b).await.map_err(|e| format!("proxyconnect tcp: {e}"))?;
        if n == 0 {
            return Err("proxyconnect tcp: unexpected EOF".into());
        }
        head.push(b[0]);
    }
    let line = String::from_utf8_lossy(&head);
    let status = line.split_whitespace().nth(1).unwrap_or("");
    if status != "200" {
        let first = line.lines().next().unwrap_or("").to_string();
        return Err(first.split_once(' ').map(|x| x.1.to_string()).unwrap_or(first));
    }
    Ok(tcp)
}

/// The roots: the system's (Go's `SSL_CERT_FILE`, or the first bundle of
/// the ones Go looks for on Linux and the BSDs), and Mozilla's.
fn tls() -> Arc<rustls::ClientConfig> {
    static CFG: OnceLock<Arc<rustls::ClientConfig>> = OnceLock::new();
    CFG.get_or_init(|| {
        let mut roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
        let files = std::env::var("SSL_CERT_FILE").ok().filter(|f| !f.is_empty()).into_iter().chain(
            [
                "/etc/ssl/certs/ca-certificates.crt",
                "/etc/pki/tls/certs/ca-bundle.crt",
                "/etc/ssl/ca-bundle.pem",
                "/etc/pki/tls/cacert.pem",
                "/etc/pki/ca-trust/extracted/pem/tls-ca-bundle.pem",
                "/etc/ssl/cert.pem",
                "/usr/local/etc/ssl/cert.pem",
            ]
            .map(String::from),
        );
        for f in files {
            use rustls::pki_types::{CertificateDer, pem::PemObject};
            let Ok(certs) = CertificateDer::pem_file_iter(&f) else { continue };
            let certs: Vec<_> = certs.flatten().collect();
            if certs.is_empty() {
                continue;
            }
            roots.add_parsable_certificates(certs);
            break;
        }
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let cfg = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .expect("TLS versions")
            .with_root_certificates(roots)
            .with_no_client_auth();
        Arc::new(cfg)
    })
    .clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redirect_targets() {
        let base = Url::parse("https://a.example/x/y/z?q=1").unwrap();
        for (loc, want) in [
            ("https://b.example/p", "https://b.example/p"),
            ("//c.example/p", "https://c.example/p"),
            ("/root?x=2", "https://a.example/root?x=2"),
            ("w", "https://a.example/x/y/w"),
            ("../w/", "https://a.example/x/w/"),
        ] {
            assert_eq!(resolve(&base, loc).unwrap().string(), want, "{loc}");
        }
    }

    #[test]
    fn no_proxy_lists() {
        assert!(no_proxy("*", "a.example", ""));
        assert!(no_proxy("example.com", "example.com", ""));
        assert!(no_proxy("example.com", "x.example.com", ""));
        assert!(!no_proxy(".example.com", "example.com", ""));
        assert!(no_proxy(".example.com", "x.example.com", ""));
        assert!(!no_proxy("other.com, example.org:8080", "example.org", "443"));
        assert!(no_proxy("example.org:443", "example.org", "443"));
    }
}
