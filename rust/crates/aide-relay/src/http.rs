//! The relay's HTTP entry (`Mount`): `/v1/connect` (the peers' WebSocket),
//! `/healthz`, and the public service (stage 3). Plain HTTP/1.1, as Go's
//! http.Server serves without TLS; request headers within 15 s.

use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use bytes::Bytes;
use http::{HeaderMap, HeaderValue, Method, Request, Response, StatusCode, header};
use http_body_util::Full;
use hyper::body::Incoming;
use hyper_util::rt::{TokioIo, TokioTimer};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::{Role as WsRole, WebSocketConfig};

use crate::server::Server;
use crate::ws::{MAX_MESSAGE, WsIo};

/// The WebSocket subprotocol of the relay's peers.
pub const SUBPROTOCOL: &str = "aide.v1";

type Resp = Response<Full<Bytes>>;

/// The next connection. What is written to it goes out at once: most of it
/// is small and answers something, and held back for a full packet it would
/// wait for the peer's delayed acknowledgement, 40 ms a time.
pub async fn accept(ln: &TcpListener) -> std::io::Result<(TcpStream, SocketAddr)> {
    let (conn, remote) = ln.accept().await?;
    let _ = conn.set_nodelay(true);
    Ok((conn, remote))
}

fn text(status: StatusCode, body: &str) -> Resp {
    // http.Error's response.
    let mut r = Response::new(Full::new(Bytes::from(format!("{body}\n"))));
    *r.status_mut() = status;
    r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("text/plain; charset=utf-8"));
    r.headers_mut().insert("x-content-type-options", HeaderValue::from_static("nosniff"));
    r
}

/// Comma-separated tokens of a header, over all its values.
fn tokens<'a>(h: &'a HeaderMap, name: &str) -> impl Iterator<Item = &'a str> {
    h.get_all(name).iter().filter_map(|v| v.to_str().ok()).flat_map(|v| v.split(',')).map(str::trim)
}

fn has_token(h: &HeaderMap, name: &str, token: &str) -> bool {
    tokens(h, name).any(|t| t.eq_ignore_ascii_case(token))
}

/// `websocket.Accept`'s checks of a handshake, its status and text.
fn verify_handshake(req: &Request<Incoming>) -> Result<String, Resp> {
    let h = req.headers();
    let upgrade = |status, msg: String| {
        let mut r = text(status, &msg);
        r.headers_mut().insert(header::CONNECTION, HeaderValue::from_static("Upgrade"));
        r.headers_mut().insert(header::UPGRADE, HeaderValue::from_static("websocket"));
        r
    };
    if req.version() < http::Version::HTTP_11 {
        return Err(text(
            StatusCode::UPGRADE_REQUIRED,
            &format!("WebSocket protocol violation: handshake request must be at least HTTP/1.1: {:?}", req.version()),
        ));
    }
    let hv = |n| h.get(n).and_then(|v: &HeaderValue| v.to_str().ok()).unwrap_or("").to_string();
    if !has_token(h, "connection", "upgrade") {
        return Err(upgrade(
            StatusCode::UPGRADE_REQUIRED,
            format!(
                "WebSocket protocol violation: Connection header {} does not contain Upgrade",
                go_q(&hv("connection"))
            ),
        ));
    }
    if !has_token(h, "upgrade", "websocket") {
        return Err(upgrade(
            StatusCode::UPGRADE_REQUIRED,
            format!("WebSocket protocol violation: Upgrade header {} does not contain websocket", go_q(&hv("upgrade"))),
        ));
    }
    if req.method() != Method::GET {
        return Err(text(
            StatusCode::METHOD_NOT_ALLOWED,
            &format!(
                "WebSocket protocol violation: handshake request method is not GET but {}",
                go_q(req.method().as_str())
            ),
        ));
    }
    if hv("sec-websocket-version") != "13" {
        let mut r = text(
            StatusCode::BAD_REQUEST,
            &format!(
                "unsupported WebSocket protocol version (only 13 is supported): {}",
                go_q(&hv("sec-websocket-version"))
            ),
        );
        r.headers_mut().insert("sec-websocket-version", HeaderValue::from_static("13"));
        return Err(r);
    }
    let keys: Vec<_> = h.get_all("sec-websocket-key").iter().collect();
    if keys.is_empty() {
        return Err(text(StatusCode::BAD_REQUEST, "WebSocket protocol violation: missing Sec-WebSocket-Key"));
    }
    if keys.len() > 1 {
        return Err(text(StatusCode::BAD_REQUEST, "WebSocket protocol violation: multiple Sec-WebSocket-Key headers"));
    }
    let key = keys[0].to_str().unwrap_or("").trim().to_string();
    if base64::engine::general_purpose::STANDARD.decode(&key).map(|v| v.len()) != Ok(16) {
        return Err(text(
            StatusCode::BAD_REQUEST,
            &format!(
                "WebSocket protocol violation: invalid Sec-WebSocket-Key {}, must be a 16 byte base64 encoded string",
                go_q(&key)
            ),
        ));
    }
    // A browser's request from another site.
    if let Some(origin) = h.get(header::ORIGIN).and_then(|v| v.to_str().ok()).filter(|o| !o.is_empty()) {
        let host = req.uri().authority().map(|a| a.as_str().to_string()).unwrap_or_else(|| hv("host"));
        let o_host = origin.split_once("://").map(|(_, rest)| rest.split('/').next().unwrap_or("")).unwrap_or("");
        if !o_host.eq_ignore_ascii_case(&host) {
            let msg = if o_host.is_empty() {
                format!("request Origin {} is not a valid URL with a host", go_q(origin))
            } else {
                format!("request Origin {} is not authorized for Host {}", go_q(o_host), go_q(&host))
            };
            return Err(text(StatusCode::FORBIDDEN, &msg));
        }
    }
    Ok(key)
}

