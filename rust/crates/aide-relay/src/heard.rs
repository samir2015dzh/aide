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

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicBool;

    use super::*;

    /// Holds back what it would read while set, as a suspended process reads
    /// nothing (its kernel still takes the bytes in).
    struct Frozen<T> {
        io: T,
        set: Arc<AtomicBool>,
        nap: Option<Pin<Box<Sleep>>>,
    }

    impl<T: AsyncRead + Unpin> AsyncRead for Frozen<T> {
        fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
            let this = self.get_mut();
            while this.set.load(Ordering::Relaxed) {
                let nap = this.nap.get_or_insert_with(|| Box::pin(tokio::time::sleep(Duration::from_millis(5))));
                std::task::ready!(nap.as_mut().poll(cx));
                this.nap = None;
            }
            Pin::new(&mut this.io).poll_read(cx, buf)
        }
    }

    impl<T: AsyncWrite + Unpin> AsyncWrite for Frozen<T> {
        fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
            Pin::new(&mut self.get_mut().io).poll_write(cx, buf)
        }
        fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Pin::new(&mut self.get_mut().io).poll_flush(cx)
        }
        fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Pin::new(&mut self.get_mut().io).poll_shutdown(cx)
        }
    }

    /// keptAlive (keepalive_test.go): a yamux client connected to a server
    /// kept alive with quiet, the client frozen for frozen_for; whether the
    /// server's session is still open a while after it thawed. With busy, the
    /// client is heard from all along (it sends, on a link too busy for its
    /// answers to pings): where the Go test gives keepAlive time.Now as when
    /// it was last heard from, this notes it heard every 10 ms.
    async fn kept_alive(frozen_for: Duration, quiet: Duration, busy: bool) -> bool {
        let ln = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = ln.local_addr().unwrap();
        let (cc, sc) = tokio::join!(tokio::net::TcpStream::connect(addr), ln.accept());
        let cfg = aide_yamux::Config {
            connection_write_timeout: Duration::from_millis(100),
            ..aide_yamux::Config::default()
        };
        let set = Arc::new(AtomicBool::new(false));
        let client = aide_yamux::Session::client(Frozen { io: cc.unwrap(), set: set.clone(), nap: None }, cfg.clone());
        let heard = Heard::new();
        let server = aide_yamux::Session::server(HeardIo::new(sc.unwrap().0, heard.clone(), Duration::ZERO), cfg);
        if busy {
            let (server, heard) = (server.clone(), heard.clone());
            tokio::spawn(async move {
                while !server.is_closed() {
                    heard.heard();
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            });
        }
        {
            let (server, heard) = (server.clone(), heard.clone());
            tokio::spawn(async move {
                if keep_alive(&server, &heard, Duration::from_millis(20), quiet).await {
                    server.close();
                }
            });
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        set.store(true, Ordering::Relaxed);
        tokio::time::sleep(frozen_for).await;
        set.store(false, Ordering::Relaxed);
        tokio::time::sleep(Duration::from_millis(300)).await;
        let kept = !server.is_closed();
        client.close();
        server.close();
        kept
    }

    // TestKeepAlive: a peer that says nothing for a while (the iPhone app
    // suspended; a machine asleep or off the network) keeps its connection
    // until quiet went by, and no longer. One whose answers to pings do not
    // come, but that is still heard from, keeps it.
    #[tokio::test(flavor = "multi_thread")]
    async fn keep_alive_waits_for_quiet() {
        let ms = Duration::from_millis;
        assert!(kept_alive(ms(500), ms(2000), false).await, "closed after a pause shorter than quiet");
        assert!(!kept_alive(ms(1500), ms(500), false).await, "kept after a pause longer than quiet");
        assert!(kept_alive(ms(1500), ms(500), true).await, "closed a peer that was heard from all along");
    }
}
