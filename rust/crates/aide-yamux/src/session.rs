use std::collections::{HashMap, HashSet};
use std::io;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::{Bytes, BytesMut};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use crate::frame::*;
use crate::stream::{State, Stream, StreamCore};

/// hashicorp's `Config`, the fields the relay sets.
#[derive(Clone, Debug)]
pub struct Config {
    /// Streams opened by the peer and not yet accepted; one past it is reset.
    /// Also how many streams this end may have opened and not yet had
    /// acknowledged.
    pub accept_backlog: usize,
    /// How long a frame may wait to be written, and a ping for its answer.
    pub connection_write_timeout: Duration,
    /// How far a stream's receive window grows (at least 256 KiB).
    pub max_stream_window_size: u32,
    /// A stream this end opened that is not acknowledged in this long closes
    /// the session (zero: never).
    pub stream_open_timeout: Duration,
    /// A stream closed here that the peer does not close in this long is
    /// reset (zero: never).
    pub stream_close_timeout: Duration,
}

impl Default for Config {
    /// `transport.YamuxConfig`, keepalive aside (the relay keeps its own).
    fn default() -> Self {
        Config {
            accept_backlog: 256,
            connection_write_timeout: Duration::from_secs(30),
            max_stream_window_size: 1 << 20,
            stream_open_timeout: Duration::from_secs(75),
            stream_close_timeout: Duration::from_secs(5 * 60),
        }
    }
}

pub(crate) struct Out {
    pub buf: Bytes,
    pub done: Option<oneshot::Sender<io::Result<()>>>,
    pub control: bool,
}

/// What a session's streams and its two tasks share.
pub(crate) struct Shared {
    pub cfg: Config,
    pub inner: Mutex<Inner>,
    tx: mpsc::UnboundedSender<Out>,
    /// Control frames queued and not yet written: past a bound, answers to
    /// pings are dropped (a peer that sends them and reads nothing).
    control_queued: AtomicUsize,
    pub shutdown: CancellationToken,
    syn: Arc<Semaphore>,
    accept_tx: mpsc::Sender<Arc<StreamCore>>,
    accept_rx: tokio::sync::Mutex<mpsc::Receiver<Arc<StreamCore>>>,
}

pub(crate) struct Inner {
    pub streams: HashMap<u32, Arc<StreamCore>>,
    inflight: HashSet<u32>,
    permits: HashMap<u32, OwnedSemaphorePermit>,
    next_id: u32,
    pings: HashMap<u32, oneshot::Sender<()>>,
    ping_id: u32,
    local_go_away: bool,
    remote_go_away: bool,
    shutdown_err: Option<(io::ErrorKind, String)>,
}

const MAX_CONTROL_QUEUED: usize = 4096;

fn err(kind: io::ErrorKind, msg: &str) -> io::Error {
    io::Error::new(kind, msg.to_string())
}

pub(crate) fn session_shutdown() -> io::Error {
    err(io::ErrorKind::NotConnected, "session shutdown")
}

impl Shared {
    /// Queues a frame; its result comes on the returned receiver once
    /// written.
    pub fn send(&self, hdr: Header, body: Option<&[u8]>) -> io::Result<oneshot::Receiver<io::Result<()>>> {
        let (done, rx) = oneshot::channel();
        let mut buf = BytesMut::with_capacity(HEADER_LEN + body.map_or(0, |b| b.len()));
        buf.extend_from_slice(&hdr.encode());
        if let Some(b) = body {
            buf.extend_from_slice(b);
        }
        if self.shutdown.is_cancelled() {
            return Err(session_shutdown());
        }
        self.tx.send(Out { buf: buf.freeze(), done: Some(done), control: false }).map_err(|_| session_shutdown())?;
        Ok(rx)
    }

    /// Queues a control frame without waiting for it.
    pub fn send_no_wait(&self, hdr: Header) {
        self.control_queued.fetch_add(1, Ordering::Relaxed);
        let out = Out { buf: Bytes::copy_from_slice(&hdr.encode()), done: None, control: true };
        if self.tx.send(out).is_err() {
            self.control_queued.fetch_sub(1, Ordering::Relaxed);
        }
    }

    fn go_away(&self, reason: u32) {
        self.inner.lock().unwrap().local_go_away = true;
        self.send_no_wait(Header::new(TYPE_GO_AWAY, 0, 0, reason));
    }

    /// Forgets a stream both ends closed (or that was reset), giving back the
    /// open credit of one never acknowledged.
    pub fn close_stream(&self, id: u32) {
        let mut inner = self.inner.lock().unwrap();
        inner.inflight.remove(&id);
        inner.permits.remove(&id);
        inner.streams.remove(&id);
    }

