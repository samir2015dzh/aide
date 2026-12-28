//! `owner.go`'s relay connection (306–785): Run, dialing and keeping the
//! relay (`relay`, `connectOrKeep`, `keepRelay`, `reconnect`), the control
//! services on it, the status, checking a relay before logging in to it,
//! its public service, and keeping the identity a login gave.

use std::sync::Arc;
use std::time::{Duration, Instant};

use aide_identity::pb::{Credentials, RootChain, Signed};
use aide_identity::{SoftwareKey, Trust};
use aide_peer::{Client, Dialer};
use aide_proto::aide::local::v1::GetStatusResponse;
use aide_proto::aide::relay::v1::{
    GetInfoRequest, GetMCPRequest, OwnerControlServiceClient, RelayPublicServiceClient, Role,
};
use buffa::{Message as _, MessageField};
use bytes::Bytes;
use connectrpc::ErrorCode;
use connectrpc::client::{ClientBody, ClientConfig, ClientTransport};
use futures_util::future::BoxFuture;
use http_body_util::BodyExt as _;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::owner::{K_ACCOUNT, K_DEVICE_CERT, K_OWNER_ID, K_RELAY_URL, K_ROOT_CHAIN, K_ROOT_PUB, K_SIGNED_OUT, Owner};
use crate::{Error, Result, go_text, peer_err, plain};

/// The control services' client on the relay connection.
pub(crate) type Control = OwnerControlServiceClient<aide_peer::h2::H2Client>;

/// The relay's public service, over HTTP (`publicClient`).
pub(crate) type Public = RelayPublicServiceClient<PublicTransport>;

/// `relayDial`: a dial to the relay under way, which callers that come
/// meanwhile wait on. It ends with its error, if any, and `again`: it
/// ended because its caller left, so a caller that waited dials itself.
pub(crate) struct RelayDial {
    pub id: u64,
    pub end: watch::Receiver<Option<DialEnd>>,
}

#[derive(Clone)]
pub(crate) struct DialEnd {
    pub err: Option<Error>,
    pub again: bool,
}

/// How long a call may wait for the relay connection.
const RELAY_WITHIN: Duration = Duration::from_secs(30);

/// `requireInit`'s refusal.
pub(crate) fn err_not_set_up() -> Error {
    aide_peer::reason::new(ErrorCode::FailedPrecondition, "not_set_up", "Aide is not set up yet", &[])
}

/// `errSignedOut`.
pub(crate) fn err_signed_out() -> Error {
    aide_peer::reason::new(
        ErrorCode::FailedPrecondition,
        "signed_out",
        "this account is signed out on this device; sign in again",
        &[],
    )
}

/// `errLeft` ends a call the device left its owner during (工单 #239).
pub(crate) fn err_left() -> Error {
    Error::new(ErrorCode::FailedPrecondition, "this device left the owner")
}

/// `errStopped` refuses connecting a profile that does not run (工单 #239
/// O-03).
pub(crate) fn err_stopped() -> Error {
    Error::new(ErrorCode::Unavailable, "this account is not running on this device")
}

/// Whether the client's relay connection is gone (Go's `<-c.Done()`): the
/// client is to be replaced.
pub(crate) fn done(c: &Client) -> bool {
    c.is_closed() || c.conn().is_none_or(|x| x.is_closed())
}

/// Waits until the client's relay connection is gone.
async fn closed(c: &Client) {
    if let Some(conn) = c.conn() {
        conn.closed().await;
    }
}

/// The control services' client on an HTTP/2 connection to the relay.
pub(crate) fn control_client(h: aide_peer::h2::H2Client) -> Control {
    OwnerControlServiceClient::new(h, ClientConfig::new("http://relay".parse().unwrap()))
}

/// Clears the dial under way, as its caller leaves mid-way: a caller that
/// waited on it dials itself.
struct DialGuard<'a> {
    o: &'a Owner,
    id: u64,
    tx: Option<watch::Sender<Option<DialEnd>>>,
}

impl DialGuard<'_> {
    fn finish(mut self, end: DialEnd) {
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(Some(end));
        }
    }
}

