//! pkg/relay/activity_test.go. The MCP gateway's part is not here: this
//! relay runs no gateway, so nothing calls `ClientActive` (an agent's call
//! through it) or `IssueGrant`; an agent whose key a server holds is a grant
//! with a custodian put in the store, and its calls are its last_seen set
//! as `ClientActive` sets it.

use std::time::{Duration, SystemTime};

use aide_identity::SoftwareKey;
use aide_identity::pb::{Grant, Signed};
use aide_proto::aide::relay::v1::{ClientEntry, JoinKind, Presence};
use buffa_types::google::protobuf::Timestamp;

use super::*;
use crate::fanout::ACTIVE_WINDOW;

/// An agent whose key a server holds ("gateway"), as `IssueGrant` keeps it.
fn custodied(ts: &TestServer, label: &str) -> Grant {
    let key = ts.s.store.server_key().unwrap().unwrap();
    let mut g =
        crate::account::default_grant(&ts.t.owner_id, &spki(&SoftwareKey::generate()), label, SystemTime::now());
    g.custodian = "gateway".into();
    ts.s.store.put_grant(&g, &aide_identity::sign(&g, &key).unwrap()).unwrap();
    g
}

fn entry(ts: &TestServer, client_id: &str) -> ClientEntry {
    let entries = ts.s.client_entries(&ts.t).unwrap();
    let e = entries.into_iter().find(|e| {
        e.grant
            .as_option()
            .and_then(|sg| aide_identity::unverified::<Grant>(sg).ok())
            .is_some_and(|g| g.client_id == client_id)
    });
    e.unwrap_or_else(|| panic!("{client_id} is not listed"))
}

fn presence(ts: &TestServer, client_id: &str) -> Option<Presence> {
    ts.s.presence(&ts.t).into_iter().find(|p| p.inbox == client_id)
}

fn seen(ts: &TestServer, client_id: &str, at: SystemTime) {
    ts.t.live.lock().unwrap().last_seen.insert(client_id.into(), at);
}

fn at(ts: Option<&Timestamp>) -> Option<Timestamp> {
    ts.cloned()
}

/// `TestOnlineByLastCall`: an agent whose key a server holds is online by
/// its last call, within `ACTIVE_WINDOW`, and then offline with when that
/// was; an agent with a connection of its own is online only while
/// connected, its last connection said once it left (工单 #94). (Go's "an
/// earlier call doesn't take it back" is `ClientActive`'s, not ported.)
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn online_by_last_call() {
    let ts = TestServer::new().await;
    let mcp = custodied(&ts, "Muse");
    let (_, agent) = joiner(JoinKind::JOIN_KIND_AGENT);
    let own: Grant = aide_identity::unverified(&credential(&ts.log_in(agent).await.unwrap())).unwrap();
    let stamp = |t: SystemTime| Some(Timestamp::from(t));

    // Never called: offline, with nothing to say when.
    let e = entry(&ts, &mcp.client_id);
    assert!(!e.online && !e.recent && e.last_seen.as_option().is_none(), "before any call: {e:?}");
    // A call five minutes ago, as a client calling every five minutes:
    // online by it, said so, for the owner and the roster alike.
    let called = SystemTime::now() - Duration::from_secs(5 * 60);
    seen(&ts, &mcp.client_id, called);
    let e = entry(&ts, &mcp.client_id);
    assert!(e.online && e.recent && at(e.last_seen.as_option()) == stamp(called), "a call 5 minutes ago: {e:?}");
    let p = presence(&ts, &mcp.client_id);
    assert!(p.as_ref().is_some_and(|p| p.online && p.recent), "the roster's presence: {p:?}");

    // Its last call past the window: offline, with when it called.
    let old = SystemTime::now() - ACTIVE_WINDOW - Duration::from_secs(60);
    seen(&ts, &mcp.client_id, old);
    let e = entry(&ts, &mcp.client_id);
    assert!(!e.online && !e.recent && at(e.last_seen.as_option()) == stamp(old), "its call past the window: {e:?}");
    let p = presence(&ts, &mcp.client_id);
    assert!(p.as_ref().is_some_and(|p| !p.online && !p.recent), "the roster's presence past the window: {p:?}");

    // An agent with a connection of its own is not online by what it did:
    // gone a minute ago, it is offline.
    let left = SystemTime::now() - Duration::from_secs(60);
    seen(&ts, &own.client_id, left);
    let e = entry(&ts, &own.client_id);
    assert!(!e.online && !e.recent && at(e.last_seen.as_option()) == stamp(left), "an agent of its own, gone: {e:?}");
}

/// `TestMailable`: an agent is mailable once its inbox is registered (工单
/// #161): before that, online or not, the owner's list says a message cannot
/// go to it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mailable() {
    let ts = TestServer::new().await;
    let g = custodied(&ts, "Bot");
    seen(&ts, &g.client_id, SystemTime::now());
    assert_eq!(entry(&ts, &g.client_id).mailable, Some(false), "online with no inbox");
    let reg = Signed { body: b"reg".to_vec(), ..Default::default() };
    ts.s.store.put_registration(&g.client_id, &reg).unwrap();
    assert_eq!(entry(&ts, &g.client_id).mailable, Some(true), "with its inbox registered");
}
