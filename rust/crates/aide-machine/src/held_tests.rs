//! held_test.go's TestHeldMessages: why a message is held, the queue, its
//! release (reaching the session), discard and expiry.

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use aide_identity::pb::{BoundaryPolicy, BoundaryRule, Grant, TaskVisibility};
use aide_proto::aide::inbox::v1::{Address, Message};
use aide_proto::aide::session::v1::StartSessionRequest;
use buffa::MessageField;
use buffa_types::google::protobuf::Timestamp;
use connectrpc::ErrorCode;

use super::*;
use crate::machine::{Providers, test_machine_with};
use crate::sessions::Principal;
use crate::store::Project;

pub(crate) fn harness() -> (tempfile::TempDir, Arc<Machine>, String) {
    let mut ps = Providers::new();
    ps.insert("fake".into(), Arc::new(aide_provider::fake::Provider));
    let (d, n) = test_machine_with(ps);
    n.sessions.prepares.store(false, std::sync::atomic::Ordering::SeqCst);
    let dir = d.path().join("demo");
    std::fs::create_dir_all(&dir).unwrap();
    n.st.put_project(&Project { id: "demo".into(), path: dir.to_string_lossy().into_owned(), ..Default::default() })
        .unwrap();
    (d, n, String::new())
}

fn grant(id: &str, first: Option<SystemTime>) -> Grant {
    Grant {
        grant_id: format!("g_{id}"),
        client_id: id.into(),
        client_label: id.into(),
        machine_ids: vec!["*".into()],
        project_ids: vec!["*".into()],
        agents: vec!["*".into()],
        task_visibility: TaskVisibility::TASK_VISIBILITY_ALL.into(),
        first_issued_at: first.map(|t| MessageField::some(Timestamp::from(t))).unwrap_or_default(),
        ..Default::default()
    }
}

