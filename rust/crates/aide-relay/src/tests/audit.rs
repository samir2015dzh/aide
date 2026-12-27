//! pkg/relay/audit_regression_test.go.

use std::time::{Duration, SystemTime};

use aide_identity::pb::*;
use aide_identity::{Signer, SoftwareKey, SubjectKind, key_id, sign};
use aide_proto::aide::relay::v1::PushTarget;
use buffa::MessageField;

use super::*;
use crate::store_messages::StoredCard;

/// `TestConcurrentApplyRevocationsNoLostUpdate`: revocations applied at
/// once are all kept.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_apply_revocations_no_lost_update() {
    let ts = TestServer::new().await;
    const N: usize = 12;
    std::thread::scope(|sc| {
        for i in 0..N {
            let ts = &ts;
            sc.spawn(move || {
                let r = RevocationList { revoked_grant_ids: vec![format!("g_{i}")], ..Default::default() };
                ts.s.apply_revocations(&ts.t, &r).unwrap();
            });
        }
    });
    let rev = ts.s.store.revocations().unwrap();
    for i in 0..N {
        let id = format!("g_{i}");
        assert!(
            rev.revoked_grant_ids.contains(&id),
            "lost concurrent revocation {id} (have {:?})",
            rev.revoked_grant_ids
        );
    }
}

/// `TestRevokedDevicePushTargetPruned`: a device signed out gets no more
/// notices.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn revoked_device_push_target_pruned() {
    let ts = TestServer::new().await;
    let reg = PushRegistration {
        owner_id: ts.t.owner_id.clone(),
        device_public_key: spki(&ts.device),
        token: "apns-token-1".into(),
        environment: "production".into(),
        notice_public_key: vec![0; 32],
        kinds: vec!["question".into()],
        ..Default::default()
    };
    let key = key_id(&ts.device.public());
    let pt = PushTarget {
        registration: MessageField::some(sign(&reg, &ts.device).unwrap()),
        device_cert: MessageField::some(credential(&ts.set)),
        ..Default::default()
    };
    ts.s.store.put_push_target(&key, &pt).unwrap();
    assert_eq!(crate::push::push_targets(&ts.s, &ts.t).len(), 1, "before revocation");
    let r = RevocationList { revoked_device_keys: vec![key], ..Default::default() };
    ts.s.apply_revocations(&ts.t, &r).unwrap();
    assert_eq!(crate::push::push_targets(&ts.s, &ts.t).len(), 0, "after revocation");
}

/// `TestEraseOwnerClearsBoundaryPolicy`: erasing the owner forgets its
/// information boundary.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn erase_owner_clears_boundary_policy() {
    let ts = TestServer::new().await;
    let pol = BoundaryPolicy {
        owner_id: ts.t.owner_id.clone(),
        issued_at: crate::fanout::timestamp(SystemTime::now()),
        ..Default::default()
    };
    let pol = sign(&pol, &ts.device).unwrap();
    ts.s.store.put_boundary(&StoredCard { card: pol, device_cert: Some(credential(&ts.set)) }).unwrap();
    assert!(ts.s.store.boundary().unwrap().is_some(), "stored boundary missing");
    let order =
        sign(&EraseOrder { owner_id: ts.t.owner_id.clone(), erase_id: "e1".into(), ..Default::default() }, &ts.device)
            .unwrap();
    let chain = ts.set.root_chain.as_option().cloned().unwrap();
    ts.s.store.erase_owner(&ts.t.owner_id, "e1", &order, &chain, SystemTime::now()).unwrap();
    assert!(ts.s.store.boundary().unwrap().is_none(), "boundary persisted after erase_owner");
}

/// `TestGrantExpiredCheck`.
#[test]
fn grant_expired_check() {
    let now = SystemTime::now();
    let agent = |expires: SystemTime| {
        let mut s = subject(SubjectKind::Client, "c_1", SoftwareKey::generate().public());
        s.grant = Some(Grant { expires_at: crate::fanout::timestamp(expires), ..Default::default() });
        s
    };
    let hour = Duration::from_secs(3600);
    assert!(!crate::server::grant_expired(&agent(now + hour), now), "live grant reported expired");
    assert!(crate::server::grant_expired(&agent(now - hour), now), "expired grant reported live");
}

/// `TestTruncateUTF8PreservesValidUTF8`.
#[test]
fn truncate_utf8_preserves_valid_utf8() {
    let s = "中".repeat(30); // 90 bytes
    let got = crate::account::truncate_utf8(&s, 64);
    assert_eq!(got.len(), 63, "truncate_utf8(90B Chinese, 64) = {got:?}");
}
