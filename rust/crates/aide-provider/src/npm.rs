//! `NPMLatest` (update.go): the version npm's registry tags latest for a
//! package, the channel Claude Code's and Codex's own updaters read
//! (工单 #178). One GET over HTTP/1.1 (TLS for https), through the proxy
//! the environment names as Go's `http.DefaultClient` does
//! (HTTPS_PROXY / HTTP_PROXY, NO_PROXY; an http:// proxy).

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use aide_base::gourl::Url;
use base64::Engine;
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use serde::Deserialize;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::Error;

/// How long the whole request may take.
const TIMEOUT: Duration = Duration::from_secs(15);

/// The most of the answer read.
const MAX_BODY: usize = 1 << 20;

/// `npmRegistry`: AIDE_NPM_REGISTRY stands in for npm's (tests, or a mirror
/// the machine is told to use).
fn registry() -> String {
    let r = aide_base::brandenv::get("NPM_REGISTRY");
    if r.is_empty() { "https://registry.npmjs.org".into() } else { r }
}

/// `NPMLatest`: the version npm's registry tags latest for pkg.
pub async fn npm_latest(pkg: &str) -> Result<String, Error> {
    npm_latest_from(&registry(), pkg).await
}

/// npm_latest asking registry (tests).
#[doc(hidden)]
pub async fn npm_latest_from(registry: &str, pkg: &str) -> Result<String, Error> {
    let url = format!("{registry}/{}/latest", path_escape(pkg));
    let (status, body) = match tokio::time::timeout(TIMEOUT, get(&url)).await {
        Err(_) => return Err(Error::deadline().wrap(format!("npm registry: Get {url:?}"))),
        Ok(Err(e)) => return Err(Error::new(format!("npm registry: Get {url:?}: {e}"))),
        Ok(Ok(r)) => r,
    };
    if status != 200 {
        let reason = hyper::StatusCode::from_u16(status).ok().and_then(|s| s.canonical_reason()).unwrap_or("");
        return Err(Error::new(format!("npm registry: {} for {pkg}", format!("{status} {reason}").trim_end())));
    }
    #[derive(Deserialize)]
    struct Doc {
        #[serde(default)]
        version: Option<String>,
    }
    // Go's Decoder: the first value, whatever follows it.
    let doc = serde_json::Deserializer::from_slice(&body).into_iter::<Doc>().next();
    match doc {
        Some(Ok(Doc { version: Some(v) })) if !v.trim().is_empty() => Ok(v.trim().to_string()),
        _ => Err(Error::new(format!("npm registry: no version for {pkg}"))),
    }
}

/// `url.PathEscape`: a path segment, '/' escaped too.
fn path_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &c in s.as_bytes() {
        let keep = c.is_ascii_alphanumeric() || b"-_.~$&+:=@".contains(&c);
        if keep {
            out.push(c as char);
        } else {
            out.push_str(&format!("%{c:02X}"));
        }
    }
    out
}

trait Io: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Io for T {}

/// GETs url: its status and at most MAX_BODY of its body; none but a
/// 200's.
async fn get(url: &str) -> Result<(u16, Vec<u8>), String> {
    let r = request("GET", url, &[("Accept", "application/json")], Vec::new()).await?;
    Ok((r.status, if r.status == 200 { r.body } else { Vec::new() }))
}

/// An answer: its status, its Content-Type, and at most MAX_BODY of its
/// body (Go's `io.LimitReader`: the rest is not read).
#[cfg_attr(not(feature = "claude"), allow(dead_code))]
pub(crate) struct Response {
    pub status: u16,
    pub content_type: String,
    pub body: Vec<u8>,
}

