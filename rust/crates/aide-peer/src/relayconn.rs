//! The connection to the relay (transport.Dialer, transport.RelayConn): a
//! WebSocket, the admission (the relay's challenge, the peer's Hello
//! signed with its key), then yamux, with a control stream for the relay's
//! services and a stream per tunnel to a machine.

use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, ready};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use aide_identity::pb::Credentials;
use aide_identity::{Signer as _, SoftwareKey};
use aide_proto::aide::relay::v1::{Challenge, Hello, HelloResult, Role, StreamHeader, StreamKind, StreamRefusal};
use buffa::{Message as _, MessageField};
use futures_util::future::BoxFuture;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
use tokio::sync::watch;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

use crate::Error;
use crate::frame::{FrameError, read_frame, write_frame};
use crate::h2::H2Client;
use crate::ws::{MAX_MESSAGE, WsIo};

pub const PROTOCOL_VERSION: u32 = 1;
pub const SUBPROTOCOL: &str = "aide.v1";

/// What a peer signs to prove it holds its key (`transport.AdmitMessage`).
pub fn admit_message(relay_id: &str, nonce: &[u8], role: i32) -> Vec<u8> {
    let mut m = format!("{}{relay_id}\x00", aide_identity::legacy::ADMIT).into_bytes();
    m.extend_from_slice(nonce);
    m.extend_from_slice(&[0, role as u8]);
    m
}

/// `transport.YamuxConfig`, as a client has it.
pub fn yamux_config() -> aide_yamux::Config {
    aide_yamux::Config::default()
}

/// A byte stream to the relay's HTTP server, for the WebSocket to run on.
pub trait Io: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Io for T {}
pub type BoxIo = Box<dyn Io>;