impl Drop for DialGuard<'_> {
    fn drop(&mut self) {
        if let Some(tx) = self.tx.take() {
            let mut s = self.o.state.lock().unwrap();
            if s.dialing.as_ref().is_some_and(|d| d.id == self.id) {
                s.dialing = None;
            }
            drop(s);
            let _ = tx.send(Some(DialEnd { err: None, again: true }));
        }
    }
}

/// Aborts a task when dropped.
struct AbortOnDrop<T>(Option<tokio::task::JoinHandle<T>>);

impl<T> Drop for AbortOnDrop<T> {
    fn drop(&mut self) {
        if let Some(h) = self.0.take() {
            h.abort();
        }
    }
}

impl Owner {
    /// `Run` keeps background work going: the local execution machine (if
    /// enabled) and the owner relay connection, until ctx is cancelled. A
    /// profile that is signed out does neither.
    ///
    pub async fn run(self: &Arc<Self>, ctx: CancellationToken) {
        let signed_out = {
            let mut s = self.state.lock().unwrap();
            s.run = Some(ctx.clone());
            s.run_id = next_id();
            s.signed_out
        };
        if signed_out {
            ctx.cancelled().await;
            return;
        }
        if ((self.st.get_or_empty(crate::owner::K_LOCAL_MACHINE) == b"1" && self.initialized()) || self.machine_only())
            && let Err(e) = self.start_local_machine()
        {
            self.warn("local machine did not start", &[("err", go_text(&e))]);
        }
        tokio::spawn(self.clone().name_pending(ctx.clone()));
        let (o, c) = (self.clone(), ctx.clone());
        tokio::spawn(async move { o.settle_continues(c).await });
        self.stay_connected(&ctx).await;
        {
            let mut s = self.state.lock().unwrap();
            s.stopped = true;
            if let Some(c) = s.client.take() {
                if s.kept.as_ref().is_some_and(|k| k.same(&c)) {
                    s.client = Some(c);
                } else {
                    c.close();
                }
            }
        }
        self.stop_local_machine().await;
    }

    /// `stayConnected` keeps the relay connection up once set up, so the
    /// relay sees the owner online and pairing requests reach it without
    /// waiting for the next call.
    async fn stay_connected(self: &Arc<Self>, ctx: &CancellationToken) {
        let mut backoff = Duration::from_secs(1);
        let mut warned = false;
        while !ctx.is_cancelled() {
            let mut up: Option<Client> = None;
            if self.initialized() {
                let started = Instant::now();
                let r = tokio::select! {
                    r = self.relay() => Some(r),
                    _ = ctx.cancelled() => None,
                };
                match r {
                    Some(Ok(c)) => {
                        warned = false;
                        self.info("owner: relay connected", &[("after", go_ms(started.elapsed()))]);
                        self.kick_screens();
                        up = Some(c);
                    }
                    Some(Err(e)) if !warned && !ctx.is_cancelled() => {
                        warned = true;
                        self.warn("owner: relay unreachable", &[("err", go_text(&e)), ("retry_in", go_dur(backoff))]);
                    }
                    _ => {}
                }
            }
            if let Some(c) = up {
                let since = Instant::now();
                tokio::select! {
                    _ = ctx.cancelled() => continue,
                    _ = closed(&c) => {}
                }
                self.info("owner: relay disconnected", &[]);
                self.kick_screens();
                let refused = c.refused();
                if refused.is_none() && since.elapsed() >= backoff {
                    backoff = Duration::from_secs(1);
                    continue;
                }
                if let Some(e) = refused {
                    // Refused after admission was pipelined: wait as for a
                    // failed dial.
                    let o = self.clone();
                    tokio::spawn(async move { o.check_removed(Some(e.to_string())).await });
                }
                // Else it dropped as soon as it was up (a middlebox that
                // cuts it after the upgrade): wait as for a failed dial too
                // (工单 #239 O-L04).
            }
            tokio::select! {
                _ = ctx.cancelled() => {}
                _ = tokio::time::sleep(backoff) => {}
            }
            if self.initialized() {
                backoff = (backoff * 2).min(Duration::from_secs(10));
            }
        }
    }

