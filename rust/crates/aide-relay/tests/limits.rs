//! What one connection may make the relay hold, and what it and the log say
//! past it (Go: `pkg/relay/limits_test.go`, 工单 #309).
//!
//! They run one at a time: the log's copy and the memory are this process's,
//! and the timings want the CPU.

mod common;

use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use aide_identity::Signer;
use aide_identity::pb::Persona;
use aide_peer::limits::{MAX_CONTROL_CALL, MAX_PUBLIC_CALL, MAX_STREAMS, REASON_BUSY, REASON_TOO_BIG};
use aide_peer::{Connector, Dialer, RelayConn};
use aide_proto::aide::relay::v1::*;
use aide_relay::ws::WsIo;
use aide_relay::{Config, read_frame, write_frame};
use aide_yamux::Session;
use common::*;
use futures_util::FutureExt;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::{TcpSocket, TcpStream};
use tokio::time::Sleep;
use tokio_tungstenite::MaybeTlsStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;

static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// A relay, the owner's device and a machine.
struct Rig {
    relay: Relay,
    device: Peer,
    machine: Peer,
    log: Arc<Mutex<String>>,
    /// The device's calls, on a connection of its own.
    owner: OwnerControlServiceClient<aide_peer::h2::H2Client>,
    _own: RelayConn,
    _one: tokio::sync::MutexGuard<'static, ()>,
}

impl Rig {
    /// One whose writes to a peer may wait stall (None: the relay's own).
    async fn new(write_stall: Option<Duration>) -> Rig {
        let _one = ONE_AT_A_TIME.lock().await;
        let log = aide_relay::log::capture();
        let cfg = Config { write_stall, ..Default::default() };
        let relay = Relay::with(tempfile::tempdir().unwrap(), cfg).await;
        let device = relay.set_up().await;
        let machine = relay.log_in(JoinKind::JOIN_KIND_MACHINE, "x").await;
        let _own = device.dial().await;
        let owner = owner(&_own).await;
        Rig { relay, device, machine, log, owner, _own, _one }
    }

    fn logged(&self, what: &str) -> usize {
        self.log.lock().unwrap().matches(what).count()
    }

    /// Waits for the machine to be online or not.
    async fn wait_machine(&self, online: bool) {
        for _ in 0..1500 {
            let req = ListMachinesRequest { online_only: true, ..Default::default() };
            if self.owner.list_machines(req).await.unwrap().into_owned().machines.is_empty() != online {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the machine's presence did not become {online} within 15 s");
    }

    /// Both ends connected, the machine serving each tunnel with `serve`.
    async fn connect<F: Future<Output = io::Result<()>> + Send + 'static>(
        &self,
        serve: impl Fn(aide_yamux::Stream) -> F + Send + 'static,
    ) -> RelayConn {
        let m = self.machine.dial().await;
        tokio::spawn(async move {
            while let Ok((st, _)) = m.accept_stream().await {
                tokio::spawn(serve(st));
            }
        });
        self.wait_machine(true).await;
        self.device.dial().await
    }

    async fn web_socket(&self) -> WsIo<MaybeTlsStream<TcpStream>> {
        let url = self.relay.url.replace("http://", "ws://") + "/v1/connect";
        let mut req = url.into_client_request().unwrap();
        req.headers_mut().insert("Sec-WebSocket-Protocol", HeaderValue::from_static(aide_relay::SUBPROTOCOL));
        WsIo::new(tokio_tungstenite::connect_async(req).await.unwrap().0)
    }

    /// The device's connection, admitted by hand; a yamux session's.
    async fn admitted(&self) -> WsIo<MaybeTlsStream<TcpStream>> {
        let mut io = self.web_socket().await;
        let ch: Challenge = read_frame(&mut io).await.unwrap();
        let signed = aide_relay::admit_message(&ch.relay_id, &ch.nonce, Role::ROLE_OWNER as i32);
        let hello = Hello {
            role: Role::ROLE_OWNER.into(),
            credentials: self.device.creds.clone().into(),
            proof: self.device.key.sign_message(&signed).unwrap(),
            protocol_version: 1,
            ..Default::default()
        };
        write_frame(&mut io, &hello).await.unwrap();
        io.flush().await.unwrap();
        let res: HelloResult = read_frame(&mut io).await.unwrap();
        assert!(res.ok, "{res:?}");
        io
    }
}

/// The header of a tunnel to a machine, as clients from before takes_refusal
/// send it.
async fn open_old(sess: &Session, machine_id: &str) -> io::Result<aide_yamux::Stream> {
    let mut st = sess.open().await?;
    let kind = StreamKind::STREAM_KIND_TUNNEL.into();
    let h = StreamHeader { kind, machine_id: machine_id.into(), ..Default::default() };
    write_frame(&mut st, &h).await.map_err(|_| io::Error::other("no header"))?;
    Ok(st)
}

async fn echo(st: aide_yamux::Stream) -> io::Result<()> {
    let (mut rd, mut wr) = tokio::io::split(st);
    tokio::io::copy(&mut rd, &mut wr).await?;
    wr.shutdown().await
}

/// Whether a tunnel to the machine carries bytes both ways.
async fn echoes<S: AsyncRead + AsyncWrite + Unpin>(st: &mut S) -> io::Result<()> {
    let both = async {
        st.write_all(b"\x16hello").await?;
        let mut b = [0; 6];
        st.read_exact(&mut b).await?;
        assert_eq!(&b, b"\x16hello");
        Ok(())
    };
    tokio::time::timeout(Duration::from_secs(10), both).await.expect("no echo")
}

/// A connection that reads slowly (at most 4 KiB every `nap`), or nothing at
/// all while `stopped`, as a suspended process does (its kernel still takes
/// the bytes in).
struct Slow {
    c: TcpStream,
    nap: Duration,
    stopped: Arc<AtomicBool>,
    asleep: Pin<Box<Sleep>>,
}

impl AsyncRead for Slow {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, out: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        std::task::ready!(self.asleep.as_mut().poll(cx));
        if self.stopped.load(Ordering::Relaxed) {
            self.asleep = Box::pin(tokio::time::sleep(Duration::from_millis(5)));
            cx.waker().wake_by_ref();
            return Poll::Pending;
        }
        let mut b = [0; 4 << 10];
        let most = b.len().min(out.remaining());
        let mut some = ReadBuf::new(&mut b[..most]);
        std::task::ready!(Pin::new(&mut self.c).poll_read(cx, &mut some))?;
        out.put_slice(some.filled());
        self.asleep = Box::pin(tokio::time::sleep(self.nap));
        Poll::Ready(Ok(()))
    }
}

