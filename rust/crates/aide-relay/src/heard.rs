//! A peer's connection as the relay keeps it (`heardConn`, `keepAlive`):
//! when it was last heard from, and why the relay ended it.

use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::time::{Instant, Sleep};

use crate::gofmt::duration;

fn now_nanos() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos() as i64)
}

/// When the peer was last heard from, and the first reason the relay gave
/// for ending its connection.
#[derive(Default)]
pub struct Heard {
    at: AtomicI64,
    ended: Mutex<Option<String>>,
}

impl Heard {
    pub fn new() -> Arc<Heard> {
        let h = Heard::default();
        h.at.store(now_nanos(), Ordering::Relaxed);
        Arc::new(h)
    }

    pub fn last(&self) -> SystemTime {
        UNIX_EPOCH + Duration::from_nanos(self.at.load(Ordering::Relaxed).max(0) as u64)
    }

    fn heard(&self) {
        self.at.store(now_nanos(), Ordering::Relaxed);
    }

    /// Notes why the relay ends the connection; the first reason stays.
    pub fn end(&self, why: impl Into<String>) {
        let mut e = self.ended.lock().unwrap();
        if e.is_none() {
            *e = Some(why.into());
        }
    }

    pub fn why(&self) -> String {
        self.ended.lock().unwrap().clone().unwrap_or_default()
    }
}

/// io, noting reads in heard, and failing a write that waited stall (zero:
/// however long).
pub struct HeardIo<T> {
    io: T,
    heard: Arc<Heard>,
    stall: Duration,
    waiting: Option<Pin<Box<Sleep>>>,
}

impl<T> HeardIo<T> {
    pub fn new(io: T, heard: Arc<Heard>, stall: Duration) -> Self {
        HeardIo { io, heard, stall, waiting: None }
    }
}

impl<T: AsyncRead + Unpin> AsyncRead for HeardIo<T> {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let before = buf.filled().len();
        let r = Pin::new(&mut this.io).poll_read(cx, buf);
        if buf.filled().len() > before {
            this.heard.heard();
        }
        r
    }
}

impl<T: AsyncWrite + Unpin> HeardIo<T> {
    fn stalled<R>(&mut self, cx: &mut Context<'_>, r: Poll<io::Result<R>>) -> Poll<io::Result<R>> {
        match r {
            Poll::Ready(r) => {
                self.waiting = None;
                Poll::Ready(r)
            }
            Poll::Pending if self.stall.is_zero() => Poll::Pending,
            Poll::Pending => {
                let stall = self.stall;
                let w = self.waiting.get_or_insert_with(|| Box::pin(tokio::time::sleep_until(Instant::now() + stall)));
                if w.as_mut().poll(cx).is_ready() {
                    self.waiting = None;
                    self.heard.end(format!("took nothing for {}", duration(stall)));
                    return Poll::Ready(Err(io::Error::new(io::ErrorKind::TimedOut, "i/o timeout")));
                }
                Poll::Pending
            }
        }
    }
}

use std::future::Future;

impl<T: AsyncWrite + Unpin> AsyncWrite for HeardIo<T> {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        let r = Pin::new(&mut this.io).poll_write(cx, buf);
        this.stalled(cx, r)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let r = Pin::new(&mut this.io).poll_flush(cx);
        this.stalled(cx, r)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().io).poll_shutdown(cx)
    }
}

/// Pings sess every interval, and returns true once a ping is not answered
/// and the peer was not heard from at all for quiet; false once sess is
/// closed. Anything it sends counts: a peer on a busy link answers late, but
/// is there.
pub async fn keep_alive(sess: &aide_yamux::Session, heard: &Heard, every: Duration, quiet: Duration) -> bool {
    loop {
        tokio::select! {
            _ = sess.closed() => return false,
            _ = tokio::time::sleep(every) => {}
        }
        let sent = SystemTime::now();
        let (tx, answered) = tokio::sync::oneshot::channel::<()>();
        let mut answered = Some(answered);
        {
            let sess = sess.clone();
            tokio::spawn(async move {
                if sess.ping().await.is_ok() {
                    let _ = tx.send(());
                }
            });
        }
        while heard.last() <= sent {
            let left = (heard.last() + quiet).duration_since(SystemTime::now()).unwrap_or(Duration::ZERO);
            if left.is_zero() {
                return true;
            }
            let wait = async {
                match answered.as_mut() {
                    Some(a) => a.await.is_ok(),
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                _ = sess.closed() => return false,
                ok = wait => {
                    // A ping that failed is no answer; the peer may still be heard.
                    answered = None;
                    if ok { break }
                }
                _ = tokio::time::sleep(left.min(Duration::from_secs(1))) => {}
            }
        }
    }
}