    /// `kickScreens` has the screens look again now (the status changed).
    pub(crate) fn kick_screens(&self) {
        self.rep.kick();
    }

    /// `requireInit`.
    pub(crate) fn require_init(&self) -> Result<()> {
        if !self.initialized() {
            return Err(err_not_set_up());
        }
        if self.is_signed_out() {
            return Err(err_signed_out());
        }
        Ok(())
    }

    /// `isSignedOut`.
    pub(crate) fn is_signed_out(&self) -> bool {
        self.state.lock().unwrap().signed_out
    }

    /// `credentials`: what this device presents to the relay.
    pub(crate) fn credentials(&self) -> Credentials {
        use aide_identity::pb::__buffa::oneof::credentials::Subject;
        let s = self.state.lock().unwrap();
        Credentials {
            root_chain: s.trust.as_ref().and_then(|t| t.root_chain()).map(MessageField::some).unwrap_or_default(),
            subject: Some(Subject::DeviceCert(Box::new(s.device_cert.clone().unwrap_or_default()))),
            ..Default::default()
        }
    }

    /// `relay` returns the owner's relay connection, (re)connecting as
    /// needed. It dials without the state's lock, so that what only reads
    /// (the status, the lists the replica holds) never waits on the
    /// network; a caller that comes while a dial is under way waits for
    /// that one. Admission is pipelined: the first calls, and end-to-end
    /// handshakes with the machines last seen online, go out with it
    /// (stayConnected notices a refusal). A connection kept over a pause is
    /// tried meanwhile (connectOrKeep).
    ///
    /// Go's caller context is the future: a caller that leaves (drops it)
    /// mid-dial leaves the dial, and one that waited dials itself.
    pub(crate) async fn relay(self: &Arc<Self>) -> Result<Client> {
        self.require_init()?;
        loop {
            enum Next<'a> {
                Have(Client),
                Wait(watch::Receiver<Option<DialEnd>>),
                Dial(Box<Dialer>, Option<Client>, DialGuard<'a>),
            }
            let next = {
                let mut s = self.state.lock().unwrap();
                if s.stopped {
                    return Err(err_stopped());
                }
                let mut kept = None;
                let mut have = None;
                if let Some(c) = s.client.clone() {
                    if done(&c) {
                        s.client = None;
                        // So that whoever still holds it does not dial again
                        // in it (工单 #239 O-L01).
                        c.close();
                    } else if !s.kept.as_ref().is_some_and(|k| k.same(&c)) {
                        have = Some(c);
                    } else {
                        kept = Some(c);
                    }
                }
                if let Some(c) = have {
                    Next::Have(c)
                } else if let Some(w) = s.dialing.as_ref() {
                    Next::Wait(w.end.clone())
                } else {
                    let Some(d) = self.dialer_locked(&s) else {
                        return Err(aide_peer::reason::new(
                            ErrorCode::FailedPrecondition,
                            "no_relay",
                            "no relay configured",
                            &[],
                        ));
                    };
                    let (tx, rx) = watch::channel(None);
                    let id = next_id();
                    s.dialing = Some(RelayDial { id, end: rx });
                    Next::Dial(Box::new(d), kept, DialGuard { o: self, id, tx: Some(tx) })
                }
            };
            let (d, kept, guard) = match next {
                Next::Have(c) => return Ok(c),
                Next::Wait(mut end) => {
                    let got = end.wait_for(|e| e.is_some()).await.ok().and_then(|e| e.clone());
                    match got {
                        Some(DialEnd { err: Some(e), again: false }) => return Err(e),
                        _ => continue,
                    }
                }
                Next::Dial(d, kept, guard) => (*d, kept, guard),
            };
            let trust = self.state.lock().unwrap().trust.clone();
            let Some(trust) = trust else {
                self.state.lock().unwrap().dialing = None;
                guard.finish(DialEnd { err: Some(err_left()), again: false });
                return Err(err_left());
            };
            let r = connect_or_keep(d, trust, kept.clone()).await;
            let mut s = self.state.lock().unwrap();
            s.dialing = None;
            let c = match r {
                Ok(c) if s.stopped || s.signed_out || s.owner_id.is_empty() => {
                    // It stopped, signed out or left while this dialed:
                    // nothing would close the connection (工单 #239 O-03,
                    // O-L03).
                    drop(s);
                    if !kept.as_ref().is_some_and(|k| k.same(&c)) {
                        c.close();
                    }
                    guard.finish(DialEnd { err: Some(err_stopped()), again: false });
                    return Err(err_stopped());
                }
                Ok(c) => c,
                Err(e) => {
                    s.kept = None;
                    drop(s);
                    if e.is_admission() {
                        let o = self.clone();
                        let why = e.to_string();
                        tokio::spawn(async move { o.check_removed(Some(why)).await });
                    }
                    let err = Error::new(ErrorCode::Unavailable, format!("relay unreachable: {e}"));
                    guard.finish(DialEnd { err: Some(err.clone()), again: false });
                    return Err(err);
                }
            };
            s.client = Some(c.clone());
            s.kept = None;
            drop(s);
            // Before the callers waiting wake, so that they join these
            // handshakes.
            c.warm(&self.seen_online());
            guard.finish(DialEnd { err: None, again: false });
            if kept.as_ref().is_some_and(|k| k.same(&c)) {
                return Ok(c);
            }
            let o = self.clone();
            let c2 = c.clone();
            tokio::spawn(async move { o.fetch_mcp_on(&c2).await });
            let o = self.clone();
            let c2 = c.clone();
            tokio::spawn(async move { o.refresh_cards_on(&c2).await });
            let o = self.clone();
            let c2 = c.clone();
            tokio::spawn(async move {
                // Admitted: not removed (with admission pipelined, only
                // once the relay said so).
                if c2.admitted(Duration::from_secs(30)).await.is_ok() {
                    let mut s = o.state.lock().unwrap();
                    if s.client.as_ref().is_some_and(|x| x.same(&c2)) {
                        s.removed = false;
                    }
                }
            });
            return Ok(c);
        }
    }

