//! pkg/relay/issue239_test.go: the concurrency audit of 2026-12-03 (工单
//! #239), the relay's part. Not ported: TestLL04ConcurrentGrantResigns
//! (RenameGrant and SetGrantReplaces are the MCP gateway's, which this relay
//! does not run) and TestL02ConcurrentGuessesLock's IssueGrant (the same).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

use aide_identity::pb::__buffa::oneof::credentials::Subject as CredSubject;
use aide_identity::pb::*;
use aide_identity::{Signer, SoftwareKey, SubjectKind, key_id, sign};
use aide_proto::aide::relay::v1::__buffa::oneof::machine_update::Update as Kind;
use aide_proto::aide::relay::v1::{
    BindPersonaSessionRequest, Boundary, DeletePersonaRequest, JoinKind, PublishBoundaryPolicyRequest,
    RegisterPushRequest, RemoveDeviceRequest, ReportStatusRequest, Role, SavePersonaRequest, SealedMessage,
    SendSealedRequest, SetLoginRequest,
};
use buffa::{Message as _, MessageField};
use buffa_types::google::protobuf::Timestamp;
use connectrpc::ErrorCode;
use tokio::runtime::Handle;
use tokio::time::timeout;

use super::*;
use crate::frame::read_frame;
use crate::server::Config;
use crate::store::Store;
use crate::store_messages::{MESSAGE_RETENTION_NS, Message};

fn now_ts<B>() -> MessageField<Timestamp, B>
where
    MessageField<Timestamp, B>: From<Timestamp>,
{
    crate::fanout::timestamp(SystemTime::now())
}

/// `TestL01RevokedWhileAdmitted`: a device or a machine revoked while it is
/// being admitted (once admit checked it, before it is registered) is not
/// left connected, and a removed machine's cert is not written back.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn l01_revoked_while_admitted() {
    for kind in [JoinKind::JOIN_KIND_DEVICE, JoinKind::JOIN_KIND_MACHINE] {
        let ts = TestServer::new().await;
        let (key, j) = joiner(kind);
        let machine_id = aide_identity::machine_id(&j.public_key);
        let res = ts.log_in(j).await.unwrap();
        let (role, rev) = if kind == JoinKind::JOIN_KIND_MACHINE {
            (Role::ROLE_MACHINE, RevocationList { revoked_machine_ids: vec![machine_id.clone()], ..Default::default() })
        } else {
            (
                Role::ROLE_OWNER,
                RevocationList { revoked_device_keys: vec![key_id(&key.public())], ..Default::default() },
            )
        };
        let failed = Arc::new(std::sync::Mutex::new(None));
        let (s, t, f) = (ts.s.clone(), ts.t.clone(), failed.clone());
        *ts.s.admit_hook.lock().unwrap() = Some(Box::pin(async move {
            *f.lock().unwrap() = s.apply_revocations(&t, &rev).err();
        }));
        let addr = serve(&ts.s).await;
        if let Ok(sess) = dial(&addr, role, &key, credentials(&res, kind)).await {
            let closed = timeout(Duration::from_secs(5), sess.closed()).await;
            sess.close();
            assert!(closed.is_ok(), "{kind:?}: revoked while it was admitted, it stays connected");
        }
        assert_eq!(*failed.lock().unwrap(), None, "{kind:?}");
        assert!(
            ts.s.store.machine_cert(&machine_id).unwrap().is_none(),
            "{kind:?}: the removed machine's cert is kept"
        );
    }
}

