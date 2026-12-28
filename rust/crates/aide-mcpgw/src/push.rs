//! Pushing a ring over the agent's own MCP connection (Go push.go, 工单
//! #281 B): an agent that keeps a subscriptions/listen open on its inbox
//! is told the moment a message lands there, as
//! notifications/resources/updated whose _meta "aide/ring" is the
//! doorbell's ring body. Messages wait in the inbox until acknowledged: a
//! subscription that opens is told at once of what already waits, and
//! what still waits is told again after 15 minutes and an hour.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::Bytes;
use tokio::sync::mpsc;

use crate::connections::agent_id;
use crate::doorbells::{INBOX_URI_SCHEME, RING_AGAIN, inbox_uri, ring_body, ring_text, wake_name};
use crate::gateway::Gateway;
use crate::goval::{Val, val_obj};
use crate::store::Connection;

/// `pushProtocol`: the MCP version whose subscriptions outlive a request.
const PUSH_PROTOCOL: &str = "2026-07-28";

/// `inboxResourceDescription`.
pub(crate) const INBOX_RESOURCE_DESCRIPTION: &str = "Your Aide inbox: subscribe to it (subscriptions/listen with resourceSubscriptions, or resources/subscribe) to be told within seconds when messages arrive, as notifications/resources/updated whose _meta \"aide/ring\" says how many wait and how to read them; then call message_list and acknowledge each with message_ack. Use your own inbox's address, which aide_status gives as messages.push.uri (aide://inbox/<your client id>, with ?as=<name> for a bot's own name). Reading it says how many wait.";

/// `parseInboxURI`: the agent and name an inbox's resource names.
pub(crate) fn parse_inbox_uri(uri: &str) -> Result<(String, String), String> {
    let bad = || format!("not an inbox: {}", crate::clients::go_quote(uri));
    let rest = uri.strip_prefix(INBOX_URI_SCHEME).ok_or_else(bad)?;
    let (client, query) = rest.split_once('?').unwrap_or((rest, ""));
    if !client.starts_with("c_") || client.contains(['/', '#']) {
        return Err(bad());
    }
    let mut name = String::new();
    if !query.is_empty() {
        let (q, failed) = crate::gourl::parse_query(query);
        if failed {
            return Err(bad());
        }
        name = wake_name(q.get("as").and_then(|v| v.first()).map(String::as_str).unwrap_or(""))?;
    }
    Ok((client.to_string(), name))
}

/// `pushGap`: pushes to one inbox are at least this far apart, so a burst
/// of messages is one push, told how many wait.
const PUSH_GAP: Duration = Duration::from_secs(2);

/// `MetaKeySubscriptionID`: where a listen's notifications say which
/// listen they belong to.
pub(crate) const META_SUBSCRIPTION_ID: &str = "io.modelcontextprotocol/subscriptionId";

/// What this node knows of the inboxes subscribed on it (`pushes`), and
/// the listens open on it by the resource they subscribe to (the SDK's
/// resourceSubscriptions).
#[derive(Default)]
pub(crate) struct Pushes {
    subs: Mutex<HashMap<String, PushSub>>,
    listens: Mutex<HashMap<String, Vec<Listen>>>,
    next: AtomicU64,
}

/// `pushSub`.
struct PushSub {
    owner: String,
    inbox: String,
    name: String,
    uri: String,
    /// Subscriptions open on this node.
    open: i64,
    /// Waiting when last told (0: tell again on any).
    told: usize,
    /// The last push, by the gateway's clock (0: none).
    last: i64,
    /// And by this process's, for the gap.
    last_real: Option<Instant>,
    /// Pushes since the last new message.
    again: usize,
    /// A push waits for the gap.
    pending: bool,
}

/// A listen's stream: its subscription id (the listen request's id, as
/// JSON) and where its events go.
struct Listen {
    n: u64,
    id: String,
    tx: mpsc::UnboundedSender<Bytes>,
}

fn push_key(owner: &str, uri: &str) -> String {
    format!("{owner}\0{uri}")
}

/// An SSE event of a server notification.
pub(crate) fn sse_notification(method: &str, params: &str) -> Bytes {
    let mut o = String::from("event: message\ndata: {\"jsonrpc\":\"2.0\",\"method\":");
    crate::goval::write_string(&mut o, method);
    o += ",\"params\":";
    o += params;
    o += "}\n\n";
    Bytes::from(o)
}

impl Gateway {
    /// `pushWaiting`: how many messages wait for the inbox (for a name, or
    /// all), and the name they wait for when only one has any.
    pub(crate) fn push_waiting(&self, owner: &str, inbox: &str, name: &str) -> (usize, String) {
        let by_name = self.relay.rings_waiting(owner, inbox);
        if !name.is_empty() {
            return (by_name.get(name).copied().unwrap_or(0), name.to_string());
        }
        let (mut waiting, mut only, mut names) = (0, String::new(), 0);
        for (n, cnt) in &by_name {
            if *cnt == 0 {
                continue;
            }
            waiting += cnt;
            names += 1;
            only = n.clone();
        }
        if names == 1
            && !only.is_empty()
            && let Ok(norm) = aide_identity::normalize_name(&only)
        {
            return (waiting, norm);
        }
        (waiting, String::new())
    }