impl AsyncWrite for Slow {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, b: &[u8]) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.c).poll_write(cx, b)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.c).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.c).poll_shutdown(cx)
    }
}

/// The machine's dialer over such a connection.
fn slow(r: &Rig, nap: Duration, receive_buffer: Option<u32>, stopped: Arc<AtomicBool>) -> Dialer {
    let to = r.relay.url.trim_start_matches("http://").parse().unwrap();
    let connector = Connector::InProcess(Arc::new(move || {
        let stopped = stopped.clone();
        async move {
            let s = TcpSocket::new_v4()?;
            if let Some(n) = receive_buffer {
                s.set_recv_buffer_size(n)?;
            }
            let (c, asleep) = (s.connect(to).await?, Box::pin(tokio::time::sleep(Duration::ZERO)));
            Ok(Box::new(Slow { c, nap, stopped, asleep }) as aide_peer::BoxIo)
        }
        .boxed()
    }));
    Dialer { connector, ..r.machine.dialer() }
}

/// Writes 32 KiB after 32 KiB until the tunnel ends, adding up what is taken.
async fn flood<S: AsyncWrite + Unpin>(st: &mut S, taken: &AtomicUsize) {
    let mut b = vec![0; 32 << 10];
    b[0] = 0x16;
    while let Ok(n) = st.write(&b).await {
        taken.fetch_add(n, Ordering::Relaxed);
    }
}

/// This process's resident memory, in MiB.
fn memory() -> i64 {
    let statm = std::fs::read_to_string("/proc/self/statm").unwrap_or_default();
    let pages: i64 = statm.split_whitespace().nth(1).and_then(|n| n.parse().ok()).unwrap_or(0);
    (pages * 4096) >> 20
}

/// A device that reads nothing of what machines send it holds its writer up,
/// not the relay's memory: each of its tunnels takes a window at most,
/// however long it goes on, and the rest of its connection works as before.
#[tokio::test(flavor = "multi_thread")]
async fn slow_reader_holds_up_its_writer_only() {
    const SLOW: usize = 16;
    let r = Rig::new(None).await;
    let written = Arc::new(AtomicUsize::new(0));
    let taken = written.clone();
    let c = r.connect(move |mut st| {
        let taken = taken.clone();
        async move {
            let first = st.read_u8().await?;
            if first == b'F' {
                flood(&mut st, &taken).await;
                return Ok(());
            }
            st.write_u8(first).await?;
            echo(st).await
        }
    });
    let c = c.await;
    let before = memory();
    let mut open = vec![];
    for _ in 0..SLOW {
        let mut st = c.open_tunnel(&r.machine.id()).await.unwrap();
        st.write_all(b"F").await.unwrap();
        open.push(st);
    }
    // Until nothing more is taken.
    let mut got = 0;
    for n in 0.. {
        tokio::time::sleep(Duration::from_millis(500)).await;
        let was = std::mem::replace(&mut got, written.load(Ordering::Relaxed));
        if got > 0 && got == was {
            break;
        }
        assert!(n < 30, "still taken after 15 s");
    }
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(written.load(Ordering::Relaxed), got, "more was taken from the machine");
    // A window at the reader and one at the relay, and what is in the copy.
    assert!(got <= SLOW * (9 << 18), "{} MiB taken for {SLOW} tunnels nobody reads", got >> 20);
    // All three ends are in this process; each window's buffer grows by
    // doubling.
    let grew = memory() - before;
    assert!(grew <= SLOW as i64 * 2 * 2 + 16, "{} MiB taken, the memory grew {grew} MiB", got >> 20);
    echoes(&mut c.open_tunnel(&r.machine.id()).await.unwrap()).await.unwrap();
    owner(&c).await.get_account(GetAccountRequest::default()).await.unwrap();
}