/// `TestL01RemovedFromChainWhileAdmitted`: an owner device whose root key
/// leaves the root chain while it is being admitted is not left connected.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn l01_removed_from_chain_while_admitted() {
    let ts = TestServer::new().await;
    // A device from before accounts: its own root key in the root cert.
    let server_key = ts.s.store.server_key().unwrap().unwrap();
    let (root_key, dev_key) = (SoftwareKey::generate(), SoftwareKey::generate());
    let cur = ts.t.trust.root().unwrap();
    let mut keys = cur.root_keys.clone();
    keys.push(RootKey {
        public_key: spki(&root_key),
        label: "old phone".into(),
        platform: "ios".into(),
        ..Default::default()
    });
    let next = RootCert {
        owner_id: ts.t.owner_id.clone(),
        version: cur.version + 1,
        issued_at: now_ts(),
        root_keys: keys,
        ..Default::default()
    };
    let mut chain = ts.t.trust.root_chain().unwrap();
    chain.certs.push(sign(&next, &server_key).unwrap());
    ts.s.accept_root_chain(&ts.t, &chain).unwrap();
    let dc = OwnerDeviceCert {
        owner_id: ts.t.owner_id.clone(),
        device_public_key: spki(&dev_key),
        label: "old phone".into(),
        issued_at: now_ts(),
        ..Default::default()
    };
    let creds = Credentials {
        root_chain: MessageField::some(chain),
        subject: Some(CredSubject::DeviceCert(Box::new(sign(&dc, &root_key).unwrap()))),
        ..Default::default()
    };
    let failed = Arc::new(std::sync::Mutex::new(None));
    let (s, call, f, gone) = (ts.s.clone(), ts.device_call(), failed.clone(), key_id(&root_key.public()));
    *ts.s.admit_hook.lock().unwrap() = Some(Box::pin(async move {
        let req = RemoveDeviceRequest { key_id: gone, ..Default::default() };
        *f.lock().unwrap() = crate::account::remove_device(&s, &call, req).await.err().map(|e| e.to_string());
    }));
    let addr = serve(&ts.s).await;
    if let Ok(sess) = dial(&addr, Role::ROLE_OWNER, &dev_key, creds).await {
        let closed = timeout(Duration::from_secs(5), sess.closed()).await;
        sess.close();
        assert!(closed.is_ok(), "removed from the root chain while it was admitted, it stays connected");
    }
    assert_eq!(*failed.lock().unwrap(), None);
}

/// `TestL04CloseDuringAdmission`: Close does not wait on a connection that
/// is still being admitted: one that has not sent its Hello yet, or one
/// admitted after Close went over the peers.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn l04_close_during_admission() {
    // before hello
    {
        let ts = TestServer::new().await;
        let addr = serve(&ts.s).await;
        let mut conn = connect(&addr).await;
        let _: Challenge = read_frame(&mut conn).await.unwrap();
        assert!(
            timeout(Duration::from_secs(5), ts.s.close()).await.is_ok(),
            "Close waits on a connection that has not sent its Hello"
        );
    }
    // admitted while closing
    {
        let ts = TestServer::new().await;
        let (key, j) = joiner(JoinKind::JOIN_KIND_DEVICE);
        let res = ts.log_in(j).await.unwrap();
        let (closed_tx, closed_rx) = tokio::sync::oneshot::channel();
        let s = ts.s.clone();
        *ts.s.admit_hook.lock().unwrap() = Some(Box::pin(async move {
            // Close goes over the peers before this one is registered.
            let s2 = s.clone();
            tokio::spawn(async move {
                s2.close().await;
                let _ = closed_tx.send(());
            });
            while !s.stopping() {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }));
        let addr = serve(&ts.s).await;
        let creds = credentials(&res, JoinKind::JOIN_KIND_DEVICE);
        let dialed = tokio::spawn(async move { dial(&addr, Role::ROLE_OWNER, &key, creds).await });
        let closed = timeout(Duration::from_secs(5), closed_rx).await;
        if let Ok(Ok(sess)) = dialed.await {
            sess.close();
        }
        assert!(closed.is_ok(), "Close waits on a connection admitted while it closed");
    }
}

