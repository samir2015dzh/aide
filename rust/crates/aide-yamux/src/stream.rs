use std::collections::VecDeque;
use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

use bytes::{Buf, Bytes};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::oneshot;
use tokio::task::AbortHandle;
use tokio::time::Sleep;

use crate::frame::*;
use crate::session::{Shared, session_shutdown};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum State {
    Init,
    SynSent,
    SynReceived,
    Established,
    LocalClose,
    RemoteClose,
    Closed,
    Reset,
}

pub(crate) struct StreamCore {
    pub id: u32,
    st: Mutex<Inner>,
}

struct Inner {
    state: State,
    recv: VecDeque<Bytes>,
    recv_len: usize,
    recv_window: u32,
    send_window: u32,
    read_waker: Option<Waker>,
    write_waker: Option<Waker>,
    established: Option<oneshot::Sender<()>>,
    close_timer: Option<AbortHandle>,
}

impl Inner {
    /// hashicorp's sendFlags: the flags the next frame carries.
    fn send_flags(&mut self) -> u16 {
        match self.state {
            State::Init => {
                self.state = State::SynSent;
                FLAG_SYN
            }
            State::SynReceived => {
                self.state = State::Established;
                FLAG_ACK
            }
            _ => 0,
        }
    }

    fn wake(&mut self) {
        if let Some(w) = self.read_waker.take() {
            w.wake();
        }
        if let Some(w) = self.write_waker.take() {
            w.wake();
        }
    }
}

fn closed_err() -> io::Error {
    io::Error::new(io::ErrorKind::BrokenPipe, "stream closed")
}

fn reset_err() -> io::Error {
    io::Error::new(io::ErrorKind::ConnectionReset, "stream reset")
}

impl StreamCore {
    /// A stream in state; opened: one this end opens, which hands back the
    /// receiver told when the peer acknowledges it.
    pub fn new(id: u32, state: State, opened: bool) -> (Arc<StreamCore>, oneshot::Receiver<()>) {
        let (tx, rx) = oneshot::channel();
        let core = Arc::new(StreamCore {
            id,
            st: Mutex::new(Inner {
                state,
                recv: VecDeque::new(),
                recv_len: 0,
                recv_window: INITIAL_STREAM_WINDOW,
                send_window: INITIAL_STREAM_WINDOW,
                read_waker: None,
                write_waker: None,
                established: opened.then_some(tx),
                close_timer: None,
            }),
        });
        (core, rx)
    }

    pub fn recv_window(&self) -> u32 {
        self.st.lock().unwrap().recv_window
    }

    pub fn push_data(&self, b: Bytes) {
        let mut st = self.st.lock().unwrap();
        st.recv_window -= b.len() as u32;
        st.recv_len += b.len();
        st.recv.push_back(b);
        if let Some(w) = st.read_waker.take() {
            w.wake();
        }
    }

    /// hashicorp's sendWindowUpdate: grows the peer's window for this
    /// stream back toward the maximum, once by at least half of it (or
    /// always, when the frame must carry SYN or ACK).
    pub fn send_window_update(&self, shared: &Shared) -> io::Result<()> {
        let max = shared.cfg.max_stream_window_size;
        let (flags, delta) = {
            let mut st = self.st.lock().unwrap();
            let delta = max.saturating_sub(st.recv_len as u32).saturating_sub(st.recv_window);
            let flags = st.send_flags();
            if delta < max / 2 && flags == 0 {
                return Ok(());
            }
            st.recv_window += delta;
            (flags, delta)
        };
        shared.send(Header::new(TYPE_WINDOW_UPDATE, flags, self.id, delta), None).map(|_| ())
    }

