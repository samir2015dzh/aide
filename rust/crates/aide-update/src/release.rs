//! A signed release, and reading one from where the releases are.

use std::collections::HashMap;
use std::time::Duration;

use base64::Engine;
use bytes::Bytes;
use http::{StatusCode, header};
use http_body_util::{BodyExt, Empty};
use hyper_util::rt::TokioIo;
use p256::ecdsa::signature::Verifier;
use p256::ecdsa::{DerSignature, VerifyingKey};
use p256::pkcs8::DecodePublicKey;
use sha2::{Digest, Sha256};

use crate::{Updates, semver};

/// How long one file may take (client's Timeout).
const TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// How long reaching the server may take (`http.DefaultTransport`).
const DIAL: Duration = Duration::from_secs(30);

/// `Release`: a signed release: its version and its files' hashes.
#[derive(Clone, Debug)]
pub struct Release {
    pub version: String,
    pub(crate) sums: HashMap<String, String>,
}

impl Release {
    /// `Newer`: whether it is a higher version than current.
    pub fn newer(&self, current: &str) -> bool {
        newer(&self.version, current)
    }
}

/// `newer`: whether version a is higher than b.
pub(crate) fn newer(a: &str, b: &str) -> bool {
    semver::compare(a, b).is_gt()
}

pub(crate) fn sha256(b: &[u8]) -> String {
    Sha256::digest(b).iter().map(|c| format!("{c:02x}")).collect()
}

impl Updates {
    /// `Latest`: reads the latest release's signed checksum list and
    /// version.
    pub async fn latest(&self) -> Result<Release, String> {
        let base = format!("{}/latest/download/", self.build.releases);
        let sums = fetch(&format!("{base}checksums.txt"), 1 << 20).await?;
        let sig = fetch(&format!("{base}checksums.txt.sig"), 4 << 10).await?;
        let version = fetch(&format!("{base}version"), 1 << 10).await?;
        verify(&self.build.public_key, &sums, &sig, &version)
    }
}

/// `verify`: checks the list's signature and the version against the list.
pub(crate) fn verify(public_key: &str, sums: &[u8], sig: &[u8], version: &[u8]) -> Result<Release, String> {
    let der = base64::engine::general_purpose::STANDARD.decode(public_key).map_err(|e| e.to_string())?;
    let key = VerifyingKey::from_public_key_der(&der).map_err(|e| e.to_string())?;
    let sig = DerSignature::try_from(sig).ok();
    if !sig.is_some_and(|sig| key.verify(sums, &sig).is_ok()) {
        return Err("the release's checksum signature does not verify".into());
    }
    let mut r = Release { version: String::new(), sums: HashMap::new() };
    for line in String::from_utf8_lossy(sums).split('\n') {
        if let [sum, name] = line.split_whitespace().collect::<Vec<_>>()[..] {
            r.sums.insert(name.into(), sum.into());
        }
    }
    if r.sums.get("version") != Some(&sha256(version)) {
        return Err("the release's version is not in its signed checksum list".into());
    }
    r.version = String::from_utf8_lossy(version).trim().to_string();
    if !semver::valid(&r.version) {
        return Err(format!("the release's version {:?} is not a version", r.version));
    }
    Ok(r)
}

/// `fetch`: at most limit bytes of url, wherever it is sent on to (GitHub
/// keeps the files elsewhere).
pub(crate) async fn fetch(url: &str, limit: usize) -> Result<Vec<u8>, String> {
    let (status, body) = match tokio::time::timeout(TIMEOUT, get(url, limit)).await {
        Err(_) => Err("context deadline exceeded (Client.Timeout exceeded)".to_string()),
        Ok(r) => r,
    }
    .map_err(|e| format!("Get {url:?}: {e}"))?;
    if status != StatusCode::OK {
        return Err(format!("{url}: {status}").trim_end().to_string());
    }
    Ok(body)
}

async fn get(url: &str, limit: usize) -> Result<(StatusCode, Vec<u8>), String> {
    let mut at: http::Uri = url.parse().map_err(|e: http::uri::InvalidUri| e.to_string())?;
    for _ in 0..10 {
        let tls = match at.scheme_str() {
            Some("https") => true,
            Some("http") => false,
            s => return Err(format!("unsupported protocol scheme {:?}", s.unwrap_or_default())),
        };
        let authority = at.authority().ok_or("no Host in request URL")?.clone();
        let host = authority.host().trim_start_matches('[').trim_end_matches(']');
        let port = authority.port_u16().unwrap_or(if tls { 443 } else { 80 });
        let (io, proxy) = aide_net::for_request(tls, host, port, DIAL).await.map_err(|e| e.to_string())?;
        let (mut send, conn) =
            hyper::client::conn::http1::handshake(TokioIo::new(io)).await.map_err(|e| e.to_string())?;
        let conn = tokio::spawn(conn);
        let _ended = AbortOnDrop(conn.abort_handle());
        let host = match authority.port() {
            Some(p) => format!("{}:{p}", authority.host()),
            None => authority.host().to_string(),
        };
        let path = at.path_and_query().map(|p| p.as_str()).unwrap_or("/");
        // A proxy is asked the whole URL.
        let mut req = http::Request::get(if proxy.is_some() { at.to_string() } else { path.into() });
        if let Some(auth) = proxy.and_then(|p| p.auth()) {
            req = req.header(header::PROXY_AUTHORIZATION, auth);
        }
        let req = req
            .header(header::HOST, host)
            .header(header::USER_AGENT, "aide")
            .body(Empty::<Bytes>::new())
            .map_err(|e| e.to_string())?;
        let res = send.send_request(req).await.map_err(|e| e.to_string())?;
        let status = res.status();
        if matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308) {
            let to = res.headers().get(header::LOCATION).and_then(|l| l.to_str().ok()).unwrap_or_default();
            if to.is_empty() {
                return Err(format!("{} response missing Location header", status.as_u16()));
            }
            at = resolve(&at, to)?;
            continue;
        }
        let mut body = res.into_body();
        let mut out = Vec::new();
        while status == StatusCode::OK && out.len() < limit {
            let Some(frame) = body.frame().await else { break };
            if let Ok(d) = frame.map_err(|e| e.to_string())?.into_data() {
                out.extend_from_slice(&d[..d.len().min(limit - out.len())]);
            }
        }
        return Ok((status, out));
    }
    Err("stopped after 10 redirects".into())
}

/// Where a Location sends a request for at: whole, or a path there.
fn resolve(at: &http::Uri, to: &str) -> Result<http::Uri, String> {
    let to = to.split('#').next().unwrap_or_default();
    let whole = if to.contains("://") {
        to.to_string()
    } else {
        let (scheme, authority) = (at.scheme_str().unwrap_or_default(), at.authority().map_or("", |a| a.as_str()));
        if let Some(rest) = to.strip_prefix("//") {
            format!("{scheme}://{rest}")
        } else if to.starts_with('/') {
            format!("{scheme}://{authority}{to}")
        } else {
            let dir = at.path().rsplit_once('/').map_or("", |(d, _)| d);
            format!("{scheme}://{authority}{dir}/{to}")
        }
    };
    whole.parse().map_err(|_| format!("failed to parse Location header {to:?}"))
}

struct AbortOnDrop(tokio::task::AbortHandle);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}
