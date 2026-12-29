//! The link (docs/cli.md, Go's link.go): one process per CLI home that keeps
//! the relay connection and the end-to-end tunnels between commands, as the
//! MCP gateway does for the agents it serves ([`Peer`]). A command reaches
//! the relay's control services and its machines through it, over a local
//! endpoint only this user can open, and starts it when none runs. Commands
//! of the Go and the Rust `aide` of one version share it.
//!
//! The link only carries calls: a command still checks its grant, lists the
//! machines and decides everything itself, with the files in its home. And
//! nothing depends on it: whenever the link does not answer, or says it
//! cannot vouch for its connection, the command connects by itself.

use std::convert::Infallible;
use std::io;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use aide_identity::pb::Credentials;
use aide_peer::h2::H2Client;
use aide_peer::{BoxIo, Client, LinkDial};
use bytes::Bytes;
use connectrpc::ConnectError;
use connectrpc::client::ClientBody;
use http_body_util::BodyExt;
use http_body_util::combinators::BoxBody;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

use crate::app::{App, VERSION, unnamed_machine};
use crate::errors::{Class, EXIT_USAGE, Failure, Result};
use crate::gotime;
use crate::home::{Home, State};
use crate::local::within;
use crate::peer::Peer;

/// linkTrust: the link hands out a relay connection it heard from within
/// this long (the relay pings every 15 s) while the computer's network
/// addresses are those it had; otherwise it pings first, for PING at most. A
/// connection that died while the computer slept or changed networks is so
/// never handed out.
const TRUST: Duration = Duration::from_secs(20);
const PING: Duration = Duration::from_millis(1500);

/// linkAnswer: how long a command waits for the link's answer about the
/// relay before it connects by itself; linkConnect: how long for its first
/// calls through it (the grant check and the machine list).
const ANSWER: Duration = Duration::from_secs(3);
pub(crate) const CONNECT: Duration = Duration::from_secs(5);

/// A command's first line to the link: its version (a link of another
/// version ends, and the next command starts its own), and the machine it
/// wants ("" for the relay's control services), with the name the relay last
/// listed it under: a tunnel on which the machine presented another (it was
/// renamed since) is made again.
#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct Request {
    version: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    machine: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    listed: String,
}

/// The link's line back. After an ok one the connection carries HTTP/2 to
/// the relay or the machine; name is the machine's, as it presented it in
/// the end-to-end handshake.
#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct Reply {
    ok: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    error: String,
}

/// Reads up to a newline, a byte at a time: what follows on the connection
/// is not this reader's.
async fn read_line(r: &mut (impl AsyncReadExt + Unpin)) -> io::Result<Vec<u8>> {
    let mut line = Vec::new();
    while line.len() < 4096 {
        match r.read_u8().await? {
            b'\n' => return Ok(line),
            b => line.push(b),
        }
    }
    Err(io::Error::other("line too long"))
}

async fn write_line(w: &mut (impl AsyncWriteExt + Unpin), v: &impl Serialize) -> io::Result<()> {
    let mut b = serde_json::to_vec(v)?;
    b.push(b'\n');
    w.write_all(&b).await?;
    w.flush().await
}

/// linkDial: how a Dialer reaches the relay ("") or a machine through this
/// home's link. When none answers it starts one, for the next command, and
/// fails: this command connects by itself.
pub(crate) fn dial(home: &Home, st: &Arc<Mutex<State>>) -> LinkDial {
    let (home, st) = (home.clone(), st.clone());
    Arc::new(move |machine_id: &str| {
        let (home, st, machine) = (home.clone(), st.clone(), machine_id.to_string());
        Box::pin(async move {
            let path = aide_base::paths::link(&home.dir);
            let mut conn = match within(Duration::from_millis(500), aide_local::dial(path)).await {
                Ok(c) => c,
                Err(e) => {
                    start();
                    return Err(e);
                }
            };
            let seen = st.lock().unwrap().seen();
            let listed = seen.into_iter().find(|m| m.id == machine && m.name != unnamed_machine(&m.id));
            // The link may have to reach the machine first, as this command
            // would.
            let limit = if machine.is_empty() { ANSWER } else { Duration::from_secs(20) };
            let req = Request { version: VERSION.into(), machine, listed: listed.map(|m| m.name).unwrap_or_default() };
            let res = within(limit, async {
                write_line(&mut conn, &req).await?;
                Ok(serde_json::from_slice::<Reply>(&read_line(&mut conn).await?)?)
            })
            .await?;
            if !res.ok {
                return Err(io::Error::other(format!("link: {}", res.error)));
            }
            Ok((Box::new(conn) as BoxIo, res.name))
        })
    })
}

/// startLink starts this home's link, apart from this command, once.
fn start() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let Ok(exe) = std::env::current_exe() else { return };
        let mut cmd = std::process::Command::new(exe);
        // Not in this command's folder, which it would keep in use.
        cmd.arg("link").current_dir(std::env::temp_dir());
        crate::sys::detach(&mut cmd);
        let _ = cmd.spawn();
    });
}