    /// Marks a stream this end opened as acknowledged.
    pub fn establish_stream(&self, id: u32) {
        let mut inner = self.inner.lock().unwrap();
        inner.inflight.remove(&id);
        inner.permits.remove(&id);
    }

    pub fn close(&self) {
        let streams: Vec<_> = {
            let mut inner = self.inner.lock().unwrap();
            if self.shutdown.is_cancelled() {
                return;
            }
            if inner.shutdown_err.is_none() {
                inner.shutdown_err = Some((io::ErrorKind::NotConnected, "session shutdown".into()));
            }
            self.shutdown.cancel();
            self.syn.close();
            inner.pings.clear();
            inner.permits.clear();
            inner.inflight.clear();
            std::mem::take(&mut inner.streams).into_values().collect()
        };
        for s in streams {
            s.force_close();
        }
    }

    fn exit_err(&self, e: io::Error) {
        {
            let mut inner = self.inner.lock().unwrap();
            if inner.shutdown_err.is_none() {
                inner.shutdown_err = Some((e.kind(), e.to_string()));
            }
        }
        self.close();
    }

    fn shutdown_error(&self) -> io::Error {
        match &self.inner.lock().unwrap().shutdown_err {
            Some((k, m)) => io::Error::new(*k, m.clone()),
            None => session_shutdown(),
        }
    }
}

/// A yamux session over one connection. Cloning it gives another handle to
/// the same session.
#[derive(Clone)]
pub struct Session {
    shared: Arc<Shared>,
}

