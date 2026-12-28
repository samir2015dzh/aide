//! Connections (`connections.go`): made on the consent page with the
//! owner's account and password, which the server signs a grant for at
//! once; they then act with it. See docs/mcp-gateway.md §5.

use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use aide_identity::pb::{Grant, RootChain, Signed};
use aide_identity::{Signer, SoftwareKey, marshal_public_key, unverified};
use buffa::Message;

use crate::clients::clip;
use crate::consent::ConnectFailure;
use crate::gateway::*;
use crate::store::{Client, Connection, ConnectionFilter, STATE_ACTIVE, STATE_EXPIRED, STATE_REVOKED};

fn key_aad(connection_id: &str) -> Vec<u8> {
    format!("{}{connection_id}", aide_identity::legacy::MCP_KEY).into_bytes()
}

/// The grant a connection holds, unverified.
pub(crate) fn grant_of(c: &Connection) -> Option<Grant> {
    let s = Signed::decode_from_slice(c.grant.as_deref().unwrap_or_default()).ok()?;
    unverified::<Grant>(&s).ok()
}

/// `agentID` (and `aideClientID`): the connection's agent as the relay
/// knows it, its grant's client id.
pub(crate) fn agent_id(c: &Connection) -> String {
    grant_of(c).map(|g| g.client_id).unwrap_or_default()
}

/// `grantExpiry`: when a connection's grant expires, in milliseconds.
pub(crate) fn grant_expiry(c: &Connection) -> Option<i64> {
    let g = grant_of(c)?;
    let t = g.expires_at.as_option()?;
    Some(t.seconds.saturating_mul(1000) + (t.nanos as i64).div_euclid(1_000_000))
}

/// `label`: the app's name alone, at most 64 bytes (the relay's limit).
pub(crate) fn label(name: &str) -> String {
    if name.len() <= 64 {
        return name.to_string();
    }
    let mut r: Vec<char> = name.chars().collect();
    while r.iter().collect::<String>().len() + "…".len() > 64 {
        r.pop();
    }
    let mut s: String = r.into_iter().collect();
    s.push('…');
    s
}

/// `hostedLabel`: how connections were named before 工单 #85, "Muse
/// (127.0.0.1)": the app's name, when the name is that.
fn hosted_label(name: &str) -> Option<&str> {
    let open = name.strip_suffix(')')?.rfind(" (")?;
    let (app, rest) = (&name[..open], &name[open + 2..name.len() - 1]);
    if app.is_empty()
        || rest.is_empty()
        || rest.chars().any(|c| matches!(c, '(' | ')' | ' ' | '\t' | '\n' | '\r' | '\x0c'))
    {
        return None;
    }
    Some(app)
}

/// `replacedClients`: the Aide client ids of an app's connections made
/// before at (not self), oldest first, each once.
pub(crate) fn replaced_clients(conns: &[Connection], app: &str, self_id: &str, at: i64) -> Vec<String> {
    let mut older: Vec<&Connection> =
        conns.iter().filter(|o| o.id != self_id && o.client_id == app && o.created_at < at).collect();
    older.sort_by_key(|o| o.created_at);
    let mut ids: Vec<String> = Vec::new();
    for o in older {
        let Some(g) = grant_of(o) else { continue };
        if g.client_id.is_empty() || ids.contains(&g.client_id) {
            continue;
        }
        ids.push(g.client_id);
    }
    ids
}

/// `status(c).Next`: what the person should do, "" when nothing.
pub(crate) fn status_next(c: &Connection) -> String {
    match c.state.as_str() {
        STATE_REVOKED => format!(
            "This connection was disconnected ({}). Connect the app to Aide again, logging in with the account.",
            c.end_reason
        ),
        STATE_EXPIRED => format!("This connection ended ({}). Connect the app to Aide again.", c.end_reason),
        _ => String::new(),
    }
}