/// `TestL02ConcurrentGuessesLock`: guesses in flight together are not all
/// compared: the lock after `LOCK_AFTER` wrong passwords holds for those
/// that were waiting, for LogIn and the same in SetLogin.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn l02_concurrent_guesses_lock() {
    const GUESSES: usize = 18;
    for name in ["LogIn", "SetLogin"] {
        let ts = TestServer::new().await;
        // All are in flight before the first is compared.
        let held = ts.s.setup_mu.lock().await;
        let mut guesses = Vec::new();
        for i in 0..GUESSES {
            let s = ts.s.clone();
            let call = if name == "LogIn" { Call::public(&format!("guess {i}")) } else { ts.device_call() };
            guesses.push(tokio::spawn(async move {
                if name == "LogIn" {
                    let (_, j) = joiner(JoinKind::JOIN_KIND_AGENT);
                    let req = aide_proto::aide::relay::v1::LogInRequest {
                        account: "me".into(),
                        password: "a guess".into(),
                        joiner: MessageField::some(j),
                        ..Default::default()
                    };
                    crate::account::log_in(&s, &call, req).await.map(drop)
                } else {
                    let req = SetLoginRequest {
                        current_password: "a guess".into(),
                        new_password: "a new password".into(),
                        ..Default::default()
                    };
                    crate::account::set_login(&s, &call, req).await.map(drop)
                }
            }));
        }
        tokio::time::sleep(ASIDE).await; // each waits for setup_mu
        drop(held);
        let mut compared = 0;
        for g in guesses {
            match g.await.unwrap() {
                Err(e) if e.code == ErrorCode::PermissionDenied => compared += 1,
                Err(e) if e.code == ErrorCode::ResourceExhausted => {}
                r => panic!("{name}: a guess: {:?}", r.err()),
            }
        }
        assert!(
            compared <= crate::account::LOCK_AFTER,
            "{name}: {compared} of {GUESSES} guesses were compared, not {}",
            crate::account::LOCK_AFTER
        );
    }
}

/// `TestL03PasswordCommandRevocationsKept`: what aide-relay password writes
/// to relay.db while the server runs (another process, another Server on the
/// same data) is not written over by the server's next revocation: the
/// devices it signed out stay signed out.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn l03_password_command_revocations_kept() {
    let ts = TestServer::new().await;
    let (dev_key, dj) = joiner(JoinKind::JOIN_KIND_DEVICE);
    ts.log_in(dj).await.unwrap();
    let cli = Server::open(Config { data_dir: ts.dir.path().to_path_buf(), ..Default::default() }).unwrap();
    let n = cli.set_password("me", "a new password").await.unwrap();
    cli.close().await;
    assert!(n > 0, "SetPassword signed out {n}");
    // The running server revokes something else (a machine leaves, say).
    let rev = RevocationList { revoked_machine_ids: vec!["m_gone".into()], ..Default::default() };
    ts.s.apply_revocations(&ts.t, &rev).unwrap();
    let rev = ts.s.store.revocations().unwrap();
    assert!(
        rev.revoked_device_keys.contains(&key_id(&dev_key.public())),
        "the device the password command signed out is admitted again: {:?}",
        rev.revoked_device_keys
    );
    let dev = subject(SubjectKind::OwnerDevice, &ts.t.owner_id, dev_key.public());
    assert!(
        ts.s.check_not_revoked(&ts.t, &dev).is_err(),
        "the running server admits the device the password command signed out"
    );
}

/// A machine logged in with its label "laptop": its id.
async fn laptop(ts: &TestServer) -> String {
    let (_, mut mj) = joiner(JoinKind::JOIN_KIND_MACHINE);
    mj.label = "laptop".into();
    let id = aide_identity::machine_id(&mj.public_key);
    let res = ts.log_in(mj).await.unwrap();
    assert_eq!(res.machine_name, "laptop");
    id
}

/// Another computer logging in as "laptop" is named so.
async fn laptop_again(ts: &TestServer) {
    let (_, mut again) = joiner(JoinKind::JOIN_KIND_MACHINE);
    again.label = "laptop".into();
    let res = ts.log_in(again).await.unwrap();
    assert_eq!(res.machine_name, "laptop", "logged in again, it is named otherwise");
}

