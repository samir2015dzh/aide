//! HTTP/2 with prior knowledge on one established connection: the client
//! (transport.H2Client) of the relay's control stream or of the TLS inside a
//! tunnel to a machine, which Connect clients take as their transport; and
//! the server (transport.ServeH2, ServeControl) a machine runs in a tunnel
//! and the relay on a control stream.

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use connectrpc::client::{ClientBody, ClientTransport};
use futures_util::future::BoxFuture;
use http::{Request, Response};
use http_body_util::BodyExt;
use hyper::body::Incoming;
use hyper::client::conn::http2::{Builder, SendRequest};
use hyper::service::HttpService;
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::task::AbortHandle;

use crate::Error;

/// A tunnel's far end can stop answering while its connection to the relay
/// still stands (a machine frozen or asleep): after `TUNNEL_IDLE` with
/// nothing read the client pings, and closes the tunnel without an answer
/// in `TUNNEL_PING`. Only the client checks.
pub const TUNNEL_IDLE: Duration = Duration::from_secs(15);
pub const TUNNEL_PING: Duration = Duration::from_secs(5);

/// An HTTP/2 client bound to one connection. Clones share it.
#[derive(Clone)]
pub struct H2Client {
    tx: SendRequest<ClientBody>,
    conn: Arc<ConnTask>,
}

struct ConnTask(AbortHandle);

impl Drop for ConnTask {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl H2Client {
    /// `NewH2Client`: requests go to "http://peer/…" or "https://peer/…",
    /// whatever the host.
    pub async fn new<IO>(io: IO) -> Result<H2Client, Error>
    where
        IO: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        Self::start(io, Builder::new(TokioExecutor::new())).await
    }

    /// `NewTunnelClient`: also notices a machine that stopped answering.
    pub async fn tunnel<IO>(io: IO) -> Result<H2Client, Error>
    where
        IO: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let mut b = Builder::new(TokioExecutor::new());
        b.timer(TokioTimer::new())
            .keep_alive_interval(TUNNEL_IDLE)
            .keep_alive_timeout(TUNNEL_PING)
            .keep_alive_while_idle(true);
        Self::start(io, b).await
    }

    async fn start<IO>(io: IO, mut b: Builder<TokioExecutor>) -> Result<H2Client, Error>
    where
        IO: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        // Go's x/net/http2 client windows: 4 MiB a stream, 1 GiB the
        // connection; event streams of a whole turn share one tunnel.
        b.initial_stream_window_size(4 << 20)
            .initial_connection_window_size(1 << 30)
            .max_concurrent_reset_streams(1000);
        let (tx, conn) = b.handshake(TokioIo::new(io)).await.map_err(|e| Error::other(format!("http2: {e}")))?;
        let task = tokio::spawn(async move {
            let _ = conn.await;
        });
        Ok(H2Client { tx, conn: Arc::new(ConnTask(task.abort_handle())) })
    }

    /// Whether the connection can take new requests.
    pub fn alive(&self) -> bool {
        !self.tx.is_closed() && !self.conn.0.is_finished()
    }

    /// Whether two clients are the same connection.
    pub fn same(&self, o: &H2Client) -> bool {
        Arc::ptr_eq(&self.conn, &o.conn)
    }

    /// Closes the connection (every clone's).
    pub fn close(&self) {
        self.conn.0.abort();
    }

    /// One request, for a machine's plain HTTP routes.
    pub async fn request(&self, req: Request<ClientBody>) -> Result<Response<Incoming>, hyper::Error> {
        let mut tx = self.tx.clone();
        tx.ready().await?;
        tx.send_request(req).await
    }

    /// A GET, read whole (a machine's plain routes answer small documents).
    pub async fn get(&self, path: &str) -> Result<(http::StatusCode, Bytes), Error> {
        let req = Request::get(format!("https://machine{path}"))
            .body(connectrpc::client::full_body(Bytes::new()))
            .map_err(|e| Error::other(e.to_string()))?;
        let res = self.request(req).await.map_err(|e| Error::other(e.to_string()))?;
        let status = res.status();
        let body = res.into_body().collect().await.map_err(|e| Error::other(e.to_string()))?.to_bytes();
        Ok((status, body))
    }
}

impl ClientTransport for H2Client {
    type ResponseBody = Incoming;
    type Error = hyper::Error;

    fn send(&self, req: Request<ClientBody>) -> BoxFuture<'static, Result<Response<Incoming>, hyper::Error>> {
        let c = self.clone();
        Box::pin(async move { c.request(req).await })
    }
}

/// `ServeH2`'s streams at a time: one tunnel carries every concurrent call
/// of an agent (event streams stay open for a whole turn), far more than
/// x/net/http2's default 250.
pub const MAX_TUNNEL_CALLS: u32 = 4096;

/// x/net/http2's server settings: frames up to 1 MiB, 1 MiB windows a
/// stream and for the connection, and net/http's 1 MB of headers padded for
/// ten fields (`adjustHTTP1MaxHeaderSize`).
fn server(calls: u32) -> hyper::server::conn::http2::Builder<TokioExecutor> {
    let mut b = hyper::server::conn::http2::Builder::new(TokioExecutor::new());
    b.max_concurrent_streams(calls)
        .max_frame_size(1 << 20)
        .initial_stream_window_size(1 << 20)
        .initial_connection_window_size(1 << 20)
        .max_header_list_size((1 << 20) + 10 * 32);
    b
}

/// `ServeH2`: serves HTTP/2 (prior knowledge) on an established connection
/// until it closes.
pub async fn serve_h2<IO, S, B>(io: IO, svc: S)
where
    IO: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    S: HttpService<Incoming, ResBody = B> + Send + 'static,
    S::Future: Send + 'static,
    S::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
    B: http_body::Body + Send + 'static,
    B::Data: Send,
    B::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
{
    let _ = server(MAX_TUNNEL_CALLS).serve_connection(TokioIo::new(io), svc).await;
}

/// `ServeControl`: `serve_h2` for the calls to the relay itself, at most
/// `MAX_CONTROL_CALLS` at a time.
pub async fn serve_control<IO, S, B>(io: IO, svc: S)
where
    IO: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    S: HttpService<Incoming, ResBody = B> + Send + 'static,
    S::Future: Send + 'static,
    S::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
    B: http_body::Body + Send + 'static,
    B::Data: Send,
    B::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
{
    let _ = server(crate::limits::MAX_CONTROL_CALLS).serve_connection(TokioIo::new(io), svc).await;
}