impl Gateway {
    /// `createConnection`: the connection an authorization's consent asked
    /// for, with a new client key, for the owner whose account and password
    /// were typed: the server signs its grant then.
    pub(crate) async fn create_connection(
        self: &Arc<Self>,
        c: &Client,
        ua: &str,
        account: &str,
        password: &str,
    ) -> Result<Connection, ConnectFailure> {
        let other = |e: crate::store::StoreError| ConnectFailure::Other(e.to_string());
        let filter = ConnectionFilter {
            account_id: crate::oauth::OWNER_ACCOUNT.into(),
            states: vec![STATE_ACTIVE.into()],
            ..Default::default()
        };
        let live = self.db.list_connections(&filter).map_err(other)?;
        if live.iter().filter(|o| o.client_id != c.id).count() >= MAX_CONNECTIONS {
            return Err(ConnectFailure::TooMany);
        }
        let key = SoftwareKey::generate();
        let der = key.to_pkcs8_der();
        let now = self.now();
        let name = label(&c.name);
        let all = ConnectionFilter { account_id: crate::oauth::OWNER_ACCOUNT.into(), ..Default::default() };
        let earlier = self.db.list_connections(&all).map_err(other)?;
        let replaces = replaced_clients(&earlier, &c.id, "", now);
        let (signed, chain) = self
            .relay
            .issue_grant(
                account.into(),
                password.into(),
                marshal_public_key(&key.public()),
                name.clone(),
                self.issuer_str.clone(),
                replaces,
            )
            .await
            .map_err(ConnectFailure::Relay)?;
        let grant = unverified::<Grant>(&signed).map_err(|e| ConnectFailure::Other(e.to_string()))?;
        let mut conn = Connection {
            id: format!("mc_{}", ulid_lower()),
            account_id: crate::oauth::OWNER_ACCOUNT.into(),
            owner_id: grant.owner_id.clone(),
            client_id: c.id.clone(),
            client_name: name,
            state: STATE_ACTIVE.into(),
            consent_ua: clip(ua, 200),
            created_at: now,
            approved_at: now,
            grant_id: grant.grant_id.clone(),
            grant: Some(signed.encode_to_vec()),
            root_chain: chain.map(|c| c.encode_to_vec()),
            ..Default::default()
        };
        let stored = self.vault.seal(&der, &key_aad(&conn.id)).map_err(|e| e.to_string()).and_then(|sealed| {
            conn.sealed_key = Some(sealed);
            self.db.put_connection(&conn).map_err(|e| e.to_string())
        });
        if let Err(e) = stored {
            // The grant names a key nobody keeps: revoked (工单 #239 G-L05).
            if let Err(re) = self.relay.revoke_grants(&grant.owner_id, vec![grant.grant_id.clone()]) {
                self.warn(
                    "mcp: revoke the grant of a connection not made",
                    &[("grant", grant.grant_id.clone()), ("err", re)],
                );
            }
            return Err(ConnectFailure::Other(e));
        }
        self.mu.lock().unwrap().keys.insert(conn.id.clone(), CachedKey { key, exp: now + KEY_CACHE_TTL });
        let mut c = c.clone();
        c.last_used = now;
        let _ = self.db.put_client(&c);
        self.replace_older(&conn).await;
        self.info(
            "mcp: connected",
            &[("connection", conn.id.clone()), ("client", c.id.clone()), ("grant", grant.grant_id.clone())],
        );
        Ok(conn)
    }

    /// `replaceOlder`: the account's earlier connections of the same app
    /// end once a new one is made (those made before it, or at the same
    /// millisecond with a smaller id).
    async fn replace_older(self: &Arc<Self>, c: &Connection) {
        let filter = ConnectionFilter {
            account_id: c.account_id.clone(),
            states: vec![STATE_ACTIVE.into()],
            ..Default::default()
        };
        let Ok(conns) = self.db.list_connections(&filter) else { return };
        for old in conns {
            let earlier = old.created_at < c.created_at || old.created_at == c.created_at && old.id < c.id;
            if old.id != c.id && old.client_id == c.client_id && earlier {
                let _ = self.end_connection(&old.id, STATE_REVOKED, "replaced by a new connection").await;
            }
        }
    }

    /// `endConnection`: its tokens stop working, its key is destroyed and
    /// its grant revoked. Once begun it runs to its end, though the request
    /// that asked for it goes away (工单 #239 G-03).
    pub(crate) async fn end_connection(self: &Arc<Self>, id: &str, state: &str, reason: &str) -> Result<(), String> {
        let g = self.clone();
        let (id, state, reason) = (id.to_string(), state.to_string(), reason.to_string());
        let run = tokio::spawn(async move {
            let _l = g.conn_lock(&id).await;
            match g.db.get_connection(&id) {
                Ok(Some(c)) => g.end(c, &state, &reason).map(|_| ()),
                Ok(None) => Ok(()),
                Err(e) => Err(e.to_string()),
            }
        });
        run.await.map_err(|e| e.to_string())?
    }

