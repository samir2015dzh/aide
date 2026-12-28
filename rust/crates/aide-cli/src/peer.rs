//! What commands run for one Identity connect with, from one to the next
//! (Go's cli.Peer; the MCP gateway keeps one per connection).

use std::sync::{Arc, Mutex};

use aide_identity::Trust;
use aide_identity::pb::{Credentials, Signed};
use aide_peer::{Client, Dialer};
use aide_proto::aide::relay::v1::Role;

use crate::app::{App, credentials_of};
use crate::errors::{Failure, Result};

/// A machine as the last list showed it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SeenMachine {
    pub id: String,
    pub name: String,
    pub online: bool,
}

/// The relay connection, the end-to-end tunnels to machines and the
/// machine list, kept between commands. Commands running at once share it.
#[derive(Default)]
pub struct Peer {
    st: Mutex<State>,
}

#[derive(Default)]
struct State {
    client: Option<Client>,
    /// trust verifies the machines the client reaches; creds is what it
    /// presents.
    trust: Option<Arc<Trust>>,
    creds: Arc<Mutex<Option<Credentials>>>,
    grant: Option<Signed>,
    version: u64,
    machines: Vec<SeenMachine>,
    closed: bool,
}

impl Peer {
    pub fn new() -> Peer {
        Peer::default()
    }

    /// Closes the relay connection and the tunnels, once the commands using
    /// them end.
    pub fn close(&self) {
        let mut st = self.st.lock().unwrap();
        st.closed = true;
        if let Some(c) = st.client.take() {
            // Let the commands holding it finish; the last close ends it.
            c.close();
        }
    }

    /// The kept relay connection, while there is one: the gateway waits on
    /// its end to tell that the relay dropped it.
    pub fn client(&self) -> Option<Client> {
        self.st.lock().unwrap().client.clone()
    }

    pub(crate) fn machines(&self) -> Vec<SeenMachine> {
        self.st.lock().unwrap().machines.clone()
    }

    pub(crate) fn set_machines(&self, m: Vec<SeenMachine>) {
        self.st.lock().unwrap().machines = m;
    }

    /// The kept relay connection for a's command, connecting it with a's
    /// credentials first. The command closes it when done; it stays open
    /// for the next one.
    pub(crate) async fn open(&self, a: &App) -> Result<Client> {
        let mut st = self.st.lock().unwrap();
        if st.closed {
            return Err(Failure::plain("use of closed network connection"));
        }
        if st.client.as_ref().is_some_and(|c| c.is_closed()) {
            st.client = None;
        }
        if st.client.is_none() {
            let trust = Trust::new(a.owner_id.clone());
            if let Some(rc) = a.l().trust.root_chain() {
                trust.accept_root_chain(&rc)?;
            }
            let trust = Arc::new(trust);
            *st.creds.lock().unwrap() = Some(a.credentials());
            st.grant = Some(a.grant());
            st.version = a.l().g.version;
            let creds = st.creds.clone();
            let d = Dialer {
                relay_url: a.relay_url.clone(),
                role: Role::ROLE_CLIENT,
                key: a.l().key.clone(),
                credentials: Arc::new(move || creds.lock().unwrap().clone().unwrap_or_default()),
                connector: a.opts.connector.clone(),
                pipeline: true,
                local: None,
                link: None,
            };
            // Pipelined: the dial is the WebSocket and the Hello, nothing
            // that waits on the relay's answer (a refusal comes with the
            // first call). Held under the lock, so that commands at once
            // share one connection.
            st.client = Some(Client::detached(d, trust.clone()));
            st.trust = Some(trust);
        }
        let c = st.client.clone().unwrap();
        c.hold();
        Ok(c)
    }

    /// adopt has the client present what a holds where it is newer (a
    /// renewed or changed grant, a longer root chain), and drops the tunnels
    /// made with the old credentials.
    pub(crate) fn adopt(&self, a: &App) {
        let (grant, version) = (a.grant(), a.l().g.version);
        let mut st = self.st.lock().unwrap();
        let (Some(c), Some(trust)) = (st.client.clone(), st.trust.clone()) else {
            return;
        };
        let longer = a.l().trust.root_chain().map(|rc| trust.accept_root_chain(&rc).unwrap_or(false)).unwrap_or(false);
        if version > st.version {
            st.grant = Some(grant);
            st.version = version;
        } else if !longer {
            return;
        }
        let Some(g) = st.grant.clone() else { return };
        *st.creds.lock().unwrap() = Some(credentials_of(&trust, &g));
        drop(st);
        c.reset();
    }
}
