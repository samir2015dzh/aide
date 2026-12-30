//! The client's dials: how calls share one, what a close does to one under
//! way, and what goes out with one, against a relay in this process that
//! admits as each test asks.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use aide_identity::pb::Credentials;
use aide_identity::{SoftwareKey, Trust};
use aide_proto::aide::relay::v1::{Challenge, Hello, HelloResult, Role, StreamHeader};
use tokio::io::{AsyncBufReadExt as _, BufReader};
use tokio::sync::{mpsc, oneshot, watch};
use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};

use crate::frame::{read_frame, write_frame};
use crate::h2::serve_h2;
use crate::relayconn::yamux_config;
use crate::ws::WsIo;
use crate::{BoxIo, Client, Connector, Dialer, LinkDial, Machine};

const LONG: Duration = Duration::from_secs(10);

/// The relay's end of io once upgraded, its challenge sent and Hello read.
async fn greet(io: tokio::io::DuplexStream) -> BufReader<WsIo<tokio::io::DuplexStream>> {
    #[allow(clippy::result_large_err)] // the callback's type is tungstenite's
    let aide = |_: &Request, mut r: Response| {
        r.headers_mut().insert("sec-websocket-protocol", http::HeaderValue::from_static("aide.v1"));
        Ok(r)
    };
    let ws = tokio_tungstenite::accept_hdr_async(io, aide).await.unwrap();
    let mut io = BufReader::new(WsIo::new(ws));
    let ch = Challenge { nonce: vec![0; 32], relay_id: "r".into(), ..Default::default() };
    write_frame(&mut io, &ch).await.unwrap();
    read_frame::<Hello, _>(&mut io).await.unwrap();
    io
}

/// A relay that admits whoever dials and keeps the connection.
async fn admit(io: tokio::io::DuplexStream) {
    let mut io = greet(io).await;
    write_frame(&mut io, &HelloResult { ok: true, ..Default::default() }).await.unwrap();
    aide_yamux::Session::server(io, yamux_config()).closed().await;
}

fn dialer(connector: Connector) -> Dialer {
    Dialer {
        relay_url: "http://relay".into(),
        role: Role::ROLE_CLIENT,
        key: SoftwareKey::generate(),
        credentials: Arc::new(Credentials::default),
        connector,
        pipeline: false,
        local: None,
        link: None,
    }
}

fn trust() -> Arc<Trust> {
    Arc::new(Trust::new("o_test"))
}

/// A client whose first relay connection was lost, and whose next dials wait
/// for the gate: each is counted, and told as it starts.
async fn lost() -> (Client, Arc<AtomicUsize>, mpsc::UnboundedReceiver<()>, watch::Sender<bool>) {
    let dials = Arc::new(AtomicUsize::new(0));
    let (told, mut started) = mpsc::unbounded_channel();
    let (gate, open) = watch::channel(false);
    let n = dials.clone();
    let connector = Connector::InProcess(Arc::new(move || {
        let first = n.fetch_add(1, Ordering::SeqCst) == 0;
        let _ = told.send(());
        let mut open = open.clone();
        Box::pin(async move {
            if !first {
                open.wait_for(|o| *o).await.map_err(io::Error::other)?;
            }
            let (a, b) = tokio::io::duplex(1 << 16);
            tokio::spawn(admit(b));
            Ok(Box::new(a) as BoxIo)
        })
    }));
    let c = Client::connect(dialer(connector), trust()).await.unwrap();
    started.recv().await.unwrap();
    c.drop_conn();
    c.conn().unwrap().closed().await;
    (c, dials, started, gate)
}

/// Closing a client does not wait for the dial under way (the owner closes
/// holding its own lock), and that dial then keeps nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_close_does_not_wait_for_a_dial() {
    let (c, _, mut started, gate) = lost().await;
    let d = c.clone();
    let call = tokio::spawn(async move { d.control().await.map(|_| ()) });
    started.recv().await.unwrap();
    let d = c.clone();
    let closed = tokio::task::spawn_blocking(move || d.close());
    tokio::time::timeout(Duration::from_secs(2), closed).await.expect("close waits for the dial under way").unwrap();
    gate.send_replace(true);
    assert!(call.await.unwrap().is_err(), "a call went through on a closed client");
    assert!(!c.connected(), "a closed client kept the connection it was dialing");
}

