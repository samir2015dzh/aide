//! Push to subscribed inboxes (Go push.go): the inbox resource, and what
//! subscribing to it answers. The subscriptions themselves
//! (subscriptions/listen) come with R1c-6.

use std::sync::Arc;

use crate::connections::agent_id;
use crate::doorbells::{INBOX_URI_SCHEME, inbox_uri, wake_name};
use crate::gateway::Gateway;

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

/// `ringText`.
pub(crate) fn ring_text(name: &str) -> String {
    if name.is_empty() {
        return "Messages are waiting for you in Aide: call message_list, with as set to your own name if you use one (or run: aide message list), handle them, then acknowledge each.".into();
    }
    format!(
        "Messages are waiting for {name} in Aide: call message_list with as {} (or run: aide message list --as {name}), handle them, then acknowledge each.",
        crate::clients::go_quote(name)
    )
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
                // ringBody: type, as (omitempty), waiting (omitempty), text.
                let mut o = String::from("{\"type\":\"aide.inbox\"");
                if !as_.is_empty() {
                    o += ",\"as\":";
                    crate::goval::write_string(&mut o, &as_);
                }
                if waiting > 0 {
                    o += &format!(",\"waiting\":{waiting}");
                }
                o += ",\"text\":";
                crate::goval::write_string(&mut o, &text);
                o.push('}');
                Ok(Some(o))
            }
            _ => Ok(None),
        }
    }

    /// `subscribeInbox`: an agent subscribes to its own inbox only.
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
        Err("subscriptions are not served yet".into())
    }
}