/// `aide link`: a home's link while it runs.
struct Link {
    home: Home,
    /// The pairing it serves: once the home holds another (or none), it ends.
    client: String,
    relay: String,
    owner: String,
    stop: CancellationToken,
    st: Mutex<Kept>,
}

struct Kept {
    /// The kept connection, and what it was made with.
    peer: Arc<Peer>,
    creds: Option<Credentials>,
    /// Commands connected now, and when the last one left.
    active: usize,
    used: Instant,
    /// The computer's addresses when the relay last answered.
    addrs: Vec<String>,
}

/// `aide link --idle`: serves home's link until no command used it for idle,
/// the home's pairing went or changed, or a command of another version
/// asked. It returns at once when the home is not paired or its link runs
/// already.
pub(crate) async fn run(a: &mut App, idle: Duration) -> Result<()> {
    if a.mem.is_some() {
        return Err(Failure::fail(EXIT_USAGE, "a caller that keeps the credentials keeps the connection too"));
    }
    let _held = a.stop.hold();
    if a.load().is_err() {
        return Ok(());
    }
    let Ok(_lock) = aide_base::flock::acquire(aide_base::paths::link_lock(&a.home.dir)) else {
        return Ok(());
    };
    let path = aide_base::paths::link(&a.home.dir);
    let ln = aide_local::listen(&path).map_err(|e| Failure::plain(e.to_string()))?;
    let k = Arc::new(Link {
        home: a.home.clone(),
        client: a.l().g.client_id.clone(),
        relay: a.relay_url.clone(),
        owner: a.owner_id.clone(),
        stop: a.stop.token.child_token(),
        st: Mutex::new(Kept {
            peer: Arc::default(),
            creds: None,
            active: 0,
            used: Instant::now(),
            addrs: local_addrs(),
        }),
    });
    tokio::spawn(k.clone().warm());
    let accept = {
        let k = k.clone();
        async move {
            while let Ok(conn) = ln.accept().await {
                tokio::spawn(k.clone().serve(conn));
            }
            std::future::pending::<()>().await
        }
    };
    let watch = async {
        loop {
            tokio::time::sleep(Duration::from_secs(5)).await;
            let unused = {
                let st = k.st.lock().unwrap();
                st.active == 0 && st.used.elapsed() > idle
            };
            if unused || std::fs::metadata(k.home.path("state.json")).is_err() {
                return;
            }
        }
    };
    tokio::select! {
        _ = k.stop.cancelled() => {}
        _ = accept => {}
        _ = watch => {}
    }
    k.stop.cancel();
    let _ = std::fs::remove_file(&path);
    k.st.lock().unwrap().peer.close();
    Ok(())
}

impl Link {
    /// The home as it is now: with the grant or the root chain a command
    /// adopted since.
    fn app(&self) -> Result<App> {
        let mut a = App::quiet(self.home.clone());
        a.load()?;
        Ok(a)
    }

    /// peerFor is the kept connection for a's credentials. When the home
    /// holds others than it was made with (a renewed, changed or re-issued
    /// grant, a longer root chain), it is made anew: the relay admitted the
    /// old one with the old grant and goes by that, and the machines were
    /// shown it. The commands still using the old one keep it until they end.
    fn peer_for(&self, a: &App) -> Arc<Peer> {
        let creds = a.credentials();
        let mut st = self.st.lock().unwrap();
        if st.creds.as_ref().is_some_and(|c| *c != creds) {
            st.peer.close();
            st.peer = Arc::default();
        }
        st.creds = Some(creds);
        st.peer.clone()
    }

    /// warm connects to the relay ahead of the next command.
    async fn warm(self: Arc<Self>) {
        let Ok(a) = self.app() else { return };
        if let Ok(c) = self.peer_for(&a).open(&a).await {
            let _ = c.control().await;
            c.close();
        }
    }

    /// serve answers one command's connection, then carries its calls until
    /// it closes.
    async fn serve(self: Arc<Self>, conn: aide_local::Conn) {
        self.st.lock().unwrap().active += 1;
        let stop = self.stop.clone();
        tokio::select! {
            _ = stop.cancelled() => {}
            _ = self.serve_conn(conn) => {}
        }
        let mut st = self.st.lock().unwrap();
        st.active -= 1;
        st.used = Instant::now();
    }

    async fn serve_conn(self: &Arc<Self>, mut conn: aide_local::Conn) {
        let answer = Duration::from_secs(30);
        let Ok(line) = within(answer, read_line(&mut conn)).await else { return };
        let Ok(req) = serde_json::from_slice::<Request>(&line) else { return };
        let refused = match self.open(&req).await {
            Ok((c, hc, n)) => {
                let name = n.as_ref().map(|n| n.name.clone()).unwrap_or_default();
                if within(answer, write_line(&mut conn, &Reply { ok: true, name, error: String::new() })).await.is_ok()
                {
                    carry(conn, hc, &c, n).await;
                }
                c.close();
                return;
            }
            Err(r) => r,
        };
        let _ = within(answer, write_line(&mut conn, &Reply { error: refused.why, ..Reply::default() })).await;
        if refused.ends {
            self.stop.cancel();
        }
    }