/// How the WebSocket reaches the relay: over the network (the relay URL's
/// host, TLS for https), or by a function that hands a connection to a
/// relay in this process (the MCP gateway's clients dial their own relay).
#[derive(Clone)]
pub enum Connector {
    Network,
    InProcess(Arc<dyn Fn() -> BoxFuture<'static, io::Result<BoxIo>> + Send + Sync>),
}

/// The relay connect endpoint for a relay base URL (`transport.WebSocketURL`).
pub fn websocket_url(relay_url: &str, path: &str) -> Result<String, Error> {
    let (scheme, rest) =
        relay_url.split_once("://").ok_or_else(|| Error::other(format!("relay url must be http(s): {relay_url:?}")))?;
    let ws = match scheme {
        "https" => "wss",
        "http" => "ws",
        _ => return Err(Error::other(format!("relay url must be http(s): {relay_url:?}"))),
    };
    let (host, p) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    Ok(format!("{ws}://{host}{}{path}", p.trim_end_matches('/')))
}

/// Connects a machine, client or owner device to the relay.
#[derive(Clone)]
pub struct Dialer {
    pub relay_url: String,
    pub role: Role,
    pub key: SoftwareKey,
    pub credentials: Arc<dyn Fn() -> Credentials + Send + Sync>,
    pub connector: Connector,
    /// Dial returns once Hello is sent, so the first calls go out with it;
    /// a refusal then fails them with the admission error.
    pub pipeline: bool,
    /// Go's Dialer.Local: when set, connects to a machine on this computer
    /// without the relay (the machine's own endpoint for its user's agents,
    /// a local socket or pipe: never the network), failing when it is not
    /// here. The end-to-end handshake runs on that connection as it does
    /// through a tunnel; a machine that is not here, or refuses it, is
    /// reached as without.
    pub local: Option<LocalDial>,
    /// Go's Dialer.Link: when set, reaches the relay's control services
    /// (machine id "") or a machine through a process on this computer that
    /// keeps the client's relay connection and its tunnels from one command
    /// to the next (the CLI's link). The connection carries HTTP/2 to them,
    /// with the name the machine presented in its handshake. Once it fails,
    /// the client connects by itself, as without.
    pub link: Option<LinkDial>,
}

/// Dialer.local: a connection to the machine of this id on this computer.
pub type LocalDial = Arc<dyn Fn(&str) -> BoxFuture<'static, io::Result<BoxIo>> + Send + Sync>;

/// Dialer.link: a connection to the relay ("") or the machine of this id,
/// through the link, and the name that machine presented.
pub type LinkDial = Arc<dyn Fn(&str) -> BoxFuture<'static, io::Result<(BoxIo, String)>> + Send + Sync>;

/// How long the relay has to send an accepted stream's header.
const ACCEPT_HEADER_WITHIN: Duration = Duration::from_secs(10);

/// How long a dial may take, admission included.
const DIAL_TIMEOUT: Duration = Duration::from_secs(20);

fn ws_config() -> WebSocketConfig {
    let mut c = WebSocketConfig::default();
    c.max_message_size = Some(MAX_MESSAGE);
    c.max_frame_size = Some(MAX_MESSAGE);
    c
}

/// A connection to the relay at url (ws, wss, http or https): over the
/// network, TLS for wss and https, or to the relay in this process.
pub async fn connect_io(connector: &Connector, url: &str) -> io::Result<BoxIo> {
    if let Connector::InProcess(f) = connector {
        return f().await;
    }
    let tls = url.starts_with("wss://") || url.starts_with("https://");
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let host = rest.split('/').next().unwrap_or(rest);
    let addr = if host.rsplit_once(':').is_some_and(|(_, p)| p.parse::<u16>().is_ok()) && !host.ends_with(']') {
        host.to_string()
    } else {
        format!("{host}:{}", if tls { 443 } else { 80 })
    };
    let tcp = tokio::time::timeout(Duration::from_secs(5), TcpStream::connect(&addr))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, format!("dial tcp {addr}: i/o timeout")))??;
    let _ = tcp.set_nodelay(true);
    if !tls {
        return Ok(Box::new(tcp));
    }
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let cfg = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()
        .map_err(io::Error::other)?
        .with_root_certificates(roots)
        .with_no_client_auth();
    let name_host = host.rsplit_once(':').map(|(h, _)| h).unwrap_or(host).trim_start_matches('[').trim_end_matches(']');
    let name = rustls::pki_types::ServerName::try_from(name_host.to_string()).map_err(io::Error::other)?;
    let tc = tokio::time::timeout(
        Duration::from_secs(5),
        tokio_rustls::TlsConnector::from(Arc::new(cfg)).connect(name, tcp),
    )
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "net/http: TLS handshake timeout"))??;
    Ok(Box::new(tc))
}

/// One WebSocket dial (`websocket.Dial`), and whether the relay answered
/// (it refused the upgrade): such a failure is not tried again.
async fn dial_websocket_once(connector: &Connector, url: &str) -> Result<WsIo<BoxIo>, (Error, bool)> {
    let io = connect_io(connector, url).await.map_err(|e| (Error::from(e), false))?;
    let mut req = url.into_client_request().map_err(|e| (Error::other(e.to_string()), true))?;
    req.headers_mut().insert("Sec-WebSocket-Protocol", http::HeaderValue::from_static(SUBPROTOCOL));
    match tokio_tungstenite::client_async_with_config(req, io, Some(ws_config())).await {
        Ok((ws, _)) => Ok(WsIo::new(ws)),
        Err(tokio_tungstenite::tungstenite::Error::Http(res)) => Err((
            Error::other(format!(
                "failed to WebSocket dial: expected handshake response status code 101 but got {}",
                res.status().as_u16()
            )),
            true,
        )),
        Err(e) => Err((Error::other(format!("failed to WebSocket dial: {e}")), false)),
    }
}