    /// `end`, with the connection's lock held. The connection is recorded
    /// ended first (工单 #239 G-03).
    pub(crate) fn end(&self, mut c: Connection, state: &str, reason: &str) -> Result<Connection, String> {
        if !c.live() {
            return Ok(c);
        }
        let now = self.now();
        c.state = state.into();
        c.ended_at = now;
        c.end_reason = reason.into();
        c.sealed_key = None;
        self.db.put_connection(&c).map_err(|e| e.to_string())?;
        if let Err(e) = self.db.revoke_tokens(&c.id, "", now) {
            self.warn("mcp: revoke the connection's tokens", &[("connection", c.id.clone()), ("err", e.to_string())]);
        }
        if !c.grant_id.is_empty()
            && !c.owner_id.is_empty()
            && let Err(e) = self.relay.revoke_grants(&c.owner_id, vec![c.grant_id.clone()])
        {
            self.warn("mcp: revoke the grant", &[("connection", c.id.clone()), ("err", e)]);
        }
        self.mu.lock().unwrap().keys.remove(&c.id);
        self.drop_peer(&c);
        if let Err(e) = self.db.delete_inbox(&c.id) {
            self.warn("mcp: delete the inbox", &[("connection", c.id.clone()), ("err", e.to_string())]);
        }
        let inbox = agent_id(&c);
        if !inbox.is_empty() {
            self.forget_doorbells(&c.owner_id, &inbox);
        }
        self.info(
            "mcp: connection ended",
            &[("connection", c.id.clone()), ("state", state.to_string()), ("reason", reason.to_string())],
        );
        Ok(c)
    }

    /// `dropPeer` (and, for an ended connection, `limits.Delete`): what the
    /// MCP server keeps for a connection's calls, which hold its old grant.
    fn drop_peer(&self, _c: &Connection) {}

    /// `forgetDoorbells`: the doorbells of an agent that ended.
    pub(crate) fn forget_doorbells(&self, owner_id: &str, inbox: &str) {
        let Ok(bells) = self.db.list_doorbells(owner_id, inbox) else { return };
        for d in bells {
            let _ = self.db.delete_doorbell(owner_id, inbox, &d.name);
        }
    }

    /// `Forget`: the doorbells of an agent whose grant the relay revoked go,
    /// and the connection that agent is ends, apart (工单 #239 G-01).
    pub fn forget(self: &Arc<Self>, owner_id: &str, inbox: &str) {
        self.forget_doorbells(owner_id, inbox);
        let (g, owner, inbox) = (self.clone(), owner_id.to_string(), inbox.to_string());
        tokio::spawn(async move { g.end_agent(&owner, &inbox).await });
    }

    /// `endAgent`: the live connections that are the owner's agent inbox
    /// end (the relay revoked its grant).
    pub async fn end_agent(self: &Arc<Self>, owner_id: &str, inbox: &str) {
        let filter =
            ConnectionFilter { owner_id: owner_id.into(), states: vec![STATE_ACTIVE.into()], ..Default::default() };
        let conns = match self.db.list_connections(&filter) {
            Ok(c) => c,
            Err(e) => {
                self.warn(
                    "mcp: ending a revoked agent's connection",
                    &[("owner", owner_id.into()), ("agent", inbox.into()), ("err", e.to_string())],
                );
                return;
            }
        };
        for c in conns {
            if agent_id(&c) == inbox {
                let _ = self.end_connection(&c.id, STATE_REVOKED, "revoked by the owner").await;
            }
        }
    }

    /// `OwnerGone`: the connections of an owner the server forgot end;
    /// their inboxes, hooks, doorbells and wake links go too.
    pub async fn owner_gone(self: &Arc<Self>, owner_id: &str) {
        let filter = ConnectionFilter { owner_id: owner_id.into(), ..Default::default() };
        let conns = match self.db.list_connections(&filter) {
            Ok(c) => c,
            Err(e) => {
                self.warn(
                    "mcp: ending a forgotten owner's connections",
                    &[("owner", owner_id.into()), ("err", e.to_string())],
                );
                return;
            }
        };
        for c in conns {
            if c.live() {
                let _ = self.end_connection(&c.id, STATE_REVOKED, "the owner started over").await;
            }
            if let Err(e) = self.db.delete_inbox(&c.id) {
                self.warn("mcp: forgetting an inbox", &[("connection", c.id.clone()), ("err", e.to_string())]);
            }
        }
        if let Ok(hooks) = self.db.list_owner_hooks(owner_id) {
            for h in hooks {
                if let Err(e) = self.db.delete_hook(&h.id) {
                    self.warn("mcp: forgetting a hook", &[("owner", owner_id.into()), ("err", e.to_string())]);
                }
            }
        }
        let bells = match self.db.list_doorbells(owner_id, "") {
            Ok(b) => b,
            Err(e) => {
                self.warn(
                    "mcp: forgetting a forgotten owner's doorbells",
                    &[("owner", owner_id.into()), ("err", e.to_string())],
                );
                return;
            }
        };
        for d in bells {
            if let Err(e) = self.db.delete_doorbell(owner_id, &d.inbox, &d.name) {
                self.warn("mcp: forgetting a doorbell", &[("owner", owner_id.into()), ("err", e.to_string())]);
            }
        }
        if let Ok(links) = self.db.list_wake_links(owner_id, 0) {
            for l in links {
                if let Err(e) = self.db.delete_wake_link(&l.code_hash, wall_ms()) {
                    self.warn("mcp: forgetting a wake link", &[("owner", owner_id.into()), ("err", e.to_string())]);
                }
            }
        }
    }