    /// `keepRelay` keeps the relay connection over a pause, to be tried
    /// again before it is dialed again (connectOrKeep).
    pub(crate) fn keep_relay(&self) {
        let mut s = self.state.lock().unwrap();
        s.kept = s.client.clone();
    }

    /// `reconnect` verifies whether the active relay connection still
    /// answers a ping before dropping it and restarting the replica.
    /// Transient network events (e.g. iOS path changes) can fire without
    /// disrupting an active socket.
    pub(crate) fn reconnect(self: &Arc<Self>) {
        let (c, run) = {
            let s = self.state.lock().unwrap();
            (s.client.clone(), s.run.clone())
        };
        let Some(c) = c else {
            self.rep.restart();
            return;
        };
        let o = self.clone();
        tokio::spawn(async move {
            if c.ping(Duration::from_millis(500)).await.is_ok() {
                return;
            }
            let still = {
                let mut s = o.state.lock().unwrap();
                let still = s.client.as_ref().is_some_and(|x| x.same(&c));
                if still {
                    s.client = None;
                }
                if s.kept.as_ref().is_some_and(|x| x.same(&c)) {
                    s.kept = None;
                }
                still
            };
            c.close();
            if still && !run.is_some_and(|r| r.is_cancelled()) {
                o.rep.restart();
            }
        });
    }

    /// `fetchMCPOn` learns the relay's MCP address over the connection c
    /// that just opened, without redialing if c has already dropped (工单
    /// #253).
    pub(crate) async fn fetch_mcp_on(&self, c: &Client) {
        let Ok(ctl) = self.control_on(c).await else {
            return;
        };
        let r = tokio::time::timeout(Duration::from_secs(10), ctl.get_mcp(GetMCPRequest::default())).await;
        let Ok(r) = r else {
            return;
        };
        let Some((url, old)) = mcp_answer(r.map(|x| x.into_owned().url)) else {
            return;
        };
        let mut s = self.state.lock().unwrap();
        s.mcp_url = url;
        s.mcp_old = old;
    }

    /// `controlOn`: the control services on c, without dialing.
    pub(crate) async fn control_on(&self, c: &Client) -> Result<Control> {
        let h = c.control_no_dial().await.map_err(peer_err)?;
        Ok(control_client(h))
    }