/// `TestL05RemovedMachineNameFree`: a removed machine's name is free again:
/// the same computer, erased and logged in again under a new key, keeps its
/// name.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn l05_removed_machine_name_free() {
    let ts = TestServer::new().await;
    let id = laptop(&ts).await;
    let report = ReportStatusRequest { name: "laptop".into(), version: "1".into(), ..Default::default() };
    crate::services::machine_report_status(&ts.s, &ts.machine_call(&id), report).await.unwrap();
    let rev = RevocationList { revoked_machine_ids: vec![id], ..Default::default() };
    ts.s.apply_revocations(&ts.t, &rev).unwrap();
    laptop_again(&ts).await;
}

/// `TestL05ReportAfterRemovalNameFree`: a status report a removed machine
/// had on its way, taken after the removal and before its connection is
/// closed, does not take its name back.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn l05_report_after_removal_name_free() {
    let ts = TestServer::new().await;
    let id = laptop(&ts).await;
    let rev = RevocationList { revoked_machine_ids: vec![id.clone()], ..Default::default() };
    ts.s.apply_revocations(&ts.t, &rev).unwrap();
    let report = ReportStatusRequest { name: "laptop".into(), version: "1".into(), ..Default::default() };
    let _ = crate::services::machine_report_status(&ts.s, &ts.machine_call(&id), report).await;
    laptop_again(&ts).await;
}

/// `TestL06GrantsNotPutOutOfOrder`: a machine's stream is left with the
/// newest of its grants, not an older list built before a grant was
/// published and put after the newer one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn l06_grants_not_put_out_of_order() {
    let ts = TestServer::new().await;
    let q = watch_machine(&ts.t, "m_1");
    let key = ts.s.store.server_key().unwrap().unwrap();
    let ck = SoftwareKey::generate();
    let g = crate::account::default_grant(&ts.t.owner_id, &spki(&ck), "agent", SystemTime::now());
    let sg = sign(&g, &key).unwrap();
    // Once the first lists the grants, another is published, and pushed.
    let (s, t) = (ts.s.clone(), ts.t.clone());
    let published = mid_aside(&ts.s, "grants", move || {
        s.store.put_grant(&g, &sg).unwrap();
        s.push_grants(&t);
    });
    ts.s.push_grants(&ts.t);
    published.wait().await;
    let mut last = q.take().into_iter().filter_map(|u| match u.update {
        Some(Kind::Grants(g)) => Some(g.grants.len()),
        _ => None,
    });
    assert_eq!(last.next_back(), Some(1), "the machine is left without the grant published");
}

/// `TestLL01PushTargetsNotPutOutOfOrder`: as L-06, for the push targets: a
/// machine is not left without a device that registered for notifications
/// meanwhile.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ll01_push_targets_not_put_out_of_order() {
    let ts = TestServer::new().await;
    let q = watch_machine(&ts.t, "m_1");
    let (dev_key, dj) = joiner(JoinKind::JOIN_KIND_DEVICE);
    let dev = ts.log_in(dj.clone()).await.unwrap();
    let reg = PushRegistration {
        owner_id: ts.t.owner_id.clone(),
        device_public_key: dj.public_key.clone(),
        token: "apns-token".into(),
        environment: "production".into(),
        notice_public_key: vec![0; 32],
        ..Default::default()
    };
    let req =
        RegisterPushRequest { registration: MessageField::some(sign(&reg, &dev_key).unwrap()), ..Default::default() };
    // Once the first lists the push targets, a device registers.
    let (s, call, rt) = (ts.s.clone(), ts.owner_call(&dev_key, Some(credential(&dev))), Handle::current());
    let registered = mid_aside(&ts.s, "push_targets", move || {
        rt.block_on(crate::push::register_push(&s, &call, req)).unwrap();
    });
    ts.s.broadcast_push_targets(&ts.t);
    registered.wait().await;
    let mut last = q.take().into_iter().filter_map(|u| match u.update {
        Some(Kind::PushTargets(p)) => Some(p.targets.len()),
        _ => None,
    });
    assert_eq!(last.next_back(), Some(1), "the machine is left without the device that registered");
}