    /// `endLapsed`: the live connections no app can use any more end (their
    /// grant expired, or they hold no refresh token that works).
    pub(crate) async fn end_lapsed(self: &Arc<Self>) {
        let now = self.now();
        let filter = ConnectionFilter { states: vec![STATE_ACTIVE.into()], ..Default::default() };
        let conns = match self.db.list_connections(&filter) {
            Ok(c) => c,
            Err(e) => {
                self.warn("mcp: ending lapsed connections", &[("err", e.to_string())]);
                return;
            }
        };
        for c in conns {
            if let Some(exp) = grant_expiry(&c)
                && exp <= now
            {
                let _ = self.end_connection(&c.id, STATE_EXPIRED, "grant expired").await;
            }
        }
        match self.db.tokenless_connections(now - CODE_TTL, now) {
            Ok(ids) => {
                for id in ids {
                    let _ = self.end_connection(&id, STATE_EXPIRED, "its tokens expired").await;
                }
            }
            Err(e) => self.warn("mcp: ending lapsed connections", &[("err", e.to_string())]),
        }
    }

    /// `key`: a connection's client private key.
    #[allow(dead_code)] // the MCP tools' (R1c-3)
    pub(crate) fn key(&self, c: &Connection) -> Result<SoftwareKey, String> {
        let now = self.now();
        if let Some(k) = self.mu.lock().unwrap().keys.get(&c.id)
            && now < k.exp
        {
            return Ok(k.key.clone());
        }
        let Some(sealed) = &c.sealed_key else { return Err("the connection's key is gone".into()) };
        let der = self.vault.open(sealed, &key_aad(&c.id)).map_err(|e| format!("open the connection's key: {e}"))?;
        let key = SoftwareKey::from_pkcs8_der(&der).map_err(|_| "the connection's key is not ECDSA".to_string())?;
        self.mu.lock().unwrap().keys.insert(c.id.clone(), CachedKey { key: key.clone(), exp: now + KEY_CACHE_TTL });
        Ok(key)
    }

    /// `adopted`: stores the grant (or root chain) a command picked up.
    #[allow(dead_code)] // the MCP tools' (R1c-3)
    pub(crate) async fn adopted(self: &Arc<Self>, id: &str, rc: RootChain, grant: Signed) {
        let _l = self.conn_lock(id).await;
        let Ok(Some(mut c)) = self.db.get_connection(id) else { return };
        if c.state != STATE_ACTIVE {
            return;
        }
        c.root_chain = Some(rc.encode_to_vec());
        c.grant = Some(grant.encode_to_vec());
        let _ = self.db.put_connection(&c);
    }

    /// `touch`: the connection was used (recorded at most once a minute),
    /// and the relay is told at once.
    pub(crate) async fn touch(self: &Arc<Self>, c: &Connection) {
        let now = self.now();
        self.relay.client_active(&c.owner_id, &agent_id(c), UNIX_EPOCH + Duration::from_millis(now.max(0) as u64));
        if now - c.last_used < 60_000 {
            return;
        }
        let _l = self.conn_lock(&c.id).await;
        let Ok(Some(mut cur)) = self.db.get_connection(&c.id) else { return };
        cur.last_used = now;
        let _ = self.db.put_connection(&cur);
    }