    /// hashicorp's processFlags.
    pub fn process_flags(&self, shared: &Shared, flags: u16) -> io::Result<()> {
        let mut close_stream = false;
        let mut established = false;
        {
            let mut st = self.st.lock().unwrap();
            if flags & FLAG_ACK != 0 {
                if st.state == State::SynSent {
                    st.state = State::Established;
                }
                if let Some(tx) = st.established.take() {
                    let _ = tx.send(());
                    established = true;
                }
            }
            if flags & FLAG_FIN != 0 {
                match st.state {
                    State::SynSent | State::SynReceived | State::Established => {
                        st.state = State::RemoteClose;
                        st.wake();
                    }
                    State::LocalClose => {
                        st.state = State::Closed;
                        close_stream = true;
                        st.wake();
                    }
                    _ => return Err(io::Error::new(io::ErrorKind::InvalidData, "unexpected flag")),
                }
            }
            if flags & FLAG_RST != 0 {
                st.state = State::Reset;
                close_stream = true;
                st.wake();
            }
            if close_stream && let Some(t) = st.close_timer.take() {
                t.abort();
            }
        }
        if established {
            shared.establish_stream(self.id);
        }
        if close_stream {
            shared.close_stream(self.id);
        }
        Ok(())
    }

    pub fn incr_send_window(&self, shared: &Shared, hdr: Header) -> io::Result<()> {
        self.process_flags(shared, hdr.flags)?;
        let mut st = self.st.lock().unwrap();
        st.send_window = st.send_window.saturating_add(hdr.length);
        if let Some(w) = st.write_waker.take() {
            w.wake();
        }
        Ok(())
    }

    /// For when the session ends.
    pub fn force_close(&self) {
        let mut st = self.st.lock().unwrap();
        st.state = State::Closed;
        st.wake();
    }

    /// hashicorp's Close: a half close (FIN). Reads go on until the peer's.
    fn close(self: &Arc<Self>, shared: &Arc<Shared>) {
        let flags;
        let close_stream;
        {
            let mut st = self.st.lock().unwrap();
            match st.state {
                State::SynSent | State::SynReceived | State::Established => {
                    st.state = State::LocalClose;
                    close_stream = false;
                }
                State::RemoteClose => {
                    st.state = State::Closed;
                    close_stream = true;
                }
                State::Init => {
                    // Never sent: nothing to tell the peer.
                    st.state = State::Closed;
                    drop(st);
                    shared.close_stream(self.id);
                    return;
                }
                State::LocalClose | State::Closed | State::Reset => return,
            }
            if let Some(t) = st.close_timer.take() {
                t.abort();
            }
            if !close_stream && shared.cfg.stream_close_timeout > std::time::Duration::ZERO {
                let (core, sh, after) = (self.clone(), shared.clone(), shared.cfg.stream_close_timeout);
                let t = tokio::spawn(async move {
                    tokio::time::sleep(after).await;
                    core.force_close();
                    sh.close_stream(core.id);
                    sh.send_no_wait(Header::new(TYPE_WINDOW_UPDATE, FLAG_RST, core.id, 0));
                });
                st.close_timer = Some(t.abort_handle());
            }
            flags = st.send_flags() | FLAG_FIN;
            st.wake();
        }
        let _ = shared.send(Header::new(TYPE_WINDOW_UPDATE, flags, self.id, 0), None);
        if close_stream {
            shared.close_stream(self.id);
        }
    }
}

struct Pending {
    rx: oneshot::Receiver<io::Result<()>>,
    deadline: Pin<Box<Sleep>>,
}

/// One stream of a session: a byte stream each way. Shutting down its write
/// side sends FIN, as hashicorp's Close; dropping it does too.
pub struct Stream {
    core: Arc<StreamCore>,
    shared: Arc<Shared>,
    pending: Option<Pending>,
}

impl Stream {
    pub(crate) fn new(core: Arc<StreamCore>, shared: Arc<Shared>) -> Self {
        Stream { core, shared, pending: None }
    }

    pub fn id(&self) -> u32 {
        self.core.id
    }

    /// Closes this end for writing (FIN), without waiting for what was
    /// written to be sent.
    pub fn close(&mut self) {
        self.core.close(&self.shared);
    }

    /// A handle that half-closes this stream (FIN) from elsewhere: from a task
    /// that does not hold it, once it is split for reading and writing.
    pub fn closer(&self) -> Closer {
        Closer { core: self.core.clone(), shared: self.shared.clone() }
    }