    /// `readInbox`: the inbox resource's text; None when it is not the
    /// caller's (not found).
    pub(crate) async fn read_inbox(self: &Arc<Self>, conn: &str, uri: &str) -> Result<Option<String>, String> {
        let c = self.connection_of(conn).await?;
        match parse_inbox_uri(uri) {
            Ok((client, name)) if client == agent_id(&c) => {
                let (waiting, as_) = self.push_waiting(&c.owner_id, &client, &name);
                let text = if waiting > 0 { ring_text(&as_) } else { "No messages wait for you in Aide.".into() };
                let o = String::from_utf8(ring_body("aide.inbox", &as_, waiting, &text)).unwrap_or_default();
                Ok(Some(o))
            }
            _ => Ok(None),
        }
    }

    /// `subscribeInbox`: an agent subscribes to its own inbox only; what
    /// already waits is told soon after.
    pub(crate) async fn subscribe_inbox(self: &Arc<Self>, conn: &str, uri: &str, version: &str) -> Result<(), String> {
        // Before 2026-07-28 a subscription lives in a session, and this
        // gateway keeps none (each request is its own): it would hear
        // nothing. Said so, with the way that works.
        if version < PUSH_PROTOCOL {
            return Err(format!(
                "subscribing to your inbox needs MCP {PUSH_PROTOCOL} or later (subscriptions/listen); with an older client, wait on message_list (wait=true) or set up a doorbell with message_wake"
            ));
        }
        let c = self.connection_of(conn).await?;
        let (client, name) = parse_inbox_uri(uri)?;
        if client != agent_id(&c) {
            return Err(format!("an agent subscribes to its own inbox only: {}", inbox_uri(&agent_id(&c), &name)));
        }
        let key = push_key(&c.owner_id, uri);
        {
            let mut subs = self.pushes.subs.lock().unwrap();
            let s = subs.entry(key.clone()).or_insert_with(|| PushSub {
                owner: c.owner_id.clone(),
                inbox: client.clone(),
                name: name.clone(),
                uri: uri.to_string(),
                open: 0,
                told: 0,
                last: 0,
                last_real: None,
                again: 0,
                pending: false,
            });
            s.open += 1;
            (s.told, s.again) = (0, 0); // a new subscription is told what already waits
        }
        self.info("mcp: an inbox subscribed", &[("owner", c.owner_id.clone()), ("inbox", client), ("name", name)]);
        self.push_soon(key, PUSH_GAP / 4);
        Ok(())
    }

    /// `unsubscribeInbox`: a listen that held the subscription has ended.
    pub(crate) fn unsubscribe_inbox(&self, conn: &str, uri: &str) {
        let Ok(Some(c)) = self.db.get_connection(conn) else { return };
        if !c.live() {
            return; // its connection ended: nothing to keep
        }
        let key = push_key(&c.owner_id, uri);
        let mut subs = self.pushes.subs.lock().unwrap();
        if let Some(s) = subs.get_mut(&key) {
            s.open -= 1;
            if s.open <= 0 {
                subs.remove(&key);
            }
        }
    }

    /// Opens a listen's stream on the resources it subscribed to: what it
    /// is told goes to tx, from now until the client lets go of it, when
    /// its subscriptions end.
    pub(crate) fn hold_listen(
        self: &Arc<Self>,
        conn: &str,
        id: String,
        uris: Vec<String>,
        tx: mpsc::UnboundedSender<Bytes>,
    ) {
        let n = self.pushes.next.fetch_add(1, Ordering::Relaxed);
        {
            let mut ls = self.pushes.listens.lock().unwrap();
            for u in &uris {
                ls.entry(u.clone()).or_default().push(Listen { n, id: id.clone(), tx: tx.clone() });
            }
        }
        let (g, conn) = (self.clone(), conn.to_string());
        tokio::spawn(async move {
            tx.closed().await;
            {
                let mut ls = g.pushes.listens.lock().unwrap();
                for u in &uris {
                    if let Some(v) = ls.get_mut(u) {
                        v.retain(|l| l.n != n);
                        if v.is_empty() {
                            ls.remove(u);
                        }
                    }
                }
            }
            for u in uris.iter().rev() {
                g.unsubscribe_inbox(&conn, u);
            }
        });
    }

    /// `pushFor`: pushes to the subscriptions a message to inbox and name
    /// wakes: the name's own, and the agent's own, which hears of every
    /// message.
    pub(crate) fn push_for(self: &Arc<Self>, owner_id: &str, inbox: &str, name: &str) {
        let mut keys = vec![push_key(owner_id, &inbox_uri(inbox, ""))];
        if !name.is_empty() {
            keys.push(push_key(owner_id, &inbox_uri(inbox, name)));
        }
        let due: Vec<String> = {
            let mut subs = self.pushes.subs.lock().unwrap();
            keys.into_iter().filter(|k| subs.get_mut(k).map(|s| s.again = 0).is_some()).collect()
        };
        for k in due {
            self.push_soon(k, Duration::ZERO);
        }
    }