    /// What req asks for, on the kept connection.
    async fn open(self: &Arc<Self>, req: &Request) -> Result<(Client, H2Client, Option<aide_peer::Machine>), Refused> {
        let ends = |why: String| Refused { why, ends: true };
        if req.version != VERSION {
            return Err(ends(format!("this link is of version {VERSION}")));
        }
        let a = match self.app() {
            Ok(a) if a.l().g.client_id == self.client && a.relay_url == self.relay && a.owner_id == self.owner => a,
            _ => return Err(ends("this link served another pairing".into())),
        };
        if a.l().g.expires_at.as_option().is_some_and(|t| SystemTime::now() > gotime::of_ts(t)) {
            // The relay judges a grant when it admits a connection: a command
            // that connects by itself is told its grant expired.
            return Err(ends("the grant expired".into()));
        }
        let c = self.peer_for(&a).open(&a).await.map_err(|e| Refused::of(None, e))?;
        if !c.connected()
            && let Err(e) = c.relay(Duration::from_secs(30)).await
        {
            let r = Refused::of(Some(&c), e.into());
            c.close();
            return Err(r);
        }
        if !self.answers(&c).await {
            c.close();
            return Err(Refused { why: "the relay connection did not answer".into(), ends: false });
        }
        let r = async {
            if req.machine.is_empty() {
                let hc = c.control().await?;
                c.admitted(Duration::from_secs(30)).await?;
                return Ok((hc, None));
            }
            let within = Duration::from_secs(30);
            let mut n = c.machine(&req.machine, within).await?;
            if !req.listed.is_empty() && n.name != req.listed {
                c.forget_machine(&n); // renamed since this tunnel was made?
                n = c.machine(&req.machine, within).await?;
            }
            Ok((n.http().clone(), Some(n)))
        }
        .await;
        match r {
            Ok((hc, n)) => Ok((c, hc, n)),
            Err(e) => {
                let e: aide_peer::Error = e;
                let r = Refused::of(Some(&c), e.into());
                c.close();
                Err(r)
            }
        }
    }

    /// answers says whether the relay connection can be handed to a command:
    /// it was heard from a moment ago on the network the computer still has,
    /// or it answers a ping now. One that does not is closed, and dialed
    /// again for the next command.
    async fn answers(self: &Arc<Self>, c: &Client) -> bool {
        let addrs = local_addrs();
        let same = addrs == self.st.lock().unwrap().addrs;
        if same && gotime::since(c.heard()) < TRUST {
            return true;
        }
        if c.ping(PING).await.is_err() {
            c.drop_conn();
            tokio::spawn(self.clone().warm());
            return false;
        }
        self.st.lock().unwrap().addrs = addrs;
        true
    }
}

/// Why the link will not serve a command, and whether it ends: a relay that
/// no longer admits this agent (revoked) ends it, as the commands say so
/// themselves.
struct Refused {
    why: String,
    ends: bool,
}

impl Refused {
    fn of(c: Option<&Client>, e: Failure) -> Refused {
        let ends = e.is_class(&Class::Admission) || c.is_some_and(|c| c.refused().is_some());
        Refused { why: e.to_string(), ends }
    }
}

/// localAddrs is the computer's network addresses now.
fn local_addrs() -> Vec<String> {
    let mut out: Vec<String> =
        aide_base::netif::interface_addrs().into_iter().map(|(name, ip)| format!("{name} {ip}")).collect();
    out.sort();
    out
}

/// carryTo passes a command's calls on over hc until its connection closes,
/// each answer as it comes; a machine's tunnel that could not carry one is
/// made again for the next.
async fn carry(conn: aide_local::Conn, hc: H2Client, c: &Client, n: Option<aide_peer::Machine>) {
    let c = c.clone();
    let base = if n.is_some() { "https://machine" } else { "http://relay" };
    let service = hyper::service::service_fn(move |req: http::Request<hyper::body::Incoming>| {
        let (hc, c, n) = (hc.clone(), c.clone(), n.clone());
        async move {
            let answered = async {
                let (mut head, body) = req.into_parts();
                let path = head.uri.path_and_query().map(|p| p.as_str()).unwrap_or("/");
                head.uri = format!("{base}{path}").parse().ok()?;
                head.headers.remove(http::header::HOST);
                let body: ClientBody = body.map_err(|e| ConnectError::unavailable(e.to_string())).boxed();
                hc.request(http::Request::from_parts(head, body)).await.ok()
            }
            .await;
            Ok::<_, Infallible>(match answered {
                Some(r) => r.map(|b| b.boxed()),
                None => {
                    if let Some(n) = &n {
                        c.forget_machine(n);
                    }
                    let none: BoxBody<Bytes, hyper::Error> =
                        http_body_util::Empty::new().map_err(|e: Infallible| match e {}).boxed();
                    http::Response::builder().status(http::StatusCode::BAD_GATEWAY).body(none).unwrap()
                }
            })
        }
    });
    aide_peer::h2::serve_h2(conn, service).await;
}