fn go_q(s: &str) -> String {
    format!("{s:?}")
}

/// The relay's endpoints, then its MCP gateway's (whose answers may come
/// as they are written).
async fn handle(
    s: Arc<Server>,
    remote: SocketAddr,
    req: Request<Incoming>,
) -> Result<Response<aide_mcpgw::web::Body>, Infallible> {
    let p = req.uri().path();
    let relay = p == "/v1/connect" || p == "/healthz" || p.starts_with("/aide.relay.v1.RelayPublicService/");
    let mut req = req;
    if !relay && let Some(g) = s.gateway() {
        match g.serve(req, remote.to_string()).await {
            Ok(r) => return Ok(r),
            Err(r) => req = r,
        }
        // An address without the key, or with a wrong one.
        let p = req.uri().path();
        if p == "/mcp" || p.starts_with("/mcp/") {
            let r = text(
                StatusCode::NOT_FOUND,
                "This server's MCP address has a key in it. Copy it in Aide: Settings › Connect › Assistants. Or run aide-relay mcp-url on the server.",
            );
            return Ok(r.map(http_body_util::BodyExt::boxed_unsync));
        }
    }
    let r = handle_relay(s, remote, req).await?;
    Ok(r.map(http_body_util::BodyExt::boxed_unsync))
}