    /// `pushSoon`: pushes to a subscription after wait, and not within the
    /// gap of its last push.
    fn push_soon(self: &Arc<Self>, key: String, wait: Duration) {
        let wait = {
            let mut subs = self.pushes.subs.lock().unwrap();
            let Some(s) = subs.get_mut(&key) else { return };
            if s.pending {
                return;
            }
            s.pending = true;
            match s.last_real {
                Some(t) => wait.max(PUSH_GAP.saturating_sub(t.elapsed())),
                None => wait,
            }
        };
        let g = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(wait).await;
            g.push_now(&key);
        });
    }

    /// `pushNow`: tells a subscription how many messages wait for it, if
    /// any do.
    fn push_now(&self, key: &str) {
        let (owner, inbox, name, uri) = {
            let mut subs = self.pushes.subs.lock().unwrap();
            let Some(s) = subs.get_mut(key) else { return };
            s.pending = false;
            (s.owner.clone(), s.inbox.clone(), s.name.clone(), s.uri.clone())
        };
        let (waiting, as_) = self.push_waiting(&owner, &inbox, &name);
        {
            let mut subs = self.pushes.subs.lock().unwrap();
            let Some(s) = subs.get_mut(key) else { return };
            if waiting == 0 {
                s.told = 0;
                return;
            }
            (s.told, s.last, s.last_real) = (waiting, self.now(), Some(Instant::now()));
        }
        let body = String::from_utf8(ring_body("aide.message", &as_, waiting, &ring_text(&as_))).unwrap_or_default();
        self.resource_updated(&uri, &body);
        self.info(
            "mcp: pushed a ring",
            &[("owner", owner), ("inbox", inbox), ("name", name), ("waiting", waiting.to_string())],
        );
    }

    /// `ResourceUpdated`: notifications/resources/updated to each listen
    /// subscribed to uri, its ring in the _meta.
    fn resource_updated(&self, uri: &str, ring: &str) {
        let ls = self.pushes.listens.lock().unwrap();
        for l in ls.get(uri).into_iter().flatten() {
            let mut p = String::from("{\"_meta\":{\"aide/ring\":");
            p += ring;
            p += ",";
            crate::goval::write_string(&mut p, META_SUBSCRIPTION_ID);
            p += ":";
            p += &l.id;
            p += "},\"uri\":";
            crate::goval::write_string(&mut p, uri);
            p.push('}');
            let _ = l.tx.send(sse_notification("notifications/resources/updated", &p));
        }
    }

    /// `pushAgainDue`: the loop's look at the subscriptions on this node:
    /// one whose inbox has more waiting than it was told is told now; one
    /// whose messages still wait is told again after 15 minutes, then an
    /// hour, as rings are.
    pub(crate) fn push_again_due(self: &Arc<Self>) {
        let looks: Vec<(String, String, String, String, usize, usize, i64)> = {
            let subs = self.pushes.subs.lock().unwrap();
            subs.iter()
                .filter(|(_, s)| !s.pending)
                .map(|(k, s)| (k.clone(), s.owner.clone(), s.inbox.clone(), s.name.clone(), s.told, s.again, s.last))
                .collect()
        };
        let now = self.now();
        for (key, owner, inbox, name, told, again, last) in looks {
            let (waiting, _) = self.push_waiting(&owner, &inbox, &name);
            if waiting == 0 {
                if let Some(s) = self.pushes.subs.lock().unwrap().get_mut(&key) {
                    (s.told, s.again) = (0, 0);
                }
            } else if waiting > told {
                self.push_soon(key, Duration::ZERO);
            } else if again < RING_AGAIN.len() && now - last >= RING_AGAIN[again] {
                if let Some(s) = self.pushes.subs.lock().unwrap().get_mut(&key) {
                    s.again += 1;
                }
                self.push_soon(key, Duration::ZERO);
            }
        }
    }

    /// `pushStatus`: what aide_status says of a connection's push: where to
    /// subscribe, and whether it is subscribed on this node.
    pub(crate) fn push_status(&self, c: &Connection, name: &str) -> Val {
        let uri = inbox_uri(&agent_id(c), name);
        let mut out = val_obj! {"uri" => uri.clone(), "subscribed" => false};
        if let Some(s) = self.pushes.subs.lock().unwrap().get(&push_key(&c.owner_id, &uri))
            && let Val::Obj(o) = &mut out
        {
            o.insert("subscribed".into(), Val::Bool(true));
            if s.last != 0 {
                o.insert("last_push".into(), Val::from(crate::uploads::rfc3339(s.last)));
            }
        }
        out
    }
}