impl Session {
    /// The session of the end that accepted the connection (even stream ids).
    pub fn server<T: AsyncRead + AsyncWrite + Send + 'static>(io: T, cfg: Config) -> Session {
        Self::new(io, cfg, 2)
    }

    /// The session of the end that dialed (odd stream ids).
    pub fn client<T: AsyncRead + AsyncWrite + Send + 'static>(io: T, cfg: Config) -> Session {
        Self::new(io, cfg, 1)
    }

    fn new<T: AsyncRead + AsyncWrite + Send + 'static>(io: T, cfg: Config, first_id: u32) -> Session {
        let (tx, rx) = mpsc::unbounded_channel();
        let (accept_tx, accept_rx) = mpsc::channel(cfg.accept_backlog.max(1));
        let shared = Arc::new(Shared {
            syn: Arc::new(Semaphore::new(cfg.accept_backlog.max(1))),
            cfg,
            inner: Mutex::new(Inner {
                streams: HashMap::new(),
                inflight: HashSet::new(),
                permits: HashMap::new(),
                next_id: first_id,
                pings: HashMap::new(),
                ping_id: 0,
                local_go_away: false,
                remote_go_away: false,
                shutdown_err: None,
            }),
            tx,
            control_queued: AtomicUsize::new(0),
            shutdown: CancellationToken::new(),
            accept_tx,
            accept_rx: tokio::sync::Mutex::new(accept_rx),
        });
        let (r, w) = tokio::io::split(io);
        tokio::spawn(send_loop(shared.clone(), w, rx));
        tokio::spawn(recv_loop(shared.clone(), r));
        Session { shared }
    }

    /// Opens a stream; waits while as many as the backlog are not yet
    /// acknowledged.
    pub async fn open(&self) -> io::Result<Stream> {
        if self.shared.shutdown.is_cancelled() {
            return Err(session_shutdown());
        }
        if self.shared.inner.lock().unwrap().remote_go_away {
            return Err(err(io::ErrorKind::ConnectionRefused, "remote end is not accepting connections"));
        }
        let permit = tokio::select! {
            p = self.shared.syn.clone().acquire_owned() => p.map_err(|_| session_shutdown())?,
            _ = self.shared.shutdown.cancelled() => return Err(session_shutdown()),
        };
        let (core, established) = {
            let mut inner = self.shared.inner.lock().unwrap();
            let id = inner.next_id;
            if id >= u32::MAX - 1 {
                return Err(err(io::ErrorKind::Other, "streams exhausted"));
            }
            inner.next_id += 2;
            let (core, established) = StreamCore::new(id, State::Init, true);
            inner.streams.insert(id, core.clone());
            inner.inflight.insert(id);
            inner.permits.insert(id, permit);
            (core, established)
        };
        if self.shared.cfg.stream_open_timeout > Duration::ZERO {
            let shared = self.shared.clone();
            let timeout = self.shared.cfg.stream_open_timeout;
            tokio::spawn(async move {
                tokio::select! {
                    _ = established => {}
                    _ = shared.shutdown.cancelled() => {}
                    _ = tokio::time::sleep(timeout) => shared.close(),
                }
            });
        }
        core.send_window_update(&self.shared)?;
        Ok(Stream::new(core, self.shared.clone()))
    }

    /// Waits for the next stream the peer opens, and acknowledges it.
    pub async fn accept(&self) -> io::Result<Stream> {
        let mut rx = self.shared.accept_rx.lock().await;
        let core = tokio::select! {
            c = rx.recv() => c.ok_or_else(|| self.shared.shutdown_error())?,
            _ = self.shared.shutdown.cancelled() => return Err(self.shared.shutdown_error()),
        };
        drop(rx);
        core.send_window_update(&self.shared)?;
        Ok(Stream::new(core, self.shared.clone()))
    }

    /// Pings the peer and waits for its answer: the round trip.
    pub async fn ping(&self) -> io::Result<Duration> {
        let (tx, rx) = oneshot::channel();
        let id = {
            let mut inner = self.shared.inner.lock().unwrap();
            let id = inner.ping_id;
            inner.ping_id = inner.ping_id.wrapping_add(1);
            inner.pings.insert(id, tx);
            id
        };
        let timeout = self.shared.cfg.connection_write_timeout;
        let sent = self.shared.send(Header::new(TYPE_PING, FLAG_SYN, 0, id), None)?;
        let wrote = tokio::select! {
            r = tokio::time::timeout(timeout, sent) => r,
            _ = self.shared.shutdown.cancelled() => return Err(session_shutdown()),
        };
        match wrote {
            Ok(Ok(Ok(()))) => {}
            Ok(Ok(Err(e))) => return Err(e),
            Ok(Err(_)) => return Err(session_shutdown()),
            Err(_) => return Err(err(io::ErrorKind::TimedOut, "connection write timeout")),
        }
        let start = Instant::now();
        tokio::select! {
            r = tokio::time::timeout(timeout, rx) => match r {
                Ok(Ok(())) => Ok(start.elapsed()),
                Ok(Err(_)) => Err(session_shutdown()),
                Err(_) => {
                    self.shared.inner.lock().unwrap().pings.remove(&id);
                    Err(err(io::ErrorKind::TimedOut, "i/o deadline reached"))
                }
            },
            _ = self.shared.shutdown.cancelled() => Err(session_shutdown()),
        }
    }

    /// Asks the peer to open no more streams.
    pub fn go_away(&self) {
        self.shared.go_away(GO_AWAY_NORMAL);
    }

    /// Streams open (either end), not yet closed by both.
    pub fn num_streams(&self) -> usize {
        self.shared.inner.lock().unwrap().streams.len()
    }

    /// Closes the session and its connection; its streams read to the end
    /// of what they hold.
    pub fn close(&self) {
        self.shared.close();
    }

    pub fn is_closed(&self) -> bool {
        self.shared.shutdown.is_cancelled()
    }

    /// Resolves once the session is closed.
    pub async fn closed(&self) {
        self.shared.shutdown.cancelled().await
    }

    /// Why the session closed (None while open).
    pub fn close_reason(&self) -> Option<io::Error> {
        if self.is_closed() { Some(self.shared.shutdown_error()) } else { None }
    }
}

async fn send_loop<W: AsyncWrite>(shared: Arc<Shared>, w: W, mut rx: mpsc::UnboundedReceiver<Out>) {
    tokio::pin!(w);
    loop {
        let out = tokio::select! {
            o = rx.recv() => match o { Some(o) => o, None => break },
            _ = shared.shutdown.cancelled() => break,
        };
        let r = tokio::select! {
            r = async { w.write_all(&out.buf).await?; w.flush().await } => r,
            _ = shared.shutdown.cancelled() => Err(session_shutdown()),
        };
        if out.control {
            shared.control_queued.fetch_sub(1, Ordering::Relaxed);
        }
        let failed = r.as_ref().err().map(|e| io::Error::new(e.kind(), e.to_string()));
        if let Some(done) = out.done {
            let _ = done.send(r);
        }
        if let Some(e) = failed {
            shared.exit_err(e);
            break;
        }
    }
    let _ = tokio::time::timeout(Duration::from_secs(5), w.shutdown()).await;
}

async fn recv_loop<R: AsyncRead>(shared: Arc<Shared>, r: R) {
    tokio::pin!(r);
    let res = tokio::select! {
        res = recv_frames(&shared, &mut r) => res,
        _ = shared.shutdown.cancelled() => Ok(()),
    };
    if let Err(e) = res {
        shared.exit_err(e);
    }
}