/// `TestLL02LogInDuringNewPassword`: a login whose password was checked
/// before a new password was set, and kept after, is signed out by it too
/// (an agent's, here; a device's the same).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ll02_log_in_during_new_password() {
    let ts = TestServer::new().await;
    // Once the agent's grant is kept, before its login is: a new password.
    let (s, call, rt) = (ts.s.clone(), ts.device_call(), Handle::current());
    let changed = mid_aside(&ts.s, "put_grant", move || {
        let req = SetLoginRequest {
            current_password: "correct horse".into(),
            new_password: "a new password".into(),
            ..Default::default()
        };
        rt.block_on(crate::account::set_login(&s, &call, req)).unwrap();
    });
    let (_, aj) = joiner(JoinKind::JOIN_KIND_AGENT);
    let res = ts.log_in(aj).await.unwrap();
    changed.wait().await;
    let g: Grant = aide_identity::unverified(&credential(&res)).unwrap();
    assert!(
        ts.s.store.revocations().unwrap().revoked_grant_ids.contains(&g.grant_id),
        "an agent logged in with the old password is not signed out by the new one"
    );
}

/// `TestLL03SignOutFailureKeepsLogins`: a new password whose signing out
/// fails leaves the logins it would have signed out listed, so that they can
/// be signed out still.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ll03_sign_out_failure_keeps_logins() {
    let ts = TestServer::new().await;
    let (dev_key, dj) = joiner(JoinKind::JOIN_KIND_DEVICE);
    ts.log_in(dj).await.unwrap();
    ts.s.store.hooks.lock().unwrap().failing = Some("grants");
    let req = SetLoginRequest {
        current_password: "correct horse".into(),
        new_password: "a new password".into(),
        ..Default::default()
    };
    let r = crate::account::set_login(&ts.s, &ts.device_call(), req).await;
    assert!(r.is_err(), "signing out did not fail");
    ts.s.store.hooks.lock().unwrap().failing = None;
    let devices = crate::account::devices(&ts.s, &ts.t).unwrap();
    if devices.devices.iter().any(|d| d.key_id == key_id(&dev_key.public())) {
        return;
    }
    let dev = subject(SubjectKind::OwnerDevice, &ts.t.owner_id, dev_key.public());
    assert!(ts.s.check_not_revoked(&ts.t, &dev).is_err(), "the device is neither signed out nor listed any more");
}

/// `TestLL05PersonaDeletedWhileBound`: a contact deleted while a session is
/// bound to it stays deleted.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ll05_persona_deleted_while_bound() {
    let ts = TestServer::new().await;
    let (dev_key, dj) = joiner(JoinKind::JOIN_KIND_DEVICE);
    let dev = ts.log_in(dj).await.unwrap();
    let call = ts.owner_call(&dev_key, Some(credential(&dev)));
    let p = Persona {
        name: "Ann".into(),
        machine_id: "m_1".into(),
        project_id: "p_1".into(),
        agent: "claude".into(),
        ..Default::default()
    };
    let saved = crate::personas::save_persona(
        &ts.s,
        &call,
        SavePersonaRequest { persona: MessageField::some(p), ..Default::default() },
    )
    .await
    .unwrap();
    let id = saved.persona.as_option().unwrap().persona_id.clone();
    // Once the binding read the contact: it is deleted.
    let (s, c2, rt, gone) =
        (ts.s.clone(), ts.owner_call(&dev_key, Some(credential(&dev))), Handle::current(), id.clone());
    let deleted = mid_aside(&ts.s, "persona", move || {
        let req = DeletePersonaRequest { persona_id: gone, ..Default::default() };
        rt.block_on(crate::personas::delete_persona(&s, &c2, req)).unwrap();
    });
    let req = BindPersonaSessionRequest { persona_id: id.clone(), session_id: "s_1".into(), ..Default::default() };
    let _ = crate::personas::bind_persona_session(&ts.s, &call, req).await;
    deleted.wait().await;
    assert!(ts.s.store.persona(&id).unwrap().is_none(), "the deleted contact is back");
}

