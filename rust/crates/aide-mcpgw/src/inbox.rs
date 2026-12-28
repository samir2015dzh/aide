//! A connection's inbox (Go inbox.go, docs/agent-messages.md §6.3): the
//! gateway holds its key, as it holds the connection's client key, and the
//! message tools open its messages with it. And each connection's peer
//! (Go peers.go): its relay connection, tunnels and machine list, kept from
//! one tool call to the next.

use std::sync::Arc;

use aide_identity::pb::{RootChain, Signed};
use buffa::Message;

use crate::gateway::Gateway;
use crate::store::{Connection, Inbox};

/// `relayURL`: the relay the gateway's agents reach, in this process.
pub(crate) const RELAY_URL: &str = "http://relay.internal";

/// `peerIdle`: a connection's peer unused this long is closed (it holds
/// the connection's key, so it lets it go when the key cache would).
const PEER_IDLE: i64 = crate::gateway::KEY_CACHE_TTL;

fn inbox_aad(connection_id: &str, what: &str) -> Vec<u8> {
    format!("{}{what}\x00{connection_id}", aide_identity::legacy::MCP_INBOX).into_bytes()
}

impl Gateway {
    /// `inbox`: a connection's inbox and its private key, made on first
    /// use.
    pub(crate) async fn inbox(self: &Arc<Self>, c: &Connection) -> Result<(Inbox, Vec<u8>), String> {
        let mut found = self.db.get_inbox(&c.id).map_err(|e| e.to_string())?;
        if found.is_none() {
            let _l = self.conn_lock(&format!("inbox:{}", c.id)).await;
            found = self.db.get_inbox(&c.id).map_err(|e| e.to_string())?;
            if found.is_none() {
                let (priv_key, _) = aide_identity::new_inbox_key();
                let sealed = self.vault.seal(&priv_key, &inbox_aad(&c.id, "key")).map_err(|e| e.to_string())?;
                let ib = Inbox {
                    connection_id: c.id.clone(),
                    sealed_key: sealed,
                    registered: String::new(),
                    updated_at: self.now(),
                };
                self.db.put_inbox(&ib).map_err(|e| e.to_string())?;
                return Ok((ib, priv_key));
            }
        }
        let ib = found.unwrap();
        let priv_key = self
            .vault
            .open(&ib.sealed_key, &inbox_aad(&c.id, "key"))
            .map_err(|e| format!("open the inbox key: {e}"))?;
        Ok((ib, priv_key))
    }

    /// `inboxRegistered`: records what the post office was told.
    pub(crate) fn inbox_registered(self: &Arc<Self>, id: &str) -> aide_cli::InboxRegistered {
        let (g, id) = (Arc::downgrade(self), id.to_string());
        Arc::new(move |takes: &str| {
            let Some(g) = g.upgrade() else { return };
            let Ok(Some(mut ib)) = g.db.get_inbox(&id) else { return };
            ib.registered = takes.to_string();
            let _ = g.db.put_inbox(&ib);
        })
    }

    /// `identity`: the client identity CLI commands run with.
    pub(crate) async fn identity(self: &Arc<Self>, c: &Connection) -> Result<aide_cli::Identity, String> {
        let key = self.key(c)?;
        let root_chain =
            RootChain::decode_from_slice(c.root_chain.as_deref().unwrap_or_default()).map_err(|e| e.to_string())?;
        let grant = Signed::decode_from_slice(c.grant.as_deref().unwrap_or_default()).map_err(|e| e.to_string())?;
        let mut id = aide_cli::Identity {
            relay_url: RELAY_URL.into(),
            owner_id: c.owner_id.clone(),
            key,
            root_chain,
            grant: Some(grant),
            inbox_key: vec![],
            takes_messages: String::new(),
            inbox_registered: String::new(),
        };
        match self.inbox(c).await {
            Ok((ib, priv_key)) => {
                // How the inbox takes its messages: the assistant asks for
                // them, and its doorbells, if any, say so to senders.
                (id.inbox_key, id.takes_messages, id.inbox_registered) = (priv_key, "poll".into(), ib.registered);
            }
            Err(e) => self.warn("mcp: the connection's inbox", &[("connection", c.id.clone()), ("err", e)]),
        }
        Ok(id)
    }

    /// `peer`: the connection's peer, made on first use.
    pub(crate) fn peer(&self, id: &str) -> Arc<aide_cli::Peer> {
        let now = self.now();
        let mut st = self.mu.lock().unwrap();
        let k = st.peers.entry(id.to_string()).or_insert_with(|| (Arc::new(aide_cli::Peer::default()), now));
        k.1 = now;
        k.0.clone()
    }

    /// `dropPeer`: closes the connection's peer.
    pub(crate) fn drop_peer(&self, id: &str) {
        let k = self.mu.lock().unwrap().peers.remove(id);
        if let Some((p, _)) = k {
            p.close();
        }
    }

    /// `closeIdlePeers`: closes the peers unused for PEER_IDLE, or all.
    pub(crate) fn close_idle_peers(&self, all: bool) {
        let now = self.now();
        let idle: Vec<Arc<aide_cli::Peer>> = {
            let mut st = self.mu.lock().unwrap();
            let ids: Vec<String> = st
                .peers
                .iter()
                .filter(|(_, (_, used))| all || now - used >= PEER_IDLE)
                .map(|(id, _)| id.clone())
                .collect();
            ids.into_iter().filter_map(|id| st.peers.remove(&id)).map(|(p, _)| p).collect()
        };
        for p in idle {
            p.close();
        }
    }
}