    /// `control`: the control services, and the client they are on.
    pub(crate) async fn control(self: &Arc<Self>) -> Result<(Control, Client)> {
        let c = self.relay().await?;
        let h = c.control_within(RELAY_WITHIN).await.map_err(peer_err)?;
        Ok((control_client(h), c))
    }

    /// `Status`.
    pub fn status(&self) -> GetStatusResponse {
        let mut st = self.owner_status();
        if !st.initialized && self.machine_only() {
            self.machine_only_status(&mut st);
        }
        st.state_limits = MessageField::some(self.state_limits());
        st
    }

    /// `ownerStatus`.
    fn owner_status(&self) -> GetStatusResponse {
        let s = self.state.lock().unwrap();
        let mut st = GetStatusResponse {
            initialized: !s.owner_id.is_empty(),
            owner_id: s.owner_id.clone(),
            relay_url: s.relay_url.clone(),
            version: crate::machinebits::VERSION.to_string(),
            ..Default::default()
        };
        st.relay_connected = s.client.as_ref().is_some_and(|c| !done(c));
        if let Some(n) = s.local_machine.as_ref() {
            st.local_machine_enabled = true;
            st.local_machine_id = n.machine_id();
            st.local_machine_name = n.name();
        }
        if !s.owner_id.is_empty() {
            st.mcp_url = s.mcp_url.clone();
            st.relay_older_than_mcp = s.mcp_old;
        }
        if let Some(p) = s.root_pub.as_ref()
            && !s.owner_id.is_empty()
        {
            st.device_key_id = aide_identity::key_id(p);
        }
        st.removed = s.removed;
        st.signed_out = s.signed_out;
        st.account = s.account.clone();
        if s.owner_id.is_empty() {
            st.erased = s.erased.clone().map(MessageField::some).unwrap_or_default();
        }
        st
    }

    /// `checkRelay` makes sure this network reaches the relay, by HTTPS
    /// and by WebSocket, before logging in: a company network or proxy that
    /// blocks it fails here, with nothing created or signed.
    pub(crate) async fn check_relay(&self, relay_url: &str) -> Result<()> {
        let check = async {
            self.public_client(relay_url).get_info(GetInfoRequest::default()).await.map_err(|e| text_of(&e))?;
            aide_peer::relayconn::probe(relay_url, &self.cfg.connector, Duration::from_secs(15))
                .await
                .map_err(|e| e.to_string())
        };
        let r = match tokio::time::timeout(Duration::from_secs(15), check).await {
            Ok(r) => r,
            Err(_) => Err("context deadline exceeded".to_string()),
        };
        let Err(why) = r else {
            return Ok(());
        };
        let host = relay_url.strip_prefix("https://").unwrap_or(relay_url);
        let host = host.strip_prefix("http://").unwrap_or(host);
        // The apps recognise this form and say it in the person's
        // language.
        Err(Error::new(ErrorCode::Unavailable, format!("relay unreachable ({host}): {why}")))
    }

    /// `publicClient`: the relay's public service at relay_url.
    pub(crate) fn public_client(&self, relay_url: &str) -> Public {
        let base = relay_url.trim_end_matches('/');
        let uri = base.parse().unwrap_or_else(|_| "http://invalid".parse().unwrap());
        RelayPublicServiceClient::new(PublicTransport { connector: self.cfg.connector.clone() }, ClientConfig::new(uri))
    }