/// `TestLL06OlderBoundaryNotKept`: an older information boundary published
/// at the same time as a newer one does not replace it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ll06_older_boundary_not_kept() {
    let ts = TestServer::new().await;
    let (dev_key, dj) = joiner(JoinKind::JOIN_KIND_DEVICE);
    let dev = ts.log_in(dj).await.unwrap();
    let call = ts.owner_call(&dev_key, Some(credential(&dev)));
    let boundary = |at: SystemTime| {
        let pol = BoundaryPolicy {
            owner_id: ts.t.owner_id.clone(),
            issued_at: crate::fanout::timestamp(at),
            ..Default::default()
        };
        let b = Boundary {
            policy: MessageField::some(sign(&pol, &dev_key).unwrap()),
            device_cert: MessageField::some(credential(&dev)),
            ..Default::default()
        };
        PublishBoundaryPolicyRequest { boundary: MessageField::some(b), ..Default::default() }
    };
    let now = SystemTime::now();
    let (older, newer) = (boundary(now - Duration::from_secs(3600)), boundary(now));
    let want = newer.boundary.as_option().unwrap().policy.as_option().unwrap().encode_to_vec();
    // Once the older one's publishing read what is kept: the newer one is
    // published.
    let (s, c2, rt) = (ts.s.clone(), ts.owner_call(&dev_key, Some(credential(&dev))), Handle::current());
    let published = mid_aside(&ts.s, "boundary", move || {
        rt.block_on(crate::messages::publish_boundary_policy(&s, &c2, newer)).unwrap();
    });
    let _ = crate::messages::publish_boundary_policy(&ts.s, &call, older).await;
    published.wait().await;
    let kept = ts.s.store.boundary().unwrap().unwrap();
    assert!(kept.card.encode_to_vec() == want, "the older information boundary replaced the newer one");
}

/// `send` of a 64-byte message to inbox from the machine `from`.
async fn send_to(ts: &TestServer, inbox: &str, from: &str, id: char) -> Result<(), connectrpc::ConnectError> {
    let m = SealedMessage {
        message_id: format!("msg_{}", id.to_string().repeat(26)),
        inbox: inbox.into(),
        sealed: vec![0; 64],
        ..Default::default()
    };
    let req = SendSealedRequest { message: MessageField::some(m), ..Default::default() };
    crate::messages::send(&ts.s, &ts.machine_call(from), req).await.map(drop)
}

/// `TestLL07InboxQuotaHeldAtOnce`: messages sent to an inbox at the same
/// time do not take it past its quota: each is checked against what the
/// others put.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ll07_inbox_quota_held_at_once() {
    let ts = Arc::new(TestServer::new().await);
    let (_, mj) = joiner(JoinKind::JOIN_KIND_MACHINE);
    let inbox = aide_identity::machine_id(&mj.public_key);
    ts.log_in(mj).await.unwrap();
    // Nearly full: room for one more small message.
    let now = crate::messages::now_ns();
    ts.s.store
        .put_message(&Message {
            id: format!("msg_{}", "0".repeat(26)),
            inbox: inbox.clone(),
            sealed: vec![0; crate::messages::MAX_INBOX_BYTES - 100],
            received_at: now,
            expires_at: now + MESSAGE_RETENTION_NS,
            sender: "c_other".into(),
            ..Default::default()
        })
        .unwrap();
    // Once the first send read what waits: another is sent.
    let (ts2, inbox2, rt) = (ts.clone(), inbox.clone(), Handle::current());
    let sent = mid_aside(&ts.s, "waiting_size", move || {
        let _ = rt.block_on(send_to(&ts2, &inbox2, "m_b", 'b'));
    });
    let _ = send_to(&ts, &inbox, "m_a", 'a').await;
    sent.wait().await;
    let size: usize = ts.s.store.waiting_messages(&inbox).unwrap().iter().map(|w| w.sealed.len()).sum();
    assert!(
        size <= crate::messages::MAX_INBOX_BYTES,
        "{size} bytes wait in an inbox that takes {}",
        crate::messages::MAX_INBOX_BYTES
    );
}

