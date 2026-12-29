//! A client's connections (internal/peer): one to the relay, dialed again
//! when it was lost, and an end-to-end tunnel to each machine it calls,
//! kept for the next call. Over the network a machine is reached through
//! the relay only; the one other way is to a machine on this same computer,
//! over its local socket or pipe (Dialer.local), and Dialer.link reaches
//! the relay through a process on this computer.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use aide_identity::Trust;
use aide_proto::aide::machine::v1::{MachineAdminServiceClient, MachineOpsServiceClient, MachineServiceClient};
use aide_proto::aide::session::v1::SessionServiceClient;
use connectrpc::client::ClientConfig;
use tokio::sync::watch;

use crate::Error;
use crate::e2e::client_handshake;
use crate::h2::H2Client;
use crate::relayconn::{Dialer, RelayConn};

const BASE: &str = "https://machine";

/// One machine over one end-to-end tunnel.
#[derive(Clone)]
pub struct Machine {
    pub machine_id: String,
    /// The name the machine itself presented in the handshake (the relay
    /// cannot change it).
    pub name: String,
    h2: H2Client,
}

/// How the services at uri are called: with answers of any size, as Go's
/// connect clients take them (a whole diff, an attachment). connectrpc's
/// own default refuses one over 4 MiB.
pub fn client_config(uri: http::Uri) -> ClientConfig {
    ClientConfig::new(uri).with_default_max_message_size(usize::MAX).with_default_element_memory_limit(usize::MAX)
}

impl Machine {
    fn cfg() -> ClientConfig {
        client_config(BASE.parse().expect("a URI"))
    }
    pub fn session(&self) -> SessionServiceClient<H2Client> {
        SessionServiceClient::new(self.h2.clone(), Self::cfg())
    }
    pub fn info(&self) -> MachineServiceClient<H2Client> {
        MachineServiceClient::new(self.h2.clone(), Self::cfg())
    }
    pub fn admin(&self) -> MachineAdminServiceClient<H2Client> {
        MachineAdminServiceClient::new(self.h2.clone(), Self::cfg())
    }
    pub fn ops(&self) -> MachineOpsServiceClient<H2Client> {
        MachineOpsServiceClient::new(self.h2.clone(), Self::cfg())
    }
    /// The tunnel's HTTP/2 client, for the machine's plain routes
    /// ("https://machine/…").
    pub fn http(&self) -> &H2Client {
        &self.h2
    }
    pub fn alive(&self) -> bool {
        self.h2.alive()
    }
    pub fn close(&self) {
        self.h2.close()
    }
    fn same(&self, o: &Machine) -> bool {
        self.machine_id == o.machine_id && self.h2.same(&o.h2)
    }
}

struct State {
    closed: bool,
    /// Closes that only end a hold.
    holds: usize,
    conn: Option<RelayConn>,
    machines: HashMap<String, Machine>,
    /// Dials of a machine under way: their end is sent once done.
    warming: HashMap<String, watch::Receiver<bool>>,
    /// Counts resets: tunnels made before one are not kept.
    generation: u64,
}

/// Ends a dial of `machine_id` that `Client::machine` started, when it is
/// dropped: its `warming` entry goes (if still its own) and those waiting
/// on it are told (`dialAndFinishWarm`'s defer).
struct WarmDone<'a> {
    st: &'a Mutex<State>,
    machine_id: &'a str,
    tx: watch::Sender<bool>,
}

impl Drop for WarmDone<'_> {
    fn drop(&mut self) {
        let mut st = self.st.lock().unwrap();
        if st.warming.get(self.machine_id).is_some_and(|rx| rx.same_channel(&self.tx.subscribe())) {
            st.warming.remove(self.machine_id);
        }
        drop(st);
        let _ = self.tx.send(true);
    }
}

/// A relay connection plus cached tunnels to machines. Clones share it.
#[derive(Clone)]
pub struct Client {
    d: Arc<Dialer>,
    trust: Arc<Trust>,
    st: Arc<Mutex<State>>,
    /// One relay dial at a time; the others wait for it and look again.
    dialing: Arc<tokio::sync::Mutex<()>>,
    /// The relay and machines are reached through Dialer.link, with no
    /// connection of the client's own (none until the link fails).
    linked: Arc<AtomicBool>,
    /// The control client through the link; its lock is held while the
    /// link is asked for one.
    link_control: Arc<tokio::sync::Mutex<Option<H2Client>>>,
}