/// dialWebSocket: three tries, 6 s each, unless the relay answered (it
/// refused the upgrade) or nothing listens.
async fn dial_websocket(d: &Dialer, url: &str) -> Result<WsIo<BoxIo>, Error> {
    let mut last = Error::Timeout;
    for attempt in 0..3 {
        match tokio::time::timeout(Duration::from_secs(6), dial_websocket_once(&d.connector, url)).await {
            Ok(Ok(ws)) => return Ok(ws),
            Ok(Err((e, answered))) => {
                let refused = matches!(&e, Error::Other(s) if s.contains("onnection refused"));
                if attempt == 2 || answered || refused {
                    return Err(e);
                }
                last = e;
            }
            Err(_) => last = Error::Timeout,
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Err(last)
}

/// `Probe`: opens a WebSocket to the relay and reads its challenge, then
/// closes: what a dial needs from the network, without being admitted (some
/// networks pass plain HTTPS but not WebSockets). One try, within `within`.
pub async fn probe(relay_url: &str, connector: &Connector, within: Duration) -> Result<(), Error> {
    let url = websocket_url(relay_url, "/v1/connect")?;
    let deadline = tokio::time::Instant::now() + within;
    let mut io = match tokio::time::timeout_at(deadline, dial_websocket_once(connector, &url)).await {
        Err(_) => return Err(Error::Timeout),
        Ok(Err((e, _))) => return Err(e),
        Ok(Ok(io)) => io,
    };
    match tokio::time::timeout_at(deadline, read_frame::<Challenge, _>(&mut io)).await {
        Err(_) => Err(Error::Timeout),
        Ok(Err(e)) => Err(Error::other(frame_err(e))),
        Ok(Ok(_)) => Ok(()),
    }
}

impl Dialer {
    pub async fn dial(&self) -> Result<RelayConn, Error> {
        let url = websocket_url(&self.relay_url, "/v1/connect")?;
        let started = tokio::time::Instant::now();
        let deadline = started + DIAL_TIMEOUT;
        let mut io = tokio::time::timeout_at(deadline, dial_websocket(self, &url))
            .await
            .map_err(|_| Error::Timeout)
            .and_then(|r| r)
            .map_err(|e| e.context("dial relay"))?;
        let ch: Challenge = match tokio::time::timeout_at(deadline, read_frame(&mut io)).await {
            Err(_) => return Err(Error::Timeout.context("read challenge")),
            Ok(Err(e)) => return Err(Error::other(format!("read challenge: {}", frame_err(e)))),
            Ok(Ok(ch)) => ch,
        };
        let role = self.role as i32;
        let proof = self
            .key
            .sign_message(&admit_message(&ch.relay_id, &ch.nonce, role))
            .map_err(|e| Error::other(e.to_string()))?;
        let hello = Hello {
            role: self.role.into(),
            credentials: MessageField::some((self.credentials)()),
            proof,
            protocol_version: PROTOCOL_VERSION,
            ..Default::default()
        };
        match tokio::time::timeout_at(deadline, write_frame(&mut io, &hello)).await {
            Err(_) => return Err(Error::Timeout),
            Ok(Err(e)) => return Err(Error::other(frame_err(e))),
            Ok(Ok(())) => {}
        }
        // The relay reads nothing past Hello until it admits the peer, so
        // the session may start writing before the answer.
        let shared = Arc::new(Shared::new(vec![io.too_big.clone(), io.closed_too_big.clone()]));
        let adm =
            Admission { inner: io, state: AdmState::Header { buf: [0; 4], n: 0 }, shared: shared.clone(), deadline };
        let sess = aide_yamux::Session::client(adm, yamux_config());
        let c = RelayConn(Arc::new(Inner { sess, shared, control: Mutex::new(None) }));
        tokio::spawn(c.clone().watch());
        if !self.pipeline {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            if let Err(e) = c.admitted(left).await {
                c.close();
                return Err(e);
            }
        }
        Ok(c)
    }
}

fn frame_err(e: FrameError) -> String {
    match e {
        FrameError::Io(e) if e.kind() == io::ErrorKind::UnexpectedEof => "unexpected EOF".into(),
        e => e.to_string(),
    }
}

fn wall_nanos() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos() as i64).unwrap_or(0)
}

