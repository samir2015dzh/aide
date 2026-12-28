//! A WebSocket as a byte stream (`websocket.NetConn`, binary messages): what
//! is written goes out as one message per write; what is read is the bytes
//! of the messages that came, in order.

use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll, ready};

use bytes::{Buf, Bytes};
use futures_util::{Sink, Stream};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::{Error as WsError, Message, error::CapacityError};

/// `transport.maxWebSocketMessage`: yamux writes a frame's header and body as
/// one each, the body at most a stream's window (1 MiB).
pub const MAX_MESSAGE: usize = 4 << 20;

pub struct WsIo<S> {
    ws: WebSocketStream<S>,
    buf: Bytes,
    /// Set once the peer sent a message past `MAX_MESSAGE`.
    pub too_big: Arc<AtomicBool>,
    /// Set once the peer closed for one of ours past its limit (status 1009).
    pub closed_too_big: Arc<AtomicBool>,
}

impl<S> WsIo<S> {
    pub fn new(ws: WebSocketStream<S>) -> Self {
        WsIo {
            ws,
            buf: Bytes::new(),
            too_big: Arc::new(AtomicBool::new(false)),
            closed_too_big: Arc::new(AtomicBool::new(false)),
        }
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> WsIo<S> {
    /// `websocket.Conn.Close(StatusNormalClosure, "")`, as Go's
    /// `NetConn.Close` does it: says so, then reads (dropping what comes)
    /// until the peer closes too, at most 5 seconds. Dropping the
    /// connection instead can reset it with what the peer already sent
    /// unread, and the peer loses the last thing written to it (a refused
    /// peer, why).
    pub async fn close_handshake(&mut self) {
        use futures_util::{SinkExt, StreamExt};
        let _ = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            let frame = CloseFrame { code: CloseCode::Normal, reason: "".into() };
            if self.ws.send(Message::Close(Some(frame))).await.is_err() {
                return;
            }
            while let Some(Ok(_)) = self.ws.next().await {}
        })
        .await;
    }
}

fn ws_err(e: WsError) -> io::Error {
    match e {
        WsError::Io(e) => e,
        WsError::ConnectionClosed | WsError::AlreadyClosed => io::ErrorKind::BrokenPipe.into(),
        e => io::Error::other(e.to_string()),
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> AsyncRead for WsIo<S> {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, out: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        loop {
            if !this.buf.is_empty() {
                let n = this.buf.len().min(out.remaining());
                out.put_slice(&this.buf[..n]);
                this.buf.advance(n);
                return Poll::Ready(Ok(()));
            }
            match ready!(Pin::new(&mut this.ws).poll_next(cx)) {
                None => return Poll::Ready(Ok(())),
                Some(Ok(Message::Binary(b))) => this.buf = b,
                Some(Ok(Message::Close(f))) => {
                    // The far end closed for a message past its limit: Go's
                    // tooBig sees the status in the error.
                    if f.is_some_and(|f| f.code == CloseCode::Size) {
                        this.closed_too_big.store(true, Ordering::Relaxed);
                    }
                    return Poll::Ready(Ok(()));
                }
                Some(Ok(Message::Text(_))) => {
                    return Poll::Ready(Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "failed to read: unexpected frame type text",
                    )));
                }
                Some(Ok(_)) => {} // ping, pong: answered by tungstenite
                Some(Err(WsError::Capacity(CapacityError::MessageTooLong { .. }))) => {
                    this.too_big.store(true, Ordering::Relaxed);
                    // coder/websocket closes with 1009 and the limit it reads
                    // to (one byte past the most it takes).
                    let reason = format!("read limited at {} bytes", MAX_MESSAGE + 1);
                    if let Poll::Ready(Ok(())) = Pin::new(&mut this.ws).poll_ready(cx) {
                        let frame = CloseFrame { code: CloseCode::Size, reason: reason.clone().into() };
                        if Pin::new(&mut this.ws).start_send(Message::Close(Some(frame))).is_ok() {
                            let _ = Pin::new(&mut this.ws).poll_flush(cx);
                        }
                    }
                    return Poll::Ready(Err(io::Error::new(io::ErrorKind::InvalidData, reason)));
                }
                Some(Err(e)) => return Poll::Ready(Err(ws_err(e))),
            }
        }
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> AsyncWrite for WsIo<S> {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        ready!(Pin::new(&mut this.ws).poll_ready(cx)).map_err(ws_err)?;
        Pin::new(&mut this.ws).start_send(Message::Binary(Bytes::copy_from_slice(buf))).map_err(ws_err)?;
        Poll::Ready(Ok(buf.len()))
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().ws).poll_flush(cx).map_err(ws_err)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match ready!(Pin::new(&mut self.get_mut().ws).poll_close(cx)) {
            Ok(()) | Err(WsError::ConnectionClosed | WsError::AlreadyClosed) => Poll::Ready(Ok(())),
            Err(e) => Poll::Ready(Err(ws_err(e))),
        }
    }
}