    /// `saveIdentity`: keeps what a login gave, in one commit.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn save_identity(
        &self,
        owner_id: &str,
        relay_url: &str,
        root_pub: &[u8],
        chain: &RootChain,
        device: SoftwareKey,
        device_cert: &Signed,
        account: &str,
    ) -> Result<()> {
        let trust = Trust::new(owner_id);
        trust.accept_root_chain(chain).map_err(plain)?;
        trust.verify_device_cert(device_cert).map_err(plain)?;
        device.save(&self.cfg.data_dir.join("keys").join("device.key")).map_err(plain)?;
        let b = chain.encode_to_vec();
        let dc = device_cert.encode_to_vec();
        // In one commit: a crash or a failed write part way would leave a
        // profile load refuses, or one set up without its cert (工单 #239
        // O-08).
        self.st.set_all(&[
            (K_OWNER_ID, owner_id.as_bytes()),
            (K_RELAY_URL, relay_url.as_bytes()),
            (K_ROOT_PUB, root_pub),
            (K_ROOT_CHAIN, &b),
            (K_ACCOUNT, account.as_bytes()),
            (K_SIGNED_OUT, b""),
            (K_DEVICE_CERT, &dc),
        ])?;
        let pub_key = aide_identity::parse_public_key(root_pub).ok();
        let mut s = self.state.lock().unwrap();
        if let Some(c) = s.client.take() {
            c.close();
        }
        s.owner_id = owner_id.to_string();
        s.relay_url = relay_url.to_string();
        s.root_pub = pub_key;
        s.trust = Some(Arc::new(trust));
        s.device = Some(Arc::new(device));
        s.device_cert = Some(device_cert.clone());
        s.account = account.to_string();
        s.signed_out = false;
        Ok(())
    }

    /// `dialerLocked`: how this device dials the relay, as the owner.
    fn dialer_locked(self: &Arc<Self>, s: &crate::owner::State) -> Option<Dialer> {
        if s.owner_id.is_empty() {
            return None;
        }
        let device = s.device.as_ref()?;
        s.trust.as_ref()?;
        let o = Arc::downgrade(self);
        Some(Dialer {
            relay_url: s.relay_url.clone(),
            role: Role::ROLE_OWNER,
            key: (**device).clone(),
            credentials: Arc::new(move || o.upgrade().map(|o| o.credentials()).unwrap_or_default()),
            connector: self.cfg.connector.clone(),
            pipeline: true,
            local: None,
            link: None,
        })
    }
}

/// A process-wide counter for telling dials and runs apart.
pub(crate) fn next_id() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(1);
    N.fetch_add(1, Ordering::Relaxed)
}

/// `connectOrKeep` dials the relay. With kept, the connection kept over a
/// pause, it pings that one meanwhile and keeps it if it answers first:
/// after a short pause it mostly still works, and keeping it saves the
/// dial's round trips and the machines' handshakes (their connections
/// through it are kept too). After a long one it may be dead without a
/// word, and the dial is no later for it. The one not kept is closed.
async fn connect_or_keep(
    d: Dialer,
    trust: Arc<Trust>,
    kept: Option<Client>,
) -> std::result::Result<Client, aide_peer::Error> {
    let Some(kept) = kept else {
        return Client::connect(d, trust).await;
    };
    let mut dial = AbortOnDrop(Some(tokio::spawn(Client::connect(d, trust))));
    let pinged = kept.clone();
    let ping = async move { pinged.ping(Duration::from_secs(20)).await };
    tokio::pin!(ping);
    let (mut dialing, mut pinging) = (true, true);
    let mut err = aide_peer::Error::Closed;
    while dialing || pinging {
        tokio::select! {
            r = &mut ping, if pinging => {
                pinging = false;
                if r.is_ok() {
                    if dialing && let Some(h) = dial.0.take() {
                        tokio::spawn(async move {
                            if let Ok(Ok(c)) = h.await {
                                c.close();
                            }
                        });
                    }
                    return Ok(kept);
                }
            }
            r = async { dial.0.as_mut().unwrap().await }, if dialing => {
                dialing = false;
                dial.0 = None;
                match r {
                    Ok(Ok(c)) => {
                        kept.close();
                        return Ok(c);
                    }
                    Ok(Err(e)) => err = e,
                    Err(_) => err = aide_peer::Error::Closed,
                }
            }
        }
    }
    kept.close();
    Err(err)
}

/// `mcpAnswer` is what GetMCP's answer says: the relay's MCP address (""
/// when its MCP is off), or that the relay is older than GetMCP (it does
/// not know the call); None when it did not answer (asked again at the
/// next connection).
pub(crate) fn mcp_answer(r: std::result::Result<String, Error>) -> Option<(String, bool)> {
    match r {
        Ok(url) => Some((url, false)),
        Err(e) if e.code == ErrorCode::Unimplemented => Some((String::new(), true)),
        Err(_) => None,
    }
}