/// `TestLL07SendDoesNotReadWaitingBodies`: sending a message counts what
/// waits in the inbox by size, without reading every body waiting (up to
/// 16 MB) each time.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ll07_send_does_not_read_waiting_bodies() {
    let ts = TestServer::new().await;
    let (_, mj) = joiner(JoinKind::JOIN_KIND_MACHINE);
    let inbox = aide_identity::machine_id(&mj.public_key);
    ts.log_in(mj).await.unwrap();
    let read = Arc::new(AtomicBool::new(false));
    let r = read.clone();
    ts.s.store.hooks.lock().unwrap().mid =
        Some(("waiting_messages", Box::new(move || r.store(true, Ordering::SeqCst))));
    send_to(&ts, &inbox, "m_a", 'a').await.unwrap();
    assert!(!read.load(Ordering::SeqCst), "sending read the bodies waiting in the inbox");
}

/// `TestLL08LongerRootChainKept`: of two root chains accepted at once, the
/// longer is the one kept, as it is the one held.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ll08_longer_root_chain_kept() {
    let ts = TestServer::new().await;
    let server_key = ts.s.store.server_key().unwrap().unwrap();
    let root = ts.t.trust.root().unwrap();
    let other = SoftwareKey::generate();
    let next = |c: &RootChain, keys: Vec<RootKey>| {
        let rc = RootCert {
            owner_id: ts.t.owner_id.clone(),
            version: c.certs.len() as u64 + 1,
            issued_at: now_ts(),
            root_keys: keys,
            ..Default::default()
        };
        let mut c = c.clone();
        c.certs.push(sign(&rc, &server_key).unwrap());
        c
    };
    let mut keys = root.root_keys.clone();
    keys.push(RootKey {
        public_key: spki(&other),
        label: "phone".into(),
        platform: "ios".into(),
        ..Default::default()
    });
    let with_other = next(&ts.t.trust.root_chain().unwrap(), keys);
    let without = next(&with_other, root.root_keys.clone());
    // Once the shorter one is accepted, before it is kept: the longer one.
    let (s, t) = (ts.s.clone(), ts.t.clone());
    let longer = mid_aside(&ts.s, "set_root_chain", move || s.accept_root_chain(&t, &without).unwrap());
    ts.s.accept_root_chain(&ts.t, &with_other).unwrap();
    longer.wait().await;
    let kept = ts.s.store.root_chain(&ts.t.owner_id).unwrap().unwrap();
    let held = ts.t.trust.root_chain().unwrap();
    assert_eq!(
        kept.certs.len(),
        held.certs.len(),
        "a root chain of {} certs is kept, {} held",
        kept.certs.len(),
        held.certs.len()
    );
}

/// `TestLL10SetupCodeAtOnce`: two processes asking for the setup code at
/// once (aide-relay serve and aide-relay setup-code, on the same relay.db)
/// are given the same one, the one kept.
#[test]
fn ll10_setup_code_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("relay.db");
    let stores = [Store::open(&path).unwrap(), Store::open(&path).unwrap()];
    // A third writer holds the database while both read that there is no
    // code yet, and wait to write one.
    let other = Store::open(&path).unwrap();
    other.db.lock().unwrap().execute_batch("BEGIN IMMEDIATE").unwrap();
    let codes: Vec<String> = std::thread::scope(|sc| {
        let asked: Vec<_> = stores
            .iter()
            .map(|st| sc.spawn(move || st.setup_code_at(SystemTime::now(), Duration::from_secs(3600)).map(|(c, _)| c)))
            .collect();
        std::thread::sleep(ASIDE);
        other.db.lock().unwrap().execute_batch("ROLLBACK").unwrap();
        asked.into_iter().map(|h| h.join().unwrap().unwrap()).collect()
    });
    let (kept, _, _) = other.setup_code_kept().unwrap();
    assert!(codes.iter().all(|c| *c == kept), "given {codes:?}, kept {kept}");
}