/// A machine that stops reading its connection altogether is disconnected
/// once a write waited the write stall, though it still sends; the log says
/// why, and it can connect again.
#[tokio::test(flavor = "multi_thread")]
async fn peer_that_takes_nothing_is_dropped() {
    let r = Rig::new(Some(Duration::from_millis(700))).await;
    let stopped = Arc::new(AtomicBool::new(false));
    let _stuck = slow(&r, Duration::ZERO, Some(16 << 10), stopped.clone()).dial().await.unwrap();
    r.wait_machine(true).await;
    let c = r.device.dial().await;
    stopped.store(true, Ordering::Relaxed);
    let written = Arc::new(AtomicUsize::new(0));
    let mut writers = tokio::task::JoinSet::new();
    for _ in 0..64 {
        // past what the kernel's buffers take
        let (mut rd, mut wr) = tokio::io::split(c.open_tunnel(&r.machine.id()).await.unwrap());
        let taken = written.clone();
        writers.spawn(async move {
            let ended = async { tokio::io::copy(&mut rd, &mut tokio::io::sink()).await.map(drop) };
            tokio::select! {
                _ = ended => {}
                () = flood(&mut wr, &taken) => {}
            }
        });
    }
    wait_for("drop in the log", || r.logged(r#"dropped="took nothing for 700ms""#) == 1).await;
    r.wait_machine(false).await;
    // The device's tunnels end with it, none hangs.
    tokio::time::timeout(Duration::from_secs(10), writers.join_all()).await.expect("a tunnel hangs");
    let mib = written.load(Ordering::Relaxed) >> 20;
    assert!(mib <= 64 * 2, "{mib} MiB taken");
    let _again = r.machine.dial().await;
    r.wait_machine(true).await;
}

/// A machine that takes what comes slowly (400 KB/s at most, far behind what
/// is sent to it) is slow, not stuck: a write to it waits some seconds for
/// room in a full send buffer, and it keeps its connection past the write
/// stall.
#[tokio::test(flavor = "multi_thread")]
async fn slow_link_is_kept() {
    let r = Rig::new(Some(Duration::from_secs(10))).await;
    let m = slow(&r, Duration::from_millis(10), None, Arc::default()).dial().await.unwrap();
    let got = Arc::new(AtomicUsize::new(0));
    let (conn, total) = (m.clone(), got.clone());
    tokio::spawn(async move {
        while let Ok((mut st, _)) = conn.accept_stream().await {
            let total = total.clone();
            tokio::spawn(async move {
                let mut b = vec![0; 32 << 10];
                while let Ok(n @ 1..) = st.read(&mut b).await {
                    total.fetch_add(n, Ordering::Relaxed);
                }
            });
        }
    });
    r.wait_machine(true).await;
    let c = r.device.dial().await;
    for _ in 0..32 {
        let mut st = c.open_tunnel(&r.machine.id()).await.unwrap();
        tokio::spawn(async move { flood(&mut st, &AtomicUsize::new(0)).await });
    }
    tokio::time::sleep(Duration::from_secs(15)).await;
    let was = got.load(Ordering::Relaxed);
    wait_for("more on the slow link", || got.load(Ordering::Relaxed) > was).await;
    assert!(!m.is_closed() && r.logged("dropped=") == 0, "dropped after {} KB", was >> 10);
}

/// The stream past MAX_STREAMS is refused, with words for the device and one
/// line in the log however often it tries; those open go on, and one closed
/// makes room. A client from before the refusal sees the tunnel closed.
#[tokio::test(flavor = "multi_thread")]
async fn too_many_streams() {
    let r = Rig::new(None).await;
    let c = r.connect(echo).await;
    let id = r.machine.id();
    let mut open = vec![];
    for _ in 0..MAX_STREAMS {
        let mut st = c.open_tunnel(&id).await.unwrap();
        echoes(&mut st).await.unwrap();
        open.push(st);
    }
    for _ in 0..5 {
        let e = echoes(&mut c.open_tunnel(&id).await.unwrap()).await.unwrap_err();
        let e = aide_peer::Error::from(e);
        assert!(e.reason() == REASON_BUSY && e.to_string().contains("128 connections open"), "one too many: {e}");
    }
    assert_eq!(r.logged("as many open as it may"), 1);
    echoes(&mut open[0]).await.unwrap();
    drop(open.pop());
    let mut room = false;
    for _ in 0..100 {
        room = echoes(&mut c.open_tunnel(&id).await.unwrap()).await.is_ok();
        if room {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(room, "no room for another");

    let sess = Session::client(r.admitted().await, Default::default());
    let mut open = vec![];
    let e = loop {
        let mut st = open_old(&sess, &id).await.unwrap();
        match echoes(&mut st).await {
            Ok(()) => open.push(st),
            Err(e) => break e,
        }
    };
    assert_eq!((open.len(), e.kind()), (MAX_STREAMS as usize, io::ErrorKind::UnexpectedEof), "{e}");
}

/// A peer that keeps opening streams and closes none of those refused is
/// disconnected, and the log says why.
#[tokio::test(flavor = "multi_thread")]
async fn hoarder_is_dropped() {
    let r = Rig::new(None).await;
    let sess = Session::client(r.admitted().await, Default::default());
    let hoard = async {
        let mut all = vec![];
        while let Ok(st) = open_old(&sess, "m_none").await {
            all.push(st);
        }
        sess.closed().await;
    };
    tokio::time::timeout(Duration::from_secs(15), hoard).await.expect("still connected");
    wait_for("reason in the log", || r.logged("streams open") == 1).await;
}

/// A call too large for the relay is refused with words for the apps, logged
/// once however often it is made, and the connection goes on; so is one by
/// anybody before logging in.
#[tokio::test(flavor = "multi_thread")]
async fn too_large_call() {
    let r = Rig::new(None).await;
    for _ in 0..3 {
        let persona = Persona { name: "x".repeat(MAX_CONTROL_CALL), ..Default::default() };
        let req = SavePersonaRequest { persona: persona.into(), ..Default::default() };
        let e = r.owner.save_persona(req).await.unwrap_err();
        assert_eq!(aide_peer::reason::of(&e), REASON_TOO_BIG);
        assert_eq!(says::<()>(Err(e)), "resource_exhausted: too large for the server: at most 4 MiB");
    }
    assert_eq!(r.logged("its request is too large"), 1);
    r.owner.get_account(GetAccountRequest::default()).await.unwrap();
    let req = LogInRequest { account: "x".repeat(MAX_PUBLIC_CALL), ..Default::default() };
    assert_eq!(aide_peer::reason::of(&r.relay.public().log_in(req).await.unwrap_err()), REASON_TOO_BIG);
}

/// Frames too large, as only a broken or hostile peer sends them: a first
/// message is answered, a stream's header refused alone, a WebSocket message
/// ends the connection (its close code: connect.rs); each in the log.
#[tokio::test(flavor = "multi_thread")]
async fn too_large_frames() {
    const TOO_LARGE: [u8; 4] = [0x7f, 0xff, 0xff, 0xff];
    let r = Rig::new(None).await;
    let mut io = r.web_socket().await;
    let _: Challenge = read_frame(&mut io).await.unwrap();
    io.write_all(&TOO_LARGE).await.unwrap();
    io.flush().await.unwrap();
    let res: HelloResult = read_frame(&mut io).await.unwrap();
    assert!(!res.ok && res.error == "the first message is too large", "{res:?}");
    assert_eq!(r.logged("its first message is too large"), 1);

    let _c = r.connect(echo).await;
    let sess = Session::client(r.admitted().await, Default::default());
    let mut st = sess.open().await.unwrap();
    st.write_all(&TOO_LARGE).await.unwrap();
    let end = tokio::time::timeout(Duration::from_secs(10), st.read(&mut [0])).await;
    assert_eq!(end.expect("still open").unwrap(), 0);
    assert_eq!(r.logged("its header is too large"), 1);
    echoes(&mut open_old(&sess, &r.machine.id()).await.unwrap()).await.unwrap();

    let mut io = r.admitted().await;
    let _ = io.write_all(&vec![0; 5 << 20]).await; // one message
    let _ = tokio::time::timeout(Duration::from_secs(10), io.read_to_end(&mut vec![])).await.expect("still connected");
    wait_for("reason in the log", || r.logged(r#"dropped="sent a message too large""#) == 1).await;
}