/// One request (method, url, its headers and body) over HTTP/1.1, TLS for
/// https, through the proxy the environment names; the answer whatever its
/// status. The error is the cause alone (Go's `url.Error` without its op
/// and URL): the caller says which request it was.
pub(crate) async fn request(
    method: &str,
    url: &str,
    headers: &[(&str, &str)],
    body: Vec<u8>,
) -> Result<Response, String> {
    let u = Url::parse(url).map_err(|e| e.to_string())?;
    let https = match u.scheme.as_str() {
        "https" => true,
        "http" => false,
        s => return Err(format!("unsupported protocol scheme {s:?}")),
    };
    let host = u.hostname();
    let port = match u.port().as_str() {
        "" if https => 443,
        "" => 80,
        p => p.parse::<u16>().map_err(|_| format!("invalid port {p:?}"))?,
    };
    let proxy = proxy_for(https, &host);
    let mut uri = u.request_uri();
    let stream: Box<dyn Io> = match &proxy {
        None => {
            let tcp = TcpStream::connect((host.as_str(), port)).await.map_err(|e| format!("dial tcp: {e}"))?;
            if https { Box::new(tls(tcp, &host).await?) } else { Box::new(tcp) }
        }
        Some(p) => {
            let mut tcp = TcpStream::connect((p.host.as_str(), p.port))
                .await
                .map_err(|e| format!("proxyconnect tcp: dial tcp: {e}"))?;
            if https {
                connect_tunnel(&mut tcp, &host, port, p).await?;
                Box::new(tls(tcp, &host).await?)
            } else {
                uri = url.to_string(); // a proxy is asked the whole URL
                Box::new(tcp)
            }
        }
    };
    let (mut send, conn) =
        hyper::client::conn::http1::handshake(TokioIo::new(stream)).await.map_err(|e| e.to_string())?;
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let host_header = if u.port().is_empty() { host.clone() } else { format!("{host}:{port}") };
    let mut req = hyper::Request::builder().method(method).uri(uri).header(hyper::header::HOST, host_header);
    if !headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("user-agent")) {
        req = req.header(hyper::header::USER_AGENT, "aide");
    }
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    if let (Some(p), false) = (&proxy, https)
        && let Some(auth) = &p.auth
    {
        req = req.header(hyper::header::PROXY_AUTHORIZATION, auth.as_str());
    }
    let req = req.body(Full::new(Bytes::from(body))).map_err(|e| e.to_string())?;
    let res = send.send_request(req).await.map_err(|e| e.to_string())?;
    let status = res.status().as_u16();
    let content_type =
        res.headers().get(hyper::header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    let mut b = res.into_body();
    let mut out = Vec::new();
    while out.len() < MAX_BODY {
        match b.frame().await {
            None => break,
            Some(Err(e)) => return Err(e.to_string()),
            Some(Ok(f)) => {
                if let Ok(d) = f.into_data() {
                    let n = d.len().min(MAX_BODY - out.len());
                    out.extend_from_slice(&d[..n]);
                }
            }
        }
    }
    Ok(Response { status, content_type, body: out })
}

/// A proxy to ask through.
struct Proxy {
    host: String,
    port: u16,
    /// The Proxy-Authorization its URL's user gives.
    auth: Option<String>,
}

/// `http.ProxyFromEnvironment`: the proxy for a request to host, if any:
/// never for localhost or a loopback address, nor a host NO_PROXY names.
fn proxy_for(https: bool, host: &str) -> Option<Proxy> {
    let var = |a: &str, b: &str| {
        std::env::var(a).ok().filter(|v| !v.is_empty()).or_else(|| std::env::var(b).ok().filter(|v| !v.is_empty()))
    };
    let raw = if https { var("HTTPS_PROXY", "https_proxy") } else { var("HTTP_PROXY", "http_proxy") }?;
    let h = host.to_ascii_lowercase();
    if h == "localhost" || h.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback()) {
        return None;
    }
    if let Some(no) = var("NO_PROXY", "no_proxy") {
        for e in no.split(',').map(|e| e.trim().to_ascii_lowercase()).filter(|e| !e.is_empty()) {
            if e == "*" {
                return None;
            }
            let e = e.split(':').next().unwrap_or("").trim_start_matches("*.").trim_start_matches('.').to_string();
            if h == e || h.ends_with(&format!(".{e}")) {
                return None;
            }
        }
    }
    let raw = if raw.contains("://") { raw } else { format!("http://{raw}") };
    let u = Url::parse(&raw).ok()?;
    if u.scheme != "http" {
        return None;
    }
    let port = u.port().parse().unwrap_or(80);
    let auth = u.user.as_ref().map(|i| {
        let cred = format!("{}:{}", i.username, i.password.as_deref().unwrap_or(""));
        format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(cred))
    });
    Some(Proxy { host: u.hostname(), port, auth })
}

