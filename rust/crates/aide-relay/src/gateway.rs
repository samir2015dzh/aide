//! The MCP gateway in this relay's process (aide-mcpgw, `serve --mcp`):
//! what it asks of the relay (the methods of its server that aide-mcpgw calls),
//! and what the relay tells it.

use std::collections::HashMap;
use std::sync::{Arc, Weak};

use aide_peer::relayconn::{BoxIo, Connector};
use std::time::{Duration, SystemTime};

use aide_identity::pb::{RevocationList, RootChain, Signed};
use aide_mcpgw::{BoxFuture, ErrorCode as Code, RelayError};
use connectrpc::{ConnectError, ErrorCode};

use crate::fanout::{ACTIVE_WINDOW, wake_owner, wake_owner_locked};
use crate::log;
use crate::server::Server;

/// The relay, as its gateway reaches it: weakly, as the relay holds the
/// gateway.
pub(crate) struct ForGateway(pub Weak<Server>);

fn relay_error(e: ConnectError) -> RelayError {
    let code = match e.code {
        ErrorCode::PermissionDenied => Code::PermissionDenied,
        ErrorCode::ResourceExhausted => Code::ResourceExhausted,
        ErrorCode::FailedPrecondition => Code::FailedPrecondition,
        ErrorCode::NotFound => Code::NotFound,
        ErrorCode::InvalidArgument => Code::InvalidArgument,
        _ => Code::Other,
    };
    RelayError { code, message: e.message.unwrap_or_default() }
}

fn gone() -> RelayError {
    RelayError { code: Code::Other, message: "the relay is closed".into() }
}

impl aide_mcpgw::Relay for ForGateway {
    fn single_owner(&self) -> String {
        self.0.upgrade().map(|s| s.single_owner()).unwrap_or_default()
    }

    fn issue_grant(
        &self,
        account: String,
        password: String,
        client_key: Vec<u8>,
        label: String,
        custodian: String,
        replaces: Vec<String>,
    ) -> BoxFuture<'_, Result<(Signed, Option<RootChain>), RelayError>> {
        Box::pin(async move {
            let s = self.0.upgrade().ok_or_else(gone)?;
            crate::account::issue_grant(&s, account, password, client_key, label, custodian, replaces)
                .await
                .map_err(relay_error)
        })
    }

    fn revoke_grants(&self, owner_id: &str, grant_ids: Vec<String>) -> Result<(), String> {
        let s = self.0.upgrade().ok_or("the relay is closed")?;
        let t = s.tenant_for(owner_id)?;
        let r = RevocationList { revoked_grant_ids: grant_ids, ..Default::default() };
        s.apply_revocations(&t, &r)
    }

    fn set_grant_replaces(&self, grant_id: &str, replaces: Vec<String>) -> Result<Option<Signed>, RelayError> {
        let s = self.0.upgrade().ok_or_else(gone)?;
        crate::account::set_grant_replaces(&s, grant_id, replaces).map_err(relay_error)
    }

    fn rename_grant(&self, grant_id: &str, from: &str, to: &str) -> Result<Option<Signed>, RelayError> {
        let s = self.0.upgrade().ok_or_else(gone)?;
        crate::account::rename_grant(&s, grant_id, from, to).map_err(relay_error)
    }

    fn client_active(&self, owner_id: &str, client_id: &str, at: SystemTime) {
        if let Some(s) = self.0.upgrade() {
            client_active(&s, owner_id, client_id, at);
        }
    }

    fn is_agent(&self, owner_id: &str, inbox: &str) -> bool {
        match self.0.upgrade() {
            Some(s) if ours(&s, owner_id) => crate::messages::is_agent(&s, owner_id, inbox),
            _ => false,
        }
    }

    fn hook_message_states(&self, owner_id: &str, ids: &[String]) -> HashMap<String, String> {
        match self.0.upgrade() {
            Some(s) if ours(&s, owner_id) => s
                .store
                .message_states(ids)
                .map(|m| m.into_iter().map(|(id, st)| (id, st.state)).collect())
                .unwrap_or_default(),
            _ => HashMap::new(),
        }
    }

    fn deliver_hook_event(
        &self,
        owner_id: &str,
        machine_id: &str,
        id: &str,
        ev: aide_proto::aide::inbox::v1::HookEvent,
    ) -> Result<(), RelayError> {
        let s = self.0.upgrade().ok_or_else(gone)?;
        crate::messages::deliver_hook_event(&s, owner_id, machine_id, id, ev).map_err(relay_error)
    }

    fn inbox_waiting(&self, owner_id: &str, inbox: &str) -> usize {
        match self.0.upgrade() {
            Some(s) if ours(&s, owner_id) => crate::messages::inbox_waiting(&s, inbox),
            _ => 0,
        }
    }

    fn rings_waiting(&self, owner_id: &str, inbox: &str) -> HashMap<String, usize> {
        let mut out = HashMap::new();
        let Some(s) = self.0.upgrade() else { return out };
        if !ours(&s, owner_id) {
            return out;
        }
        for m in s.store.waiting_messages(inbox).unwrap_or_default() {
            *out.entry(m.ring.unwrap_or_default()).or_insert(0) += 1;
        }
        out
    }

    fn connector(&self) -> Connector {
        let w = self.0.clone();
        Connector::InProcess(Arc::new(move || {
            let w = w.clone();
            Box::pin(async move {
                let s = w.upgrade().ok_or_else(|| std::io::Error::other("the relay is closed"))?;
                let (a, b) = tokio::io::duplex(64 << 10);
                let remote = std::net::SocketAddr::from(([127, 0, 0, 1], 0));
                tokio::spawn(s.serve_conn_http(b, remote));
                Ok(Box::new(a) as BoxIo)
            })
        }))
    }
}