impl Client {
    /// A client with no relay connection yet: it dials when a call needs it.
    pub fn detached(d: Dialer, trust: Arc<Trust>) -> Client {
        Client {
            d: Arc::new(d),
            trust,
            st: Arc::new(Mutex::new(State {
                closed: false,
                holds: 0,
                conn: None,
                machines: HashMap::new(),
                warming: HashMap::new(),
                generation: 0,
            })),
            dialing: Arc::new(tokio::sync::Mutex::new(())),
            linked: Arc::new(AtomicBool::new(false)),
            link_control: Arc::new(tokio::sync::Mutex::new(None)),
        }
    }

    /// Dials the relay now; with a link, nothing (the link has the
    /// connection).
    pub async fn connect(d: Dialer, trust: Arc<Trust>) -> Result<Client, Error> {
        let c = Client::detached(d, trust);
        if c.d.link.is_some() {
            c.linked.store(true, Ordering::SeqCst);
            return Ok(c);
        }
        let conn = c.d.dial().await?;
        c.st.lock().unwrap().conn = Some(conn);
        Ok(c)
    }

    pub fn trust(&self) -> &Arc<Trust> {
        &self.trust
    }

    /// Whether o is this client (a clone of it), as Go compares two
    /// `*peer.Client`.
    pub fn same(&self, o: &Client) -> bool {
        Arc::ptr_eq(&self.st, &o.st)
    }

    /// Keeps the client open through one more close.
    pub fn hold(&self) {
        self.st.lock().unwrap().holds += 1;
    }

    pub fn close(&self) {
        let mut st = self.st.lock().unwrap();
        if st.holds > 0 {
            st.holds -= 1;
            return;
        }
        st.closed = true;
        for m in st.machines.values() {
            m.close();
        }
        st.machines.clear();
        if let Some(c) = st.conn.take() {
            c.close();
        }
        if let Ok(lc) = self.link_control.try_lock()
            && let Some(h) = lc.as_ref()
        {
            h.close();
        }
    }

    /// Whether the client reaches the relay through Dialer.link (false
    /// once the link failed, or without one).
    pub fn linked(&self) -> bool {
        self.linked.load(Ordering::SeqCst)
    }

    /// The control client through the link; None when the client connects
    /// by itself (it has no link, or the link failed).
    async fn control_by_link(&self) -> Option<H2Client> {
        let link = self.d.link.as_ref()?;
        let mut lc = self.link_control.lock().await;
        if !self.linked() {
            return None;
        }
        if let Some(h) = lc.as_ref().filter(|h| h.alive()) {
            return Some(h.clone());
        }
        let r = tokio::time::timeout(Duration::from_secs(30), link("")).await;
        let h = match r {
            Ok(Ok((io, _))) => H2Client::new(io).await.ok(),
            _ => None,
        };
        if h.is_none() {
            self.linked.store(false, Ordering::SeqCst);
        }
        lc.clone_from(&h);
        h
    }

    pub fn is_closed(&self) -> bool {
        self.st.lock().unwrap().closed
    }

    /// The current relay connection, if any.
    pub fn conn(&self) -> Option<RelayConn> {
        self.st.lock().unwrap().conn.clone()
    }

    /// Whether the relay connection stands.
    pub fn connected(&self) -> bool {
        self.conn().is_some_and(|c| !c.is_closed())
    }

    /// When the relay was last heard from (UNIX_EPOCH without a connection).
    pub fn heard(&self) -> SystemTime {
        self.conn().map(|c| c.heard()).unwrap_or(SystemTime::UNIX_EPOCH)
    }

    pub async fn ping(&self, within: Duration) -> Result<(), Error> {
        match self.conn() {
            Some(c) => c.ping(within).await,
            None => Err(Error::Closed),
        }
    }

    /// Closes the relay connection, which stopped answering; the next use
    /// dials again.
    pub fn drop_conn(&self) {
        if let Some(c) = self.conn() {
            c.close();
        }
    }

    /// Waits for the relay's answer to this connection's Hello.
    pub async fn admitted(&self, within: Duration) -> Result<(), Error> {
        match self.conn() {
            Some(c) => c.admitted(within).await,
            None => Ok(()),
        }
    }