/// Calls that find the relay connection lost while another dials it wait for
/// that dial, and end on its connection.
#[tokio::test]
async fn calls_share_the_dial_under_way() {
    let (c, dials, mut started, gate) = lost().await;
    let (mut first, mut second) = (Box::pin(c.relay(LONG)), Box::pin(c.relay(LONG)));
    assert!(futures_util::poll!(&mut first).is_pending());
    started.recv().await.unwrap(); // held by the gate
    assert!(futures_util::poll!(&mut second).is_pending());
    assert_eq!(dials.load(Ordering::SeqCst), 2, "the second call dialed the relay as well");
    gate.send_replace(true);
    let (a, b) = tokio::join!(first, second);
    let (a, b) = (a.unwrap(), b.unwrap());
    assert!(a.same(&b) && a.same(&c.conn().unwrap()), "the calls did not end on the same connection");
    assert_eq!(dials.load(Ordering::SeqCst), 2);
    c.close();
}

/// A client reaching its machines through a link that opens with the gate;
/// a machine never answers /wait, and /ready says so. How many it dialed.
async fn linked() -> (Client, Arc<AtomicUsize>, watch::Sender<bool>, Arc<tokio::sync::Semaphore>) {
    let (gate, open) = watch::channel(true);
    let (dials, waiting) = (Arc::new(AtomicUsize::new(0)), Arc::new(tokio::sync::Semaphore::new(0)));
    let (n, w) = (dials.clone(), waiting.clone());
    let link: LinkDial = Arc::new(move |_| {
        n.fetch_add(1, Ordering::SeqCst);
        let (mut open, w) = (open.clone(), w.clone());
        Box::pin(async move {
            open.wait_for(|o| *o).await.map_err(io::Error::other)?;
            let (a, b) = tokio::io::duplex(1 << 16);
            let answer = move |r: http::Request<hyper::body::Incoming>| {
                let w = w.clone();
                async move {
                    if r.uri().path() == "/wait" {
                        w.add_permits(1);
                        std::future::pending::<()>().await;
                    }
                    Ok::<_, std::convert::Infallible>(http::Response::new("ready".to_string()))
                }
            };
            tokio::spawn(serve_h2(b, hyper::service::service_fn(answer)));
            Ok((Box::new(a) as BoxIo, "machine".to_string()))
        })
    });
    let d = Dialer { link: Some(link), ..dialer(Connector::Network) };
    (Client::connect(d, trust()).await.unwrap(), dials, gate, waiting)
}

async fn ready(m: &Machine) {
    let (_, body) = m.http().get("/ready").await.unwrap();
    assert_eq!(&body[..], b"ready");
}

/// Two calls fail on one tunnel, the second only once a new one took its
/// place: the new one stays.
#[tokio::test]
async fn a_late_failure_keeps_the_tunnel_that_replaced_its_own() {
    let (c, dials, _gate, waiting) = linked().await;
    let old = c.machine("m", LONG).await.unwrap();
    let wait = |m: Machine| tokio::spawn(async move { m.http().get("/wait").await.map(|_| ()) });
    let (first, second) = (wait(old.clone()), wait(old.clone()));
    drop(waiting.acquire_many(2).await.unwrap());
    first.abort();
    c.forget_machine(&old); // the first call's
    let failed = tokio::time::timeout(LONG, second).await.expect("the call on the dropped tunnel goes on").unwrap();
    assert!(failed.is_err());
    let new = c.machine("m", LONG).await.unwrap();
    assert!(!new.http().same(old.http()));
    ready(&new).await;
    c.forget_machine(&old); // the second call's, late
    assert!(c.machine("m", LONG).await.unwrap().http().same(new.http()), "the late failure closed the new tunnel");
    ready(&new).await;
    assert_eq!(dials.load(Ordering::SeqCst), 2);
}

/// Calls to one machine at once make one tunnel, each waiting for it no
/// longer than it was told.
#[tokio::test]
async fn calls_at_once_make_one_tunnel() {
    let (c, dials, gate, _) = linked().await;
    gate.send_replace(false);
    let mut calls: Vec<_> = (0..3).map(|_| Box::pin(c.machine("m", LONG))).collect();
    for call in &mut calls {
        assert!(futures_util::poll!(call).is_pending());
    }
    let hasty = c.machine("m", Duration::from_millis(50));
    let hasty = tokio::time::timeout(Duration::from_secs(2), hasty).await.expect("waits on");
    assert!(matches!(hasty, Err(crate::Error::Timeout)));
    gate.send_replace(true);
    let got = futures_util::future::join_all(calls).await;
    assert_eq!(dials.load(Ordering::SeqCst), 1);
    let got: Vec<Machine> = got.into_iter().map(Result::unwrap).collect();
    assert!(got.iter().all(|m| m.http().same(got[0].http())), "the calls have tunnels of their own");
}