/// `normalizeRelayURL`.
pub(crate) fn normalize_relay_url(s: &str) -> String {
    let s = s.trim();
    let s = s.strip_suffix('/').unwrap_or(s);
    if s.contains("://") {
        return s.to_string();
    }
    // A relay reached by its IP address gets no certificate (it gets them
    // for a domain name): plain HTTP, which the apps warn about.
    let host = split_host_port(s).unwrap_or(s);
    if host.trim_start_matches('[').trim_end_matches(']').parse::<std::net::IpAddr>().is_ok() {
        return format!("http://{s}");
    }
    format!("https://{s}")
}

/// Go's `net.SplitHostPort`'s host, when s is host:port.
fn split_host_port(s: &str) -> Option<&str> {
    if let Some(rest) = s.strip_prefix('[') {
        let (h, after) = rest.split_once(']')?;
        return after.strip_prefix(':').map(|_| h);
    }
    let (h, _) = s.rsplit_once(':')?;
    if h.contains(':') {
        return None; // too many colons
    }
    Some(h)
}

/// What checkRelay says of a call's error: a connect error's message
/// ("403 Forbidden", from whatever answered instead of the relay).
fn text_of(e: &Error) -> String {
    e.message.clone().unwrap_or_else(|| e.code.as_str().to_string())
}

/// Go's `time.Duration.String()` of a whole number of seconds (the
/// backoffs).
fn go_dur(d: Duration) -> String {
    format!("{}s", d.as_secs())
}

/// Go's `Duration.Round(time.Millisecond).String()`.
fn go_ms(d: Duration) -> String {
    let ms = d.as_millis();
    if ms == 0 {
        return "0s".into();
    }
    if ms < 1000 {
        return format!("{ms}ms");
    }
    let s = ms as f64 / 1000.0;
    let mut t = format!("{s:.3}");
    while t.ends_with('0') {
        t.pop();
    }
    if t.ends_with('.') {
        t.pop();
    }
    format!("{t}s")
}

/// `cfg.HTTPClient` for the relay's public service: one HTTP/1.1
/// connection a call, over the network (TLS for https) or to the relay in
/// this process.
#[derive(Clone)]
pub(crate) struct PublicTransport {
    pub connector: aide_peer::Connector,
}

impl ClientTransport for PublicTransport {
    type ResponseBody = http_body_util::combinators::BoxBody<Bytes, hyper::Error>;
    type Error = Error;

    fn send(
        &self,
        req: http::Request<ClientBody>,
    ) -> BoxFuture<'static, std::result::Result<http::Response<Self::ResponseBody>, Error>> {
        let connector = self.connector.clone();
        Box::pin(async move {
            let url = req.uri().to_string();
            let authority = req.uri().authority().map(|a| a.to_string()).unwrap_or_default();
            // Go's net/http: `Post "url": err`.
            let fail = |e: String| Error::new(ErrorCode::Unavailable, format!("Post \"{url}\": {e}"));
            let io = aide_peer::relayconn::connect_io(&connector, &url)
                .await
                .map_err(|e| fail(dial_text(&authority, &url, &e)))?;
            let (mut send, conn) = hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(io))
                .await
                .map_err(|e| fail(e.to_string()))?;
            tokio::spawn(async move {
                let _ = conn.await;
            });
            let (mut parts, body) = req.into_parts();
            let path = parts.uri.path_and_query().map(|p| p.as_str().to_string()).unwrap_or_else(|| "/".into());
            parts.uri = path.parse().map_err(|e: http::uri::InvalidUri| fail(e.to_string()))?;
            parts
                .headers
                .insert(http::header::HOST, http::HeaderValue::from_str(&authority).map_err(|e| fail(e.to_string()))?);
            let res =
                send.send_request(http::Request::from_parts(parts, body)).await.map_err(|e| fail(e.to_string()))?;
            if let Some(e) = not_connect(&res) {
                return Err(e);
            }
            Ok(res.map(|b| b.boxed()))
        })
    }
}

