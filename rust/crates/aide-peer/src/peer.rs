//! A client's connections (internal/peer): one to the relay, dialed again
//! when it was lost, and an end-to-end tunnel to each machine it calls,
//! kept for the next call. Machines are reached through the relay only.
//!
//! Not here yet (the Rust CLI will need them): Go's Dialer.Local (a machine
//! on this computer over its local socket) and Dialer.Link (the CLI's link
//! process).

use std::collections::HashMap;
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

impl Machine {
    fn cfg() -> ClientConfig {
        ClientConfig::new(BASE.parse().expect("a URI"))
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

/// A relay connection plus cached tunnels to machines. Clones share it.
#[derive(Clone)]
pub struct Client {
    d: Arc<Dialer>,
    trust: Arc<Trust>,
    st: Arc<Mutex<State>>,
    /// One relay dial at a time; the others wait for it and look again.
    dialing: Arc<tokio::sync::Mutex<()>>,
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
        }
    }

    /// Dials the relay now.
    pub async fn connect(d: Dialer, trust: Arc<Trust>) -> Result<Client, Error> {
        let c = Client::detached(d, trust);
        let conn = c.d.dial().await?;
        c.st.lock().unwrap().conn = Some(conn);
        Ok(c)
    }

    pub fn trust(&self) -> &Arc<Trust> {
        &self.trust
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
        let conn = self.relay(within).await?;
        conn.control().await
    }

    /// The control client on the current connection only, without dialing.
    pub async fn control_no_dial(&self) -> Result<H2Client, Error> {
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
                    let r = tokio::time::timeout_at(deadline, self.dial_machine(machine_id)).await;
                    self.st.lock().unwrap().warming.remove(machine_id);
                    let _ = tx.send(true);
                    return r.map_err(|_| Error::Timeout)?;
                }
                Next::Wait(mut rx) => {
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

    async fn dial_machine(&self, machine_id: &str) -> Result<Machine, Error> {
        let generation = self.st.lock().unwrap().generation;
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
        let mut st = self.st.lock().unwrap();
        let same_conn = st.conn.as_ref().is_some_and(|c| c.same(&conn));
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