/// The store is this relay's one owner's: another owner has nothing
/// waiting.
fn ours(s: &Server, owner_id: &str) -> bool {
    !owner_id.is_empty() && s.single_owner() == owner_id
}

/// `ClientActive`: the agent client_id of owner_id did something at at (a
/// call through the MCP gateway). Owners see it at once when that changes
/// what they show (online again, or its last call a minute later), and
/// again when the window closes with nothing since.
pub(crate) fn client_active(s: &Server, owner_id: &str, client_id: &str, at: SystemTime) {
    if client_id.is_empty() {
        return;
    }
    let Ok(t) = s.tenant_for(owner_id) else { return };
    {
        let mut live = t.live.lock().unwrap();
        let prev = live.last_seen.get(client_id).copied();
        if prev.is_some_and(|p| at <= p) {
            return;
        }
        live.last_seen.insert(client_id.to_string(), at);
        if prev.is_none_or(|p| at.duration_since(p).unwrap_or_default() >= Duration::from_secs(60)) {
            wake_owner_locked(&live);
        }
    }
    let until = (at + ACTIVE_WINDOW).duration_since(SystemTime::now()).unwrap_or_default() + Duration::from_secs(1);
    tokio::spawn(async move {
        tokio::time::sleep(until).await;
        wake_owner(&t);
    });
}

/// The log the gateway writes to: the relay's.
pub(crate) fn gateway_log() -> aide_mcpgw::Log {
    Arc::new(|level: &str, msg: &str, args: &[(&str, String)]| match level {
        "ERROR" => log::error(msg, args),
        "WARN" => log::warn(msg, args),
        _ => log::info(msg, args),
    })
}

impl Server {
    /// Runs the MCP gateway g in this relay (`mcpgw.New` registering its
    /// hooks), once.
    pub fn set_gateway(&self, g: Arc<aide_mcpgw::Gateway>) {
        let _ = self.gateway.set(g);
    }

    /// The MCP gateway, if this relay runs one.
    pub(crate) fn gateway(&self) -> Option<&Arc<aide_mcpgw::Gateway>> {
        self.gateway.get()
    }

    /// What the gateway asks of this relay.
    pub fn for_gateway(self: &Arc<Self>) -> Arc<dyn aide_mcpgw::Relay> {
        Arc::new(ForGateway(Arc::downgrade(self)))
    }

    /// `startMCP`: runs the MCP gateway at mcp_url (`<public URL>/mcp/<key>`)
    /// in this relay, its store and vault key in the data directory.
    pub fn start_gateway(
        self: &Arc<Self>,
        mcp_url: &str,
        trusted_proxies: Vec<(std::net::IpAddr, u8)>,
    ) -> Result<Arc<aide_mcpgw::Gateway>, String> {
        let dir = self.cfg.data_dir.clone();
        let store = aide_mcpgw::Store::open(&dir.join("mcp.db")).map_err(|e| e.to_string())?;
        let vault = aide_mcpgw::Vault::key_file(&dir.join("mcp-vault.key"), true).map_err(|e| e.to_string())?;
        let public_url = mcp_url.rfind("/mcp/").map(|i| &mcp_url[..i]).ok_or("the MCP address has no /mcp/ in it")?;
        let g = aide_mcpgw::Gateway::new(aide_mcpgw::Config {
            issuer: public_url.into(),
            resource_url: mcp_url.into(),
            relay: self.for_gateway(),
            store,
            vault,
            verified_clients: None,
            log: gateway_log(),
            trusted_proxies,
            csrf_key: Vec::new(),
            now: None,
            // Tests: webhooks on this computer.
            webhooks: if crate::env::get("MCP_LOCAL_WEBHOOKS") == "1" {
                aide_mcpgw::fetch::Allowed::Any
            } else {
                aide_mcpgw::fetch::Allowed::Doorbell
            },
            wake_page: String::new(),
            trace: crate::env::get("MCP_TRACE").split(',').map(str::to_string).collect(),
        })?;
        self.set_gateway(g.clone());
        g.start();
        log::info(
            "mcp gateway",
            &[("url", format!("{public_url}/mcp/…")), ("address", "aide-relay mcp-url prints it".into())],
        );
        Ok(g)
    }
}