    /// Resets the stream (RST): both ends' reads and writes fail.
    pub fn reset(&mut self) {
        {
            let mut st = self.core.st.lock().unwrap();
            if matches!(st.state, State::Closed | State::Reset) {
                return;
            }
            st.state = State::Reset;
            if let Some(t) = st.close_timer.take() {
                t.abort();
            }
            st.wake();
        }
        self.shared.send_no_wait(Header::new(TYPE_WINDOW_UPDATE, FLAG_RST, self.core.id, 0));
        self.shared.close_stream(self.core.id);
    }

    fn poll_pending(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let Some(p) = self.pending.as_mut() else { return Poll::Ready(Ok(())) };
        match Pin::new(&mut p.rx).poll(cx) {
            Poll::Ready(r) => {
                self.pending = None;
                Poll::Ready(r.unwrap_or_else(|_| Err(session_shutdown())))
            }
            Poll::Pending => match p.deadline.as_mut().poll(cx) {
                Poll::Ready(()) => {
                    self.pending = None;
                    Poll::Ready(Err(io::Error::new(io::ErrorKind::TimedOut, "connection write timeout")))
                }
                Poll::Pending => Poll::Pending,
            },
        }
    }
}

use std::future::Future;

impl AsyncRead for Stream {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        {
            let mut st = this.core.st.lock().unwrap();
            if st.recv_len == 0 {
                match st.state {
                    State::RemoteClose | State::Closed => return Poll::Ready(Ok(())),
                    State::Reset => return Poll::Ready(Err(reset_err())),
                    _ => {}
                }
                if this.shared.shutdown.is_cancelled() {
                    return Poll::Ready(Ok(()));
                }
                st.read_waker = Some(cx.waker().clone());
                return Poll::Pending;
            }
            if st.state == State::Reset {
                return Poll::Ready(Err(reset_err()));
            }
            while buf.remaining() > 0 {
                let Some(front) = st.recv.front_mut() else { break };
                let n = front.len().min(buf.remaining());
                buf.put_slice(&front[..n]);
                front.advance(n);
                if front.is_empty() {
                    st.recv.pop_front();
                }
                st.recv_len -= n;
            }
        }
        let _ = this.core.send_window_update(&this.shared);
        Poll::Ready(Ok(()))
    }
}

impl AsyncWrite for Stream {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        if let Poll::Ready(Err(e)) = this.poll_pending(cx) {
            return Poll::Ready(Err(e));
        }
        if this.pending.is_some() {
            return Poll::Pending;
        }
        if buf.is_empty() {
            return Poll::Ready(Ok(0));
        }
        let (flags, n) = {
            let mut st = this.core.st.lock().unwrap();
            match st.state {
                State::LocalClose | State::Closed => return Poll::Ready(Err(closed_err())),
                State::Reset => return Poll::Ready(Err(reset_err())),
                _ => {}
            }
            if this.shared.shutdown.is_cancelled() {
                return Poll::Ready(Err(session_shutdown()));
            }
            if st.send_window == 0 {
                st.write_waker = Some(cx.waker().clone());
                return Poll::Pending;
            }
            let n = (st.send_window as usize).min(buf.len());
            st.send_window -= n as u32;
            (st.send_flags(), n)
        };
        let rx = this.shared.send(Header::new(TYPE_DATA, flags, this.core.id, n as u32), Some(&buf[..n]))?;
        this.pending =
            Some(Pending { rx, deadline: Box::pin(tokio::time::sleep(this.shared.cfg.connection_write_timeout)) });
        Poll::Ready(Ok(n))
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.get_mut().poll_pending(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let r = std::task::ready!(this.poll_pending(cx));
        this.core.close(&this.shared);
        Poll::Ready(r)
    }
}

/// Half-closes a stream (FIN), as `Stream::close`.
#[derive(Clone)]
pub struct Closer {
    core: Arc<StreamCore>,
    shared: Arc<Shared>,
}

impl Closer {
    pub fn close(&self) {
        self.core.close(&self.shared);
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.core.close(&self.shared);
    }
}