async fn handle_relay(s: Arc<Server>, remote: SocketAddr, mut req: Request<Incoming>) -> Result<Resp, Infallible> {
    match req.uri().path() {
        "/v1/connect" => {}
        "/healthz" => return Ok(Response::new(Full::new(Bytes::from_static(b"ok\n")))),
        p if p.starts_with("/aide.relay.v1.RelayPublicService/") => return Ok(public(s, remote, req).await),
        _ => return Ok(text(StatusCode::NOT_FOUND, "404 page not found")),
    }
    if s.stopping() {
        return Ok(text(StatusCode::SERVICE_UNAVAILABLE, "the relay is closing"));
    }
    let key = match verify_handshake(&req) {
        Ok(k) => k,
        Err(r) => return Ok(r),
    };
    let subproto = tokens(req.headers(), "sec-websocket-protocol")
        .find(|p| p.eq_ignore_ascii_case(SUBPROTOCOL))
        .map(str::to_string);
    let mut resp = Response::new(Full::new(Bytes::new()));
    *resp.status_mut() = StatusCode::SWITCHING_PROTOCOLS;
    let hs = resp.headers_mut();
    hs.insert(header::UPGRADE, HeaderValue::from_static("websocket"));
    hs.insert(header::CONNECTION, HeaderValue::from_static("Upgrade"));
    hs.insert("sec-websocket-accept", HeaderValue::from_str(&derive_accept_key(key.as_bytes())).expect("base64"));
    if let Some(p) = subproto.and_then(|p| HeaderValue::from_str(&p).ok()) {
        hs.insert("sec-websocket-protocol", p);
    }
    let upgrade = hyper::upgrade::on(&mut req);
    let tracker = s.clone();
    tracker.track(async move {
        let Ok(up) = upgrade.await else { return };
        let mut cfg = WebSocketConfig::default();
        cfg.max_message_size = Some(MAX_MESSAGE);
        cfg.max_frame_size = Some(MAX_MESSAGE);
        let ws = WebSocketStream::from_raw_socket(TokioIo::new(up), WsRole::Server, Some(cfg)).await;
        s.serve_conn(WsIo::new(ws), remote.to_string()).await;
    });
    Ok(resp)
}

/// `RelayPublicService`: anybody's calls (info, setting up, logging in, erase
/// acks), at most `transport.MaxPublicCall`.
async fn public(s: Arc<Server>, remote: SocketAddr, mut req: Request<Incoming>) -> Resp {
    use aide_proto::aide::relay::v1::RelayPublicServiceExt;
    let limits = connectrpc::Limits::default()
        .with_max_request_body_size(crate::limits::MAX_PUBLIC_CALL)
        .with_max_message_size(crate::limits::MAX_PUBLIC_CALL);
    let router = RelayPublicServiceExt::register(Arc::new(crate::rpc::PublicSvc(s.clone())), connectrpc::Router::new());
    let mut svc = connectrpc::ConnectRpcService::new(router)
        .with_limits(limits)
        .with_compression(connectrpc::CompressionRegistry::new());
    req.extensions_mut().insert(crate::rpc::RemoteAddr(remote.to_string()));
    let r = crate::callsize::call(&s, "anybody", crate::limits::MAX_PUBLIC_CALL, &mut svc, req).await;
    let (parts, body) = r.into_parts();
    let body = http_body_util::BodyExt::collect(body).await.map(|c| c.to_bytes()).unwrap_or_default();
    Response::from_parts(parts, Full::new(body))
}

impl Server {
    /// Serves HTTP on ln until the relay is closed.
    pub async fn serve(self: Arc<Self>, ln: TcpListener) {
        loop {
            let (conn, remote) = tokio::select! {
                r = accept(&ln) => match r {
                    Ok(c) => c,
                    Err(_) => { tokio::time::sleep(Duration::from_millis(50)).await; continue }
                },
                _ = self.stopped() => return,
            };
            tokio::spawn(self.clone().serve_conn_http(conn, remote));
        }
    }

    /// Serves HTTP/1.1 on one connection (plain, or TLS that the caller
    /// accepted). The header timeout holds for an idle keep-alive connection
    /// too: one left idle goes after 15s (Go: IdleTimeout 2m).
    pub async fn serve_conn_http<IO>(self: Arc<Self>, conn: IO, remote: SocketAddr)
    where
        IO: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
    {
        let svc = hyper::service::service_fn(move |req| handle(self.clone(), remote, req));
        let _ = hyper::server::conn::http1::Builder::new()
            .timer(TokioTimer::new())
            .header_read_timeout(Duration::from_secs(15))
            .serve_connection(TokioIo::new(conn), svc)
            .with_upgrades()
            .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn small_writes_are_not_held_back() {
        let ln = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = ln.local_addr().unwrap();
        let (dialed, taken) = tokio::join!(TcpStream::connect(at), accept(&ln));
        let (dialed, (taken, remote)) = (dialed.unwrap(), taken.unwrap());
        assert!(taken.nodelay().unwrap());
        assert_eq!(remote, dialed.local_addr().unwrap());
    }
}