/// What the admission and the connection's users share.
struct Shared {
    /// The relay's answer to Hello: None until read.
    admitted: watch::Sender<Option<Result<(), Error>>>,
    /// When the relay was last heard from (wall clock, nanoseconds).
    read: AtomicI64,
    too_big: Vec<Arc<std::sync::atomic::AtomicBool>>,
}

impl Shared {
    fn new(too_big: Vec<Arc<std::sync::atomic::AtomicBool>>) -> Shared {
        Shared { admitted: watch::channel(None).0, read: AtomicI64::new(wall_nanos()), too_big }
    }

    fn answer(&self, r: Result<(), Error>) {
        self.admitted.send_if_modified(|v| {
            if v.is_none() {
                *v = Some(r);
                true
            } else {
                false
            }
        });
    }
}

enum AdmState {
    Header { buf: [u8; 4], n: usize },
    Body { buf: Vec<u8>, n: usize },
    Done,
    Failed,
}

/// Holds back the session's reads until the relay's HelloResult is read,
/// and fails them when it refused the peer.
struct Admission<T> {
    inner: T,
    state: AdmState,
    shared: Arc<Shared>,
    /// Until the answer comes, the dial's deadline holds.
    deadline: tokio::time::Instant,
}

impl<T> Drop for Admission<T> {
    fn drop(&mut self) {
        // With the connection gone, reading the answer ends at once.
        self.shared.answer(Err(Error::other("read hello result: use of closed network connection")));
    }
}

impl<T: AsyncRead + Unpin> Admission<T> {
    fn fill(&mut self, cx: &mut Context<'_>, want: usize, buf_n: (&mut [u8], &mut usize)) -> Poll<io::Result<bool>> {
        let (buf, n) = buf_n;
        while *n < want {
            let mut rb = ReadBuf::new(&mut buf[*n..want]);
            ready!(Pin::new(&mut self.inner).poll_read(cx, &mut rb))?;
            if rb.filled().is_empty() {
                return Poll::Ready(Ok(false));
            }
            *n += rb.filled().len();
        }
        Poll::Ready(Ok(true))
    }