async fn recv_frames<R: AsyncRead + Unpin>(shared: &Arc<Shared>, r: &mut R) -> io::Result<()> {
    let mut hb = [0u8; HEADER_LEN];
    loop {
        r.read_exact(&mut hb).await?;
        let hdr = Header::decode(&hb);
        if hdr.version != VERSION {
            return Err(err(io::ErrorKind::InvalidData, "invalid protocol version"));
        }
        match hdr.typ {
            TYPE_DATA | TYPE_WINDOW_UPDATE => handle_stream_message(shared, hdr, r).await?,
            TYPE_PING => handle_ping(shared, hdr),
            TYPE_GO_AWAY => handle_go_away(shared, hdr)?,
            _ => return Err(err(io::ErrorKind::InvalidData, "invalid message type")),
        }
    }
}

async fn discard<R: AsyncRead + Unpin>(r: &mut R, n: u32) -> io::Result<()> {
    let copied = tokio::io::copy(&mut r.take(n as u64), &mut tokio::io::sink()).await?;
    if copied < n as u64 {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(())
}

async fn handle_stream_message<R: AsyncRead + Unpin>(shared: &Arc<Shared>, hdr: Header, r: &mut R) -> io::Result<()> {
    let id = hdr.stream_id;
    if hdr.flags & FLAG_SYN != 0 {
        incoming_stream(shared, id)?;
    }
    let stream = shared.inner.lock().unwrap().streams.get(&id).cloned();
    let Some(stream) = stream else {
        // Likely one this end reset.
        if hdr.typ == TYPE_DATA && hdr.length > 0 {
            let _ = discard(r, hdr.length).await;
        }
        return Ok(());
    };
    if hdr.typ == TYPE_WINDOW_UPDATE {
        if let Err(e) = stream.incr_send_window(shared, hdr) {
            shared.go_away(GO_AWAY_PROTO_ERR);
            return Err(e);
        }
        return Ok(());
    }
    if let Err(e) = stream.process_flags(shared, hdr.flags) {
        shared.go_away(GO_AWAY_PROTO_ERR);
        return Err(e);
    }
    if hdr.length == 0 {
        return Ok(());
    }
    if hdr.length > stream.recv_window() {
        shared.go_away(GO_AWAY_PROTO_ERR);
        return Err(err(io::ErrorKind::InvalidData, "recv window exceeded"));
    }
    let mut body = vec![0u8; hdr.length as usize];
    r.read_exact(&mut body).await?;
    stream.push_data(Bytes::from(body));
    Ok(())
}

fn incoming_stream(shared: &Arc<Shared>, id: u32) -> io::Result<()> {
    let mut inner = shared.inner.lock().unwrap();
    if inner.local_go_away {
        drop(inner);
        shared.send_no_wait(Header::new(TYPE_WINDOW_UPDATE, FLAG_RST, id, 0));
        return Ok(());
    }
    if inner.streams.contains_key(&id) {
        drop(inner);
        shared.go_away(GO_AWAY_PROTO_ERR);
        return Err(err(io::ErrorKind::InvalidData, "duplicate stream declared"));
    }
    let (core, _) = StreamCore::new(id, State::SynReceived, false);
    inner.streams.insert(id, core.clone());
    if shared.accept_tx.try_send(core).is_err() {
        // Backlog exceeded: reset the stream.
        inner.streams.remove(&id);
        drop(inner);
        shared.send_no_wait(Header::new(TYPE_WINDOW_UPDATE, FLAG_RST, id, 0));
    }
    Ok(())
}

fn handle_ping(shared: &Arc<Shared>, hdr: Header) {
    if hdr.flags & FLAG_SYN != 0 {
        if shared.control_queued.load(Ordering::Relaxed) < MAX_CONTROL_QUEUED {
            shared.send_no_wait(Header::new(TYPE_PING, FLAG_ACK, 0, hdr.length));
        }
        return;
    }
    if let Some(tx) = shared.inner.lock().unwrap().pings.remove(&hdr.length) {
        let _ = tx.send(());
    }
}

fn handle_go_away(shared: &Arc<Shared>, hdr: Header) -> io::Result<()> {
    match hdr.length {
        GO_AWAY_NORMAL => {
            shared.inner.lock().unwrap().remote_go_away = true;
            Ok(())
        }
        GO_AWAY_PROTO_ERR => Err(err(io::ErrorKind::InvalidData, "yamux protocol error")),
        GO_AWAY_INTERNAL_ERR => Err(err(io::ErrorKind::Other, "remote yamux internal error")),
        _ => Err(err(io::ErrorKind::InvalidData, "unexpected go away received")),
    }
}