/// Asks the proxy for a tunnel to host:port (CONNECT).
async fn connect_tunnel(tcp: &mut TcpStream, host: &str, port: u16, p: &Proxy) -> Result<(), String> {
    let target = if host.contains(':') { format!("[{host}]:{port}") } else { format!("{host}:{port}") };
    let mut req = format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n");
    if let Some(a) = &p.auth {
        req.push_str(&format!("Proxy-Authorization: {a}\r\n"));
    }
    req.push_str("\r\n");
    tcp.write_all(req.as_bytes()).await.map_err(|e| format!("proxyconnect: {e}"))?;
    let mut head = Vec::new();
    let mut b = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() > 16 << 10 || tcp.read(&mut b).await.map_err(|e| format!("proxyconnect: {e}"))? == 0 {
            return Err("proxyconnect: the proxy closed the connection".into());
        }
        head.push(b[0]);
    }
    let line = String::from_utf8_lossy(&head);
    let status = line.split_whitespace().nth(1).unwrap_or("");
    if status != "200" {
        return Err(format!("proxyconnect: {}", line.lines().next().unwrap_or("").trim()));
    }
    Ok(())
}

async fn tls(tcp: TcpStream, host: &str) -> Result<tokio_rustls::client::TlsStream<TcpStream>, String> {
    let name = rustls::pki_types::ServerName::try_from(host.to_string()).map_err(|e| e.to_string())?;
    tokio_rustls::TlsConnector::from(tls_config()).connect(name, tcp).await.map_err(|e| format!("tls: {e}"))
}

fn tls_config() -> Arc<rustls::ClientConfig> {
    static CFG: OnceLock<Arc<rustls::ClientConfig>> = OnceLock::new();
    CFG.get_or_init(|| {
        let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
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
    fn path_escape_as_go() {
        assert_eq!(path_escape("@anthropic-ai/claude-code"), "@anthropic-ai%2Fclaude-code");
        assert_eq!(path_escape("a b;c,d?e"), "a%20b%3Bc%2Cd%3Fe");
        assert_eq!(path_escape("x$&+:=@~"), "x$&+:=@~");
    }

    /// `TestNPMLatest`: a local registry answers the package's latest, an
    /// unreadable answer, and a 404.
    #[tokio::test]
    async fn npm_latest_asks_the_registry() {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((mut c, _)) = l.accept().await else { return };
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut b = [0u8; 1024];
                    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        match c.read(&mut b).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => buf.extend_from_slice(&b[..n]),
                        }
                    }
                    let req = String::from_utf8_lossy(&buf).to_string();
                    let path = req.split_whitespace().nth(1).unwrap_or("").to_string();
                    let (status, body) = match path.as_str() {
                        "/@anthropic-ai%2Fclaude-code/latest" => {
                            assert!(req.to_ascii_lowercase().contains("accept: application/json"), "{req}");
                            ("200 OK", r#"{"name":"@anthropic-ai/claude-code","version":"2.1.330"}"#)
                        }
                        "/broken/latest" => ("200 OK", "<html>"),
                        _ => ("404 Not Found", "404 page not found\n"),
                    };
                    let res = format!(
                        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = c.write_all(res.as_bytes()).await;
                });
            }
        });
        let reg = format!("http://{addr}");
        assert_eq!(npm_latest_from(&reg, "@anthropic-ai/claude-code").await.unwrap(), "2.1.330");
        assert!(npm_latest_from(&reg, "broken").await.is_err(), "a version from an unreadable answer");
        let e = npm_latest_from(&reg, "missing").await.unwrap_err();
        assert!(e.to_string().contains("404"), "missing: {e}");
        assert_eq!(e.to_string(), "npm registry: 404 Not Found for missing");
    }
}
