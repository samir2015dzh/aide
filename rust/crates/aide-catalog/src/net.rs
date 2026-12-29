//! What the catalogs need of Go's net/http client: a GET over HTTP/1.1 or
//! HTTPS that follows redirects as `http.Client` does (at most 10, each one
//! checked by the caller's policy), goes through the proxy the environment
//! names (`http.ProxyFromEnvironment`) and trusts the system's roots, with
//! the body read as it arrives. Errors read as Go writes them.

use std::time::Duration;

use aide_base::gourl::Url;
use bytes::Bytes;
use http::{Request, StatusCode};
use http_body_util::{BodyExt, Empty};
use hyper::body::Incoming;
use hyper_util::rt::TokioIo;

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
    let (io, proxy) = aide_net::for_request(https, &host, port, g.connect_timeout).await.map_err(|e| e.to_string())?;
    let uri = if proxy.is_some() { url.string() } else { url.request_uri() }; // a proxy is asked the whole URL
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
    if let Some(auth) = proxy.and_then(|p| p.auth()) {
        req = req.header(http::header::PROXY_AUTHORIZATION, auth);
    }
    let req = req.body(Empty::<Bytes>::new()).map_err(|e| e.to_string())?;
    let res = send(io, req, g.header_timeout).await?;
    let location = res
        .headers()
        .get(http::header::LOCATION)
        .and_then(|v| v.to_str().ok())
        .filter(|v| !v.is_empty())
        .map(str::to_string);
    let status = res.status();
    Ok((Response { status, body: res.into_body() }, location))
}

async fn send(
    io: aide_net::BoxIo,
    req: Request<Empty<Bytes>>,
    header_timeout: Duration,
) -> Result<http::Response<Incoming>, String> {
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
}