#[tokio::test]
async fn held_messages() {
    let (_d, n, _) = harness();
    let req = StartSessionRequest {
        project_id: "demo".into(),
        agent: "fake".into(),
        prompt: "hello".into(),
        ..Default::default()
    };
    let sid = n.sessions.start(&Principal::owner(), &req).await.unwrap().session_id;
    let now = SystemTime::now();
    let day = Duration::from_secs(24 * 3600);
    let fresh = grant("c_fresh", Some(now - day));
    let settled = grant("c_settled", Some(now - 30 * day));
    let old = grant("c_old", None);
    n.mu.lock().unwrap().grants.extend([fresh.clone(), settled.clone(), old.clone()]);
    let letter = |id: &str, from: &str, text: &str, hop: u32| Message {
        message_id: id.into(),
        from: MessageField::some(Address { inbox: from.into(), ..Default::default() }),
        to: MessageField::some(Address { inbox: n.machine_id.clone(), session: sid.clone(), ..Default::default() }),
        text: text.into(),
        trace_id: "tr_1".into(),
        hop,
        ..Default::default()
    };
    // The boundary, as the post office handed it (placeholder rules).
    let rule = |cat: &str, pat: &str, kind: &str| BoundaryRule {
        category: cat.into(),
        patterns: vec![pat.into()],
        recipient_kinds: vec![kind.into()],
        ..Default::default()
    };
    *n.m3_7.boundary.lock().unwrap() = Some(Arc::new(aide_cli::boundary::compile(&BoundaryPolicy {
        rules: vec![rule("example", "placeholder-secret", "fake"), rule("elsewhere", "placeholder-other", "codex")],
        ..Default::default()
    })));
    for (g, m, want) in [
        (&fresh, letter("msg_01a", "c_fresh", "say hi", 1), "new_agent"),
        (&settled, letter("msg_01b", "c_settled", "say hi", 1), ""),
        (&old, letter("msg_01c", "c_old", "say hi", 2), ""),
        (&old, letter("msg_01d", "c_old", "say hi", 3), "long_chain"),
        (&settled, letter("msg_01e", "c_settled", "the placeholder-secret is", 1), "boundary"),
        (&settled, letter("msg_01f", "c_settled", "the placeholder-other is", 1), ""),
    ] {
        assert_eq!(n.hold_why(g, &m, now).0, want, "{}", m.message_id);
    }
    let (_, detail) = n.hold_why(&settled, &letter("msg_01e", "c_settled", "the placeholder-secret is", 1), now);
    assert_eq!(detail, "it matches the owner's information boundary: example", "the category, never what matched");
    assert_eq!(n.hold_why(&fresh, &letter("m", "c_fresh", "x", 1), now).1, "c_fresh was let in less than 7 days ago");
    // A session the agent started takes its words as its own work.
    let mine = n.sessions.start(&Principal::client("c_fresh", fresh.clone()), &req).await.unwrap().session_id;
    let mut m = letter("msg_01z", "c_fresh", "say hi", 5);
    m.to = MessageField::some(Address { inbox: n.machine_id.clone(), session: mine, ..Default::default() });
    assert_eq!(n.hold_why(&fresh, &m, now).0, "");

    // Held and listed, once.
    assert!(
        n.hold(&letter("msg_01a", "c_fresh", "say released", 1), "c_fresh", "Fresh", "new_agent", "new", true).unwrap()
    );
    assert!(
        !n.hold(&letter("msg_01a", "c_fresh", "say released", 1), "c_fresh", "Fresh", "new_agent", "new", true)
            .unwrap()
    );
    let l = n.held_messages();
    assert_eq!(l.messages.len(), 1);
    let h = &l.messages[0];
    assert_eq!((h.from_name.as_str(), h.reason.as_str(), h.session_id.as_str()), ("Fresh", "new_agent", sid.as_str()));
    let at = |t: Option<&Timestamp>| SystemTime::try_from(t.unwrap().clone()).unwrap();
    assert_eq!(at(h.expires_at.as_option()).duration_since(at(h.held_at.as_option())).unwrap(), HELD_FOR);
    assert_eq!(h.from, "c_fresh");
    // Released: handed to its session.
    n.release_held_message("msg_01a", true).await.unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let reached = || {
        n.st.events(&sid, 0, 1000).unwrap().iter().any(|e| {
            matches!(&e.kind, Some(aide_proto::aide::session::v1::__buffa::oneof::session_event::Kind::MessageReceived(r)) if r.message_id == "msg_01a")
        })
    };
    while !reached() {
        assert!(std::time::Instant::now() < deadline, "the released message did not reach the session");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(n.held_messages().messages.is_empty(), "still held once released");
    // The post office learns it, and that it is handled once its turn ends.
    let acked = || n.chains.acked.lock().unwrap().clone();
    assert_eq!(acked()[0], ("msg_01a".to_string(), "handed"));
    let e = n.release_held_message("msg_01a", true).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::NotFound);
    // A sender whose grant is gone: discarded.
    n.hold(&letter("msg_01x", "c_gone", "x", 3), "c_gone", "Gone", "long_chain", "hop 3", false).unwrap();
    let e = n.release_held_message("msg_01x", true).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::FailedPrecondition);
    assert_eq!(crate::text(&e), "its sender's grant no longer covers this machine: discarded");
    assert!(!acked().iter().any(|(id, _)| id == "msg_01x"), "it did not come from the post office");

    // Discarded: gone.
    n.hold(&letter("msg_01g", "c_old", "say discarded", 3), "c_old", "Old", "long_chain", "hop 3", false).unwrap();
    n.release_held_message("msg_01g", false).await.unwrap();
    assert!(n.held_messages().messages.is_empty());

    // A day later, unreleased: expired.
    n.hold(&letter("msg_01h", "c_old", "say late", 3), "c_old", "Old", "long_chain", "hop 3", false).unwrap();
    n.expire_held(SystemTime::now() + HELD_FOR - Duration::from_secs(60));
    assert_eq!(n.held_messages().messages.len(), 1, "expired early");
    n.expire_held(SystemTime::now() + HELD_FOR + Duration::from_secs(60));
    let left = {
        let _g = n.m3_7.held_mu.lock().unwrap();
        n.held_list().len()
    };
    assert_eq!(left, 0, "not expired a day later");
}

#[test]
fn held_queue_is_gos_json() {
    // As Go's json.Marshal writes a []*heldMessage.
    let h = HeldEntry {
        message: vec![10, 1, b'x'],
        client_id: "c_a".into(),
        name: "A&B".into(),
        reason: "new_agent".into(),
        detail: "d".into(),
        held_at: GoTime(Some(SystemTime::UNIX_EPOCH + Duration::new(1_700_000_000, 5))),
        post_office: true,
    };
    let j = String::from_utf8(go_marshal(&vec![h.clone()])).unwrap();
    assert_eq!(
        j,
        r#"[{"message":"CgF4","client_id":"c_a","name":"A\u0026B","reason":"new_agent","detail":"d","held_at":"2023-11-14T22:13:20.000000005Z","post_office":true}]"#
    );
    let back: Vec<HeldEntry> = serde_json::from_str(&j).unwrap();
    assert_eq!(back, vec![h]);
    assert_eq!(new_agent_days(), 7);
}
