//! Doorbells (Go doorbells.go): what aide_status says of them, and the
//! message_wake tool. The rings, wake links and wake requests come with
//! R1c-4.

use std::sync::Arc;

use crate::connections::agent_id;
use crate::gateway::Gateway;
use crate::goval::{Val, val_obj};
use crate::mcp::CallResult;
use crate::store::Connection;
use crate::tools::failure;

/// `wakeDescription`.
pub(crate) const WAKE_DESCRIPTION: &str = include_str!("wake_description.txt");

/// `inboxURIScheme`.
pub(crate) const INBOX_URI_SCHEME: &str = "aide://inbox/";

/// `wakeName`: a bot's name in its one form; "" for none. The error is
/// the text of Go's connect error (invalid_argument).
pub(crate) fn wake_name(name: &str) -> Result<String, String> {
    if name.is_empty() {
        return Ok(String::new());
    }
    aide_identity::normalize_name(name)
        .map_err(|e| format!("invalid_argument: name {}: {e}", crate::clients::go_quote(name)))
}

/// `inboxURI`: the address of an inbox's resource.
pub(crate) fn inbox_uri(client_id: &str, name: &str) -> String {
    let mut u = format!("{INBOX_URI_SCHEME}{client_id}");
    if !name.is_empty() {
        u += "?as=";
        u += &crate::gourl::query_escape(name);
    }
    u
}

impl Gateway {
    /// `doorbellStatus`: where the connection's doorbell (for a name, if
    /// any) stands.
    pub(crate) fn doorbell_status(&self, c: &Connection, name: &str) -> Val {
        let client = agent_id(c);
        let mut out = val_obj! {"doorbell" => "none"};
        let Val::Obj(o) = &mut out else { unreachable!() };
        if name.is_empty() {
            o.insert("waiting".into(), Val::Num(self.relay.inbox_waiting(&c.owner_id, &client) as f64));
        }
        let Ok(Some(d)) = self.db.get_doorbell(&c.owner_id, &client, name) else { return out };
        let (state, reason) = if !d.broken.is_empty() {
            ("broken", Some(d.broken.clone()))
        } else if d.failures > 0 {
            ("failing", Some(d.failing.clone()))
        } else {
            ("on", None)
        };
        o.insert("doorbell".into(), Val::Str(state.into()));
        if let Some(r) = reason {
            o.insert("reason".into(), Val::Str(r));
        }
        out
    }

    /// `pushStatus`: the inbox's push subscription.
    pub(crate) fn push_status(&self, c: &Connection, name: &str) -> Val {
        // Subscriptions come with R1c-6: none is open before.
        val_obj! {"uri" => inbox_uri(&agent_id(c), name), "subscribed" => false}
    }

    /// `wakeTool`: message_wake.
    pub(crate) async fn wake_tool(self: &Arc<Self>, _c: &Connection, _args: Option<&[u8]>) -> CallResult {
        CallResult::doc(failure(1, "internal", "doorbells are not served yet", "", true))
    }
}