    /// Why the relay refused the current connection, once closed.
    pub fn refused(&self) -> Option<Error> {
        self.conn().and_then(|c| c.refused())
    }

    /// The relay connection, dialed again when it was lost: long waits must
    /// outlive the connection they started on. Tunnels belong to the old one.
    pub async fn relay(&self, within: Duration) -> Result<RelayConn, Error> {
        let deadline = tokio::time::Instant::now() + within;
        loop {
            {
                let st = self.st.lock().unwrap();
                if st.closed {
                    return Err(Error::Closed);
                }
                if let Some(c) = st.conn.as_ref().filter(|c| !c.is_closed()) {
                    return Ok(c.clone());
                }
                if let Some(e) = st.conn.as_ref().and_then(|c| c.refused()) {
                    return Err(e); // refused: dialing again would be too
                }
            }
            let Ok(_g) = tokio::time::timeout_at(deadline, self.dialing.lock()).await else {
                return Err(Error::Timeout);
            };
            let first = {
                let mut st = self.st.lock().unwrap();
                if st.closed {
                    return Err(Error::Closed);
                }
                if st.conn.as_ref().is_some_and(|c| !c.is_closed()) {
                    continue; // another dial made it
                }
                let first = st.conn.is_none();
                if !first {
                    for m in st.machines.values() {
                        m.close();
                    }
                    st.machines.clear();
                }
                first
            };
            let mut d = (*self.d).clone();
            if !first {
                d.pipeline = false;
            }
            let conn = match tokio::time::timeout_at(deadline, d.dial()).await {
                Err(_) => return Err(Error::Timeout),
                Ok(r) => r?,
            };
            let mut st = self.st.lock().unwrap();
            if st.closed {
                conn.close();
                return Err(Error::Closed);
            }
            st.conn = Some(conn.clone());
            return Ok(conn);
        }
    }

    /// The HTTP/2 client of the relay's control services, dialing the relay
    /// again (when it must) within 30 s.
    pub async fn control(&self) -> Result<H2Client, Error> {
        self.control_within(Duration::from_secs(30)).await
    }

    pub async fn control_within(&self, within: Duration) -> Result<H2Client, Error> {
        if let Some(h) = self.control_by_link().await {
            return Ok(h);
        }
        let conn = self.relay(within).await?;
        conn.control().await
    }

    /// The control client on the current connection only, without dialing.
    pub async fn control_no_dial(&self) -> Result<H2Client, Error> {
        if let Some(h) = self.control_by_link().await {
            return Ok(h);
        }
        match self.conn() {
            Some(c) if !c.is_closed() => c.control().await,
            _ => Err(Error::Closed),
        }
    }

    /// The tunnel to machine_id, made (or joined, when another call is
    /// making it) and kept.
    pub async fn machine(&self, machine_id: &str, within: Duration) -> Result<Machine, Error> {
        let deadline = tokio::time::Instant::now() + within;
        loop {
            enum Next {
                Wait(watch::Receiver<bool>),
                Dial(watch::Sender<bool>),
            }
            let next = {
                let mut st = self.st.lock().unwrap();
                if st.closed {
                    return Err(Error::other("peer client closed"));
                }
                if let Some(m) = st.machines.get(machine_id).filter(|m| m.alive()) {
                    return Ok(m.clone());
                }
                match st.warming.get(machine_id) {
                    Some(rx) => Next::Wait(rx.clone()),
                    None => {
                        let (tx, rx) = watch::channel(false);
                        st.warming.insert(machine_id.to_string(), rx);
                        Next::Dial(tx)
                    }
                }
            };
            match next {
                Next::Dial(tx) => {
                    // Ended however the dial ends, a caller that gives up on
                    // it (drops this future) included: others waiting on it
                    // then dial again, as Go's deferred cleanup lets them.
                    let _warm = WarmDone { st: &self.st, machine_id, tx };
                    let r = tokio::time::timeout_at(deadline, self.dial_machine(machine_id)).await;
                    return r.map_err(|_| Error::Timeout)?;
                }
                Next::Wait(mut rx) => {
                    // Err inside: the dial ended without saying so; its entry
                    // is gone too, so the next round dials.
                    if tokio::time::timeout_at(deadline, rx.wait_for(|done| *done)).await.is_err() {
                        return Err(Error::Timeout);
                    }
                }
            }
        }
    }