/// A relay that admits (or refuses) whoever dials half a second late, or as
/// soon as something came after Hello: it says whether that was so, then
/// answers the control calls.
fn late_relay(ok: bool) -> (Connector, oneshot::Receiver<bool>) {
    let (told, early) = oneshot::channel();
    let told = std::sync::Mutex::new(Some(told));
    let connector = Connector::InProcess(Arc::new(move || {
        let (a, b) = tokio::io::duplex(1 << 16);
        let told = told.lock().unwrap().take().expect("dialed once");
        tokio::spawn(async move {
            let mut io = greet(b).await;
            let more = tokio::time::timeout(Duration::from_millis(500), io.fill_buf()).await;
            let _ = told.send(matches!(more, Ok(Ok(b)) if !b.is_empty()));
            let error = if ok { "" } else { "not you" }.to_string();
            write_frame(&mut io, &HelloResult { ok, error, ..Default::default() }).await.unwrap();
            if !ok {
                return io.get_mut().close_handshake().await;
            }
            let sess = aide_yamux::Session::server(io, yamux_config());
            let mut st = sess.accept().await.unwrap();
            read_frame::<StreamHeader, _>(&mut st).await.unwrap();
            let answer = |_| async { Ok::<_, std::convert::Infallible>(http::Response::new("ready".to_string())) };
            serve_h2(st, hyper::service::service_fn(answer)).await;
        });
        Box::pin(async move { Ok(Box::new(a) as BoxIo) })
    }));
    (connector, early)
}

/// A pipelined dial's first call goes out before the relay answers Hello,
/// and has the refusal when it is one; another dial waits for the answer.
#[tokio::test]
async fn a_pipelined_dial() {
    for (ok, pipeline) in [(true, true), (false, true), (true, false), (false, false)] {
        let (connector, early) = late_relay(ok);
        let conn = Dialer { pipeline, ..dialer(connector) }.dial().await;
        if !ok && !pipeline {
            let err = conn.err().expect("refused");
            assert!(err.is_admission(), "{err:?}");
            assert!(!early.await.unwrap());
            continue;
        }
        let conn = conn.unwrap();
        let call = async { conn.control().await?.get("/x").await }.await;
        assert_eq!(early.await.unwrap(), pipeline, "sent before the relay answered Hello");
        match call {
            Ok((_, body)) => assert!(ok && body == "ready"),
            Err(e) => {
                assert!(!ok, "{e}");
                let why = conn.explain(e);
                assert!(why.is_admission(), "{why:?}");
                assert!(conn.admitted(LONG).await.unwrap_err().is_admission());
            }
        }
        conn.close();
    }
}

/// A connection dropped before the relay answered is dialed again.
#[tokio::test]
async fn a_dropped_dial_is_tried_again() {
    let dials = Arc::new(AtomicUsize::new(0));
    let n = dials.clone();
    let connector = Connector::InProcess(Arc::new(move || {
        let (a, b) = tokio::io::duplex(1 << 16);
        if n.fetch_add(1, Ordering::SeqCst) > 0 {
            tokio::spawn(admit(b));
        }
        Box::pin(async move { Ok(Box::new(a) as BoxIo) })
    }));
    dialer(connector).dial().await.unwrap().close();
    assert_eq!(dials.load(Ordering::SeqCst), 2);
}

/// Why the relay takes no tunnel reaches the caller as the relay gave it,
/// with the reason the apps have words for (工单 #309).
#[tokio::test]
async fn a_refused_tunnel_says_why() {
    let connector = Connector::InProcess(Arc::new(|| {
        let (a, b) = tokio::io::duplex(1 << 16);
        tokio::spawn(async move {
            let mut io = greet(b).await;
            write_frame(&mut io, &HelloResult { ok: true, ..Default::default() }).await.unwrap();
            let sess = aide_yamux::Session::server(io, yamux_config());
            while let Ok(mut st) = sess.accept().await {
                let h: StreamHeader = read_frame(&mut st).await.unwrap();
                crate::limits::refuse(&mut st, &h, crate::limits::REASON_BUSY, "too many open").await;
            }
        });
        Box::pin(async move { Ok(Box::new(a) as BoxIo) })
    }));
    let c = Client::connect(dialer(connector), trust()).await.unwrap();
    let err = c.machine("m", LONG).await.err().expect("refused");
    assert_eq!((err.reason(), err.to_string().as_str()), (crate::limits::REASON_BUSY, "too many open"));
    c.close();
}