    fn poll_answer(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Error>> {
        if tokio::time::Instant::now() >= self.deadline {
            return Poll::Ready(Err(Error::Timeout.context("read hello result")));
        }
        loop {
            match &mut self.state {
                AdmState::Header { buf, n } => {
                    let (mut b, mut k) = (*buf, *n);
                    let r = self.fill(cx, 4, (&mut b, &mut k));
                    self.state = AdmState::Header { buf: b, n: k };
                    match ready!(r) {
                        Err(e) => return Poll::Ready(Err(Error::other(format!("read hello result: {e}")))),
                        Ok(false) => {
                            return Poll::Ready(Err(Error::other(if k == 0 {
                                "read hello result: EOF"
                            } else {
                                "read hello result: unexpected EOF"
                            })));
                        }
                        Ok(true) => {}
                    }
                    let len = u32::from_be_bytes(b) as usize;
                    if len > crate::frame::MAX_FRAME {
                        return Poll::Ready(Err(Error::other(format!("read hello result: frame too large: {len}"))));
                    }
                    self.state = AdmState::Body { buf: vec![0; len], n: 0 };
                }
                AdmState::Body { buf, n } => {
                    let (mut b, mut k) = (std::mem::take(buf), *n);
                    let len = b.len();
                    let r = self.fill(cx, len, (&mut b, &mut k));
                    let done = matches!(r, Poll::Ready(Ok(true)));
                    self.state = AdmState::Body { buf: b, n: k };
                    match ready!(r) {
                        Err(e) => return Poll::Ready(Err(Error::other(format!("read hello result: {e}")))),
                        Ok(false) => return Poll::Ready(Err(Error::other("read hello result: unexpected EOF"))),
                        Ok(true) => {}
                    }
                    debug_assert!(done);
                    let AdmState::Body { buf, .. } = std::mem::replace(&mut self.state, AdmState::Done) else {
                        unreachable!()
                    };
                    let res = HelloResult::decode_from_slice(&buf)
                        .map_err(|e| Error::other(format!("read hello result: proto: {e}")))?;
                    if !res.ok {
                        return Poll::Ready(Err(Error::Admission(res.error.clone())));
                    }
                    self.shared.read.store(wall_nanos(), Ordering::Relaxed);
                    return Poll::Ready(Ok(()));
                }
                AdmState::Done => return Poll::Ready(Ok(())),
                AdmState::Failed => return Poll::Ready(Err(Error::Closed)),
            }
        }
    }
}

impl<T: AsyncRead + Unpin> AsyncRead for Admission<T> {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, out: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if !matches!(this.state, AdmState::Done) {
            if matches!(this.state, AdmState::Failed) {
                return Poll::Ready(Err(io::Error::other("relay refused admission")));
            }
            match ready!(this.poll_answer(cx)) {
                Ok(()) => this.shared.answer(Ok(())),
                Err(e) => {
                    this.state = AdmState::Failed;
                    this.shared.answer(Err(e.clone()));
                    return Poll::Ready(Err(io::Error::other(e)));
                }
            }
        }
        let before = out.filled().len();
        let r = Pin::new(&mut this.inner).poll_read(cx, out);
        if let Poll::Ready(Ok(())) = &r
            && out.filled().len() > before
        {
            this.shared.read.store(wall_nanos(), Ordering::Relaxed);
        }
        r
    }
}

impl<T: AsyncWrite + Unpin> AsyncWrite for Admission<T> {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().inner).poll_write(cx, buf)
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_flush(cx)
    }
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_shutdown(cx)
    }
}

/// A connection to the relay. Clones share it.
#[derive(Clone)]
pub struct RelayConn(Arc<Inner>);

struct Inner {
    sess: aide_yamux::Session,
    shared: Arc<Shared>,
    control: Mutex<Option<H2Client>>,
}

// A connection to the relay can die without a word (the network changed,
// the computer slept): watch notices in place of yamux's keepalive.
const PING_EVERY: Duration = Duration::from_secs(15);
const PING_WITHIN: Duration = Duration::from_secs(8);
const WAKE_TICK: Duration = Duration::from_secs(2);
const WAKE_GAP: Duration = Duration::from_secs(5);
const WAKE_WITHIN: Duration = Duration::from_secs(3);

impl RelayConn {
    /// Closes the connection once the relay stopped answering: a ping went
    /// unanswered, and nothing else came from it either.
    async fn watch(self) {
        let mut last = SystemTime::now();
        let mut t = tokio::time::interval(WAKE_TICK);
        t.tick().await;
        loop {
            tokio::select! {
                _ = self.0.sess.closed() => return,
                _ = t.tick() => {}
            }
            let at = SystemTime::now();
            let woke = at.duration_since(last).unwrap_or_default() > WAKE_TICK + WAKE_GAP;
            last = at;
            let at_ns = at.duration_since(UNIX_EPOCH).map(|d| d.as_nanos() as i64).unwrap_or(0);
            let wait = if woke {
                WAKE_WITHIN
            } else if at_ns - self.0.shared.read.load(Ordering::Relaxed) < PING_EVERY.as_nanos() as i64 {
                continue;
            } else {
                PING_WITHIN
            };
            let ok = matches!(tokio::time::timeout(wait, self.0.sess.ping()).await, Ok(Ok(_)));
            if !ok && self.0.shared.read.load(Ordering::Relaxed) < at_ns {
                self.0.sess.close();
                return;
            }
            last = SystemTime::now();
        }
    }