    /// Connects to machines in the background, ahead of the calls likely to
    /// need them.
    pub fn warm(&self, machine_ids: &[String]) {
        for id in machine_ids {
            let (tx, rx) = watch::channel(false);
            {
                let mut st = self.st.lock().unwrap();
                if st.closed || st.warming.contains_key(id) {
                    continue;
                }
                if let Some(m) = st.machines.get(id) {
                    if m.alive() {
                        continue;
                    }
                    m.close();
                    st.machines.remove(id);
                }
                st.warming.insert(id.clone(), rx);
            }
            let c = self.clone();
            let id = id.clone();
            tokio::spawn(async move {
                let _ = tokio::time::timeout(Duration::from_secs(30), c.dial_machine(&id)).await;
                c.st.lock().unwrap().warming.remove(&id);
                let _ = tx.send(true);
            });
        }
    }

    /// machine_id on this computer, reached without the relay; None when it
    /// is not here or refused the handshake (the relay's way then says why).
    async fn machine_here(&self, machine_id: &str) -> Option<Machine> {
        let local = self.d.local.as_ref()?;
        let raw = local(machine_id).await.ok()?;
        let creds = (self.d.credentials)();
        let (tc, sub) =
            client_handshake(raw, &self.d.key, &creds, &self.trust, machine_id, Duration::from_secs(20)).await.ok()?;
        let h2 = H2Client::new(tc).await.ok()?;
        Some(Machine { machine_id: machine_id.to_string(), name: sub.machine_name.clone(), h2 })
    }

    /// machine_id through the link; None when the client connects by
    /// itself (and from now on, once the link failed).
    async fn machine_by_link(&self, machine_id: &str) -> Option<Machine> {
        let link = self.d.link.as_ref().filter(|_| self.linked())?;
        if let Ok((io, name)) = link(machine_id).await
            && let Ok(h2) = H2Client::new(io).await
        {
            return Some(Machine { machine_id: machine_id.to_string(), name, h2 });
        }
        self.linked.store(false, Ordering::SeqCst);
        None
    }

    async fn dial_machine(&self, machine_id: &str) -> Result<Machine, Error> {
        let generation = self.st.lock().unwrap().generation;
        let mut here = self.machine_here(machine_id).await;
        if here.is_none() {
            here = self.machine_by_link(machine_id).await;
        }
        if let Some(m) = here {
            return self.store_machine(machine_id, generation, None, m);
        }
        let conn = self.relay(Duration::from_secs(30)).await?;
        let raw = conn.open_tunnel(machine_id).await?;
        let creds = (self.d.credentials)();
        let (tc, sub) =
            match client_handshake(raw, &self.d.key, &creds, &self.trust, machine_id, Duration::from_secs(20)).await {
                Ok(r) => r,
                Err(e) => return Err(conn.explain(e).context(&format!("connect to {machine_id}"))),
            };
        let h2 = H2Client::tunnel(tc).await?;
        let m = Machine { machine_id: machine_id.to_string(), name: sub.machine_name.clone(), h2 };
        self.store_machine(machine_id, generation, Some(&conn), m)
    }

    /// Keeps m, made since reset `generation` (through conn, when through
    /// the relay), unless the client closed, was reset or dialed the relay
    /// again meanwhile; a live tunnel another call made first wins.
    fn store_machine(
        &self,
        machine_id: &str,
        generation: u64,
        conn: Option<&RelayConn>,
        m: Machine,
    ) -> Result<Machine, Error> {
        let mut st = self.st.lock().unwrap();
        let same_conn = conn.is_none_or(|conn| st.conn.as_ref().is_some_and(|c| c.same(conn)));
        if st.closed || st.generation != generation || !same_conn {
            m.close();
            if st.generation != generation {
                return Err(Error::other(format!("connect to {machine_id}: credentials changed")));
            }
            return Err(Error::other(format!("connect to {machine_id}: relay changed")));
        }
        if let Some(existing) = st.machines.get(machine_id) {
            if existing.alive() {
                m.close();
                return Ok(existing.clone());
            }
            existing.close();
        }
        st.machines.insert(machine_id.to_string(), m.clone());
        Ok(m)
    }