    /// `recallActivity`: the relay is told when each live connection was
    /// last used (a relay just started knows only what was since).
    pub(crate) fn recall_activity(&self) {
        let filter = ConnectionFilter { states: vec![STATE_ACTIVE.into()], ..Default::default() };
        let conns = match self.db.list_connections(&filter) {
            Ok(c) => c,
            Err(e) => {
                self.warn("mcp: recalling activity", &[("err", e.to_string())]);
                return;
            }
        };
        for c in conns {
            if c.last_used != 0 {
                self.relay.client_active(
                    &c.owner_id,
                    &agent_id(&c),
                    UNIX_EPOCH + Duration::from_millis(c.last_used.max(0) as u64),
                );
            }
        }
    }

    /// `renameHosted`: live connections made before 工单 #85 are named by
    /// their app alone, on their grant too. Once, on a self-hosted relay.
    pub(crate) async fn rename_hosted(self: &Arc<Self>) {
        let filter = ConnectionFilter { states: vec![STATE_ACTIVE.into()], ..Default::default() };
        let conns = match self.db.list_connections(&filter) {
            Ok(c) => c,
            Err(e) => {
                self.warn("mcp: renaming connections", &[("err", e.to_string())]);
                return;
            }
        };
        for c in conns {
            let Some(app) = hosted_label(&c.client_name) else { continue };
            let mut name = app.to_string();
            if let Ok(Some(cl)) = self.db.get_client(&c.client_id) {
                name = label(&cl.name);
            }
            let _l = self.conn_lock(&c.id).await;
            if let Ok(Some(mut cur)) = self.db.get_connection(&c.id)
                && cur.live()
                && cur.client_name == c.client_name
            {
                let res = self.relay.rename_grant(&cur.grant_id, &cur.client_name, &name).map(|signed| {
                    if let Some(s) = signed {
                        cur.grant = Some(s.encode_to_vec());
                    }
                });
                let res = res.map_err(|e| e.message).and_then(|_| {
                    cur.client_name = name.clone();
                    self.db.put_connection(&cur).map_err(|e| e.to_string())
                });
                match res {
                    Err(e) => self.warn("mcp: renaming a connection", &[("connection", c.id.clone()), ("err", e)]),
                    Ok(()) => self.info("mcp: connection renamed", &[("connection", c.id.clone()), ("name", name)]),
                }
            }
            self.drop_peer(&c);
        }
    }

    /// `linkReplaced`: each live connection's grant says which of its app's
    /// earlier connections it took the place of (工单 #234). Once.
    pub(crate) async fn link_replaced(self: &Arc<Self>) {
        let filter = ConnectionFilter { states: vec![STATE_ACTIVE.into()], ..Default::default() };
        let live = match self.db.list_connections(&filter) {
            Ok(c) => c,
            Err(e) => {
                self.warn("mcp: linking connections", &[("err", e.to_string())]);
                return;
            }
        };
        for c in live {
            let all = ConnectionFilter { account_id: c.account_id.clone(), ..Default::default() };
            let Ok(all) = self.db.list_connections(&all) else { continue };
            let replaces = replaced_clients(&all, &c.client_id, &c.id, c.created_at);
            if replaces.is_empty() {
                continue;
            }
            let _l = self.conn_lock(&c.id).await;
            if let Ok(Some(mut cur)) = self.db.get_connection(&c.id)
                && cur.live()
            {
                let res = match self.relay.set_grant_replaces(&cur.grant_id, replaces.clone()) {
                    Ok(Some(signed)) => {
                        cur.grant = Some(signed.encode_to_vec());
                        let r = self.db.put_connection(&cur).map_err(|e| e.to_string());
                        self.info(
                            "mcp: connection takes the place of earlier ones",
                            &[("connection", c.id.clone()), ("earlier", replaces.len().to_string())],
                        );
                        r
                    }
                    Ok(None) => Ok(()),
                    Err(e) => Err(e.message),
                };
                if let Err(e) = res {
                    self.warn("mcp: linking a connection", &[("connection", c.id.clone()), ("err", e)]);
                }
            }
            self.drop_peer(&c);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_as_go() {
        assert_eq!(label("Claude"), "Claude");
        let long = "é".repeat(40);
        let l = label(&long);
        assert!(l.len() <= 64 && l.ends_with('…'), "{l}");
        assert_eq!(l.chars().count(), 31);
        assert_eq!(hosted_label("Muse (127.0.0.1)"), Some("Muse"));
        assert_eq!(hosted_label("Muse (a b)"), None);
        assert_eq!(hosted_label("Muse"), None);
        assert_eq!(hosted_label("A (b) (c)"), Some("A (b)"));
    }
}