    /// Waits for the relay's answer to Hello.
    pub async fn admitted(&self, within: Duration) -> Result<(), Error> {
        let mut rx = self.0.shared.admitted.subscribe();
        let wait = async {
            loop {
                if let Some(r) = rx.borrow_and_update().clone() {
                    return r;
                }
                tokio::select! {
                    r = rx.changed() => if r.is_err() { return Err(Error::Closed) },
                    _ = self.0.sess.closed() => return Err(self.explain(Error::other("session shutdown"))),
                }
            }
        };
        tokio::time::timeout(within, wait).await.map_err(|_| Error::Timeout)?
    }

    /// Why the relay refused the connection, or ended it, in place of err,
    /// the failure of a call made on it.
    pub fn explain(&self, err: Error) -> Error {
        if let Some(Err(e)) = self.0.shared.admitted.borrow().clone()
            && (self.0.sess.is_closed() || e.is_admission())
        {
            return e;
        }
        if self.0.sess.is_closed() && self.0.shared.too_big.iter().any(|b| b.load(Ordering::Relaxed)) {
            return crate::limits::too_big();
        }
        err
    }

    /// Why the relay refused this connection, once closed (only an
    /// admission refusal).
    pub fn refused(&self) -> Option<Error> {
        if !self.0.sess.is_closed() {
            return None;
        }
        match self.0.shared.admitted.borrow().clone() {
            Some(Err(e)) if e.is_admission() => Some(e),
            _ => None,
        }
    }

    async fn open_stream(&self, h: &StreamHeader) -> Result<aide_yamux::Stream, Error> {
        let mut s = self.0.sess.open().await.map_err(|e| self.explain(Error::from(e)))?;
        if let Err(e) = write_frame(&mut s, h).await {
            s.close();
            return Err(self.explain(Error::other(frame_err(e))));
        }
        Ok(s)
    }

    /// `AcceptStream`: the next stream the relay opened to this peer (a
    /// machine's tunnels), with its header, read within 10 s.
    pub async fn accept_stream(&self) -> Result<(aide_yamux::Stream, StreamHeader), Error> {
        let mut s = self.0.sess.accept().await.map_err(|e| self.explain(Error::from(e)))?;
        match tokio::time::timeout(ACCEPT_HEADER_WITHIN, read_frame::<StreamHeader, _>(&mut s)).await {
            Ok(Ok(h)) => Ok((s, h)),
            Ok(Err(e)) => {
                s.close();
                Err(Error::other(frame_err(e)))
            }
            Err(_) => {
                s.close();
                // yamux's ErrTimeout, the stream's read deadline.
                Err(Error::other("i/o deadline reached"))
            }
        }
    }

    /// The HTTP/2 client of this connection's control stream (opened once,
    /// and again once it is gone).
    pub async fn control(&self) -> Result<H2Client, Error> {
        if let Some(c) = self.0.control.lock().unwrap().as_ref().filter(|c| c.alive()) {
            return Ok(c.clone());
        }
        let h = StreamHeader { kind: StreamKind::STREAM_KIND_CONTROL.into(), ..Default::default() };
        let s = self.open_stream(&h).await?;
        let hc = H2Client::new(s).await.map_err(|e| self.explain(e))?;
        let mut held = self.0.control.lock().unwrap();
        if let Some(c) = held.as_ref().filter(|c| c.alive()) {
            hc.close();
            return Ok(c.clone());
        }
        *held = Some(hc.clone());
        Ok(hc)
    }

    /// A raw byte stream to a machine through the relay.
    pub async fn open_tunnel(&self, machine_id: &str) -> Result<Tunnel, Error> {
        let h = StreamHeader {
            kind: StreamKind::STREAM_KIND_TUNNEL.into(),
            machine_id: machine_id.into(),
            takes_refusal: true,
            ..Default::default()
        };
        let s = self.open_stream(&h).await?;
        Ok(Tunnel { s, state: TunnelState::Probe })
    }