    /// Drops the machine connections, made or being made: the credentials
    /// they presented changed.
    pub fn reset(&self) {
        let mut st = self.st.lock().unwrap();
        st.generation += 1;
        for m in st.machines.values() {
            m.close();
        }
        st.machines.clear();
    }

    /// Drops the tunnels to the machines that presented another name than
    /// names (by machine id) has for them.
    pub fn forget_renamed(&self, names: &HashMap<String, String>) {
        let mut st = self.st.lock().unwrap();
        st.machines.retain(|id, m| match names.get(id) {
            Some(want) if *want != m.name => {
                m.close();
                false
            }
            _ => true,
        });
    }

    /// Drops the cached tunnel to machine_id.
    pub fn forget(&self, machine_id: &str) {
        if let Some(m) = self.st.lock().unwrap().machines.remove(machine_id) {
            m.close();
        }
    }

    /// Drops the tunnel a failed call used, unless another call already
    /// replaced it.
    pub fn forget_machine(&self, m: &Machine) {
        let mut st = self.st.lock().unwrap();
        if st.machines.get(&m.machine_id).is_some_and(|c| c.same(m)) {
            st.machines.remove(&m.machine_id);
            drop(st);
            m.close();
        }
    }

    /// Runs f against each machine, at most 8 at a time, each within 30 s;
    /// the errors by machine.
    pub async fn fan_out<F, Fut>(&self, machine_ids: &[String], f: F) -> HashMap<String, Error>
    where
        F: Fn(Machine) -> Fut + Clone + Send + Sync + 'static,
        Fut: std::future::Future<Output = Result<(), Error>> + Send + 'static,
    {
        let sem = Arc::new(tokio::sync::Semaphore::new(8));
        let mut tasks = tokio::task::JoinSet::new();
        for id in machine_ids {
            let (c, f, sem, id) = (self.clone(), f.clone(), sem.clone(), id.clone());
            tasks.spawn(async move {
                let _p = sem.acquire().await;
                let within = Duration::from_secs(30);
                let r = tokio::time::timeout(within, async {
                    let m = c.machine(&id, within).await?;
                    match f(m.clone()).await {
                        Ok(()) => Ok(()),
                        Err(e) => {
                            c.forget_machine(&m);
                            Err(e)
                        }
                    }
                })
                .await
                .unwrap_or(Err(Error::Timeout));
                (id, r)
            });
        }
        let mut errs = HashMap::new();
        while let Some(r) = tasks.join_next().await {
            if let Ok((id, Err(e))) = r {
                errs.insert(id, e);
            }
        }
        errs
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use aide_identity::SoftwareKey;
    use aide_identity::pb::Credentials;
    use aide_proto::aide::relay::v1::Role;

    use super::*;
    use crate::relayconn::{BoxIo, Connector, LocalDial};

    /// A dial of a machine whose caller gives up on it (drops it, as a
    /// follow whose timer fired does) ends all the same: the next call dials
    /// again, and ends by its own deadline, instead of waiting on the one
    /// given up on for good (TestMachineBackAfterDeadLink).
    #[tokio::test]
    async fn a_dial_given_up_on_is_dialled_again() {
        let dials = Arc::new(AtomicUsize::new(0));
        let n = dials.clone();
        let local: LocalDial = Arc::new(move |_: &str| {
            n.fetch_add(1, Ordering::SeqCst);
            Box::pin(std::future::pending::<std::io::Result<BoxIo>>())
        });
        let d = Dialer {
            relay_url: "http://127.0.0.1:1".into(),
            role: Role::ROLE_CLIENT,
            key: SoftwareKey::generate(),
            credentials: Arc::new(Credentials::default),
            connector: Connector::Network,
            pipeline: false,
            local: Some(local),
            link: None,
        };
        let c = Client::detached(d, Arc::new(Trust::new("o_test")));
        let given_up = tokio::time::timeout(Duration::from_millis(50), c.machine("m_1", Duration::from_secs(10))).await;
        assert!(given_up.is_err(), "the first dial should still be under way");
        assert_eq!(dials.load(Ordering::SeqCst), 1);
        let again = tokio::time::timeout(Duration::from_secs(5), c.machine("m_1", Duration::from_millis(200))).await;
        assert!(matches!(again, Ok(Err(Error::Timeout))), "the next call should dial again and time out by itself");
        assert_eq!(dials.load(Ordering::SeqCst), 2);
    }
}