/// connect-go's error for a response that is not the relay's: one that
/// failed with anything but a Connect error's JSON (a proxy's page, say)
/// is its HTTP status ("403 Forbidden"), coded as connect-go codes it.
fn not_connect<B>(res: &http::Response<B>) -> Option<Error> {
    let st = res.status();
    if st == http::StatusCode::OK {
        return None;
    }
    let ct = res.headers().get(http::header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("");
    if ct == "application/json" || ct == "application/json; charset=utf-8" {
        return None;
    }
    let reason = res
        .extensions()
        .get::<hyper::ext::ReasonPhrase>()
        .map(|r| String::from_utf8_lossy(r.as_bytes()).into_owned())
        .or_else(|| st.canonical_reason().map(str::to_string))
        .unwrap_or_default();
    let code = match st.as_u16() {
        400 => ErrorCode::Internal,
        401 => ErrorCode::Unauthenticated,
        403 => ErrorCode::PermissionDenied,
        404 => ErrorCode::Unimplemented,
        429 | 502 | 503 | 504 => ErrorCode::Unavailable,
        _ => ErrorCode::Unknown,
    };
    Some(Error::new(code, format!("{} {reason}", st.as_u16())))
}

/// Go's words for a failed dial (`dial tcp host:port: connect: connection
/// refused`), where the io error says no more.
fn dial_text(authority: &str, url: &str, e: &std::io::Error) -> String {
    let tls = url.starts_with("https://");
    let addr = if authority.rsplit_once(':').is_some_and(|(_, p)| p.parse::<u16>().is_ok()) && !authority.ends_with(']')
    {
        authority.to_string()
    } else {
        format!("{authority}:{}", if tls { 443 } else { 80 })
    };
    match e.kind() {
        std::io::ErrorKind::ConnectionRefused => format!("dial tcp {addr}: connect: connection refused"),
        _ => e.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relay_urls() {
        for (typed, want) in [
            ("relay.example.com", "https://relay.example.com"),
            (" relay.example.com/ ", "https://relay.example.com"),
            ("http://relay.example.com/", "http://relay.example.com"),
            ("192.0.2.1", "http://192.0.2.1"),
            ("192.0.2.1:8080", "http://192.0.2.1:8080"),
            ("[2001:db8::1]:8080", "http://[2001:db8::1]:8080"),
            ("relay.example.com:8443", "https://relay.example.com:8443"),
        ] {
            assert_eq!(normalize_relay_url(typed), want, "{typed}");
        }
    }

    #[test]
    fn mcp_answers() {
        assert_eq!(mcp_answer(Ok("https://r/mcp?k=1".into())), Some(("https://r/mcp?k=1".into(), false)));
        assert_eq!(mcp_answer(Err(Error::new(ErrorCode::Unimplemented, "x"))), Some((String::new(), true)));
        assert_eq!(mcp_answer(Err(Error::new(ErrorCode::Unavailable, "x"))), None);
    }

    /// Go's TestMCPAnswer: a relay that gives its MCP address, one whose
    /// MCP is off, one older than the call, and one that did not answer.
    #[test]
    fn mcp_answer_as_go() {
        for (name, r, want) in [
            (
                "address",
                Ok("https://relay.example.com/mcp/k".to_string()),
                Some(("https://relay.example.com/mcp/k".to_string(), false)),
            ),
            ("mcp off", Ok(String::new()), Some((String::new(), false))),
            (
                "older relay",
                Err(Error::new(ErrorCode::Unimplemented, "unknown procedure")),
                Some((String::new(), true)),
            ),
            ("no answer", Err(Error::new(ErrorCode::Unavailable, "gone")), None),
        ] {
            assert_eq!(mcp_answer(r), want, "{name}");
        }
    }

    #[test]
    fn durations() {
        assert_eq!(go_ms(Duration::from_micros(400)), "0s");
        assert_eq!(go_ms(Duration::from_millis(12)), "12ms");
        assert_eq!(go_ms(Duration::from_millis(1500)), "1.5s");
        assert_eq!(go_ms(Duration::from_millis(2000)), "2s");
    }
}