    pub fn close(&self) {
        if let Some(c) = self.0.control.lock().unwrap().take() {
            c.close();
        }
        self.0.sess.close();
    }

    pub fn is_closed(&self) -> bool {
        self.0.sess.is_closed()
    }

    /// Resolves once the connection is gone.
    pub async fn closed(&self) {
        self.0.sess.closed().await
    }

    /// When the relay was last heard from on this connection.
    pub fn heard(&self) -> SystemTime {
        UNIX_EPOCH + Duration::from_nanos(self.0.shared.read.load(Ordering::Relaxed).max(0) as u64)
    }

    /// Waits for the relay to answer a ping.
    pub async fn ping(&self, within: Duration) -> Result<(), Error> {
        match tokio::time::timeout(within, self.0.sess.ping()).await {
            Err(_) => Err(Error::Timeout),
            Ok(Err(e)) => Err(Error::from(e)),
            Ok(Ok(_)) => Ok(()),
        }
    }

    pub fn same(&self, other: &RelayConn) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

enum TunnelState {
    /// Nothing read yet: a zero byte starts the relay's refusal.
    Probe,
    Refusal {
        buf: Vec<u8>,
        n: usize,
        want: usize,
    },
    Begun,
}

/// A tunnel as its opener has it: the relay's refusal, in place of the
/// machine's first bytes, is its error.
pub struct Tunnel {
    s: aide_yamux::Stream,
    state: TunnelState,
}

impl AsyncRead for Tunnel {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, out: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        loop {
            match &mut this.state {
                TunnelState::Begun => return Pin::new(&mut this.s).poll_read(cx, out),
                TunnelState::Probe => {
                    if out.remaining() == 0 {
                        return Poll::Ready(Ok(()));
                    }
                    let mut one = [0u8; 1];
                    let mut rb = ReadBuf::new(&mut one);
                    ready!(Pin::new(&mut this.s).poll_read(cx, &mut rb))?;
                    if rb.filled().is_empty() {
                        return Poll::Ready(Ok(()));
                    }
                    if one[0] != 0 {
                        this.state = TunnelState::Begun;
                        out.put_slice(&one);
                        return Poll::Ready(Ok(()));
                    }
                    this.state = TunnelState::Refusal { buf: vec![0; 4], n: 1, want: 4 };
                }
                TunnelState::Refusal { buf, n, want } => {
                    while *n < *want {
                        let mut rb = ReadBuf::new(&mut buf[*n..*want]);
                        ready!(Pin::new(&mut this.s).poll_read(cx, &mut rb))?;
                        if rb.filled().is_empty() {
                            return Poll::Ready(Err(io::Error::other(Error::other(
                                "read the relay's refusal: unexpected EOF",
                            ))));
                        }
                        *n += rb.filled().len();
                    }
                    if *want == 4 {
                        let len = u32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
                        if len > crate::frame::MAX_FRAME {
                            return Poll::Ready(Err(io::Error::other(Error::other(format!(
                                "read the relay's refusal: frame too large: {len}"
                            )))));
                        }
                        buf.resize(4 + len, 0);
                        *want = 4 + len;
                        continue;
                    }
                    let r = StreamRefusal::decode_from_slice(&buf[4..])
                        .map_err(|e| io::Error::other(Error::other(format!("read the relay's refusal: proto: {e}"))))?;
                    return Poll::Ready(Err(io::Error::other(Error::Refused {
                        reason: r.reason.clone(),
                        message: r.message.clone(),
                    })));
                }
            }
        }
    }
}

impl AsyncWrite for Tunnel {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().s).poll_write(cx, buf)
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().s).poll_flush(cx)
    }
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().s).poll_shutdown(cx)
    }
}
