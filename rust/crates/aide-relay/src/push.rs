//! `push.go`: notifications for the owner's trusted devices while their app
//! is not running. A device registers where to reach it (a push service's
//! token) and a notice key, signed with its device key; the relay hands the
//! registrations to the owner's machines, which seal each notice to the
//! device's notice key; the relay forwards the ciphertext to the push
//! service. It learns the token and when something happened, not what.
//!
//! The relay keeps the registrations in its store (store_push.rs), so it
//! has no `memoryPush`; and it sends notifications only to a spool
//! directory (spool.rs), its one `Pusher`.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use aide_identity::pb::{PushRegistration, Signed};
use aide_identity::{PublicKey, key_id};
use aide_proto::aide::relay::v1::*;
use base64::Engine as _;
use buffa::MessageField;
use connectrpc::{ConnectError, ErrorCode};
use sha2::{Digest, Sha256};

use crate::log;
use crate::rpc::{Call, errf, unknown};
use crate::server::{Server, Tenant};
use crate::spool::{Spool, json_string};

/// `Push`: one notification for the push service.
pub(crate) struct Push {
    /// The push service: "" for APNs.
    pub service: String,
    pub token: String,
    /// "production" or "development".
    pub environment: String,
    /// The APNs JSON payload.
    pub payload: Vec<u8>,
    /// Urgent notices (a question, a request to connect, Her's messages,
    /// which the owner waits for) are sent at once; others may wait.
    pub urgent: bool,
    /// Groups one session's notifications.
    pub thread: String,
}

/// `verifyPushTarget`: a target checked against the owner's current trust:
/// its device cert verifies, and the registration is signed by that device's
/// key, for this owner. Returns the registration and its device key id; the
/// error is its text (a Connect error's is `code: message`, as Go's
/// `err.Error()`).
pub(crate) fn verify_push_target(t: &Tenant, pt: &PushTarget) -> Result<(PushRegistration, String), String> {
    let dc = pt.device_cert.as_option().cloned().unwrap_or_default();
    let (dc, _) = t.trust.verify_device_cert(&dc).map_err(|e| e.to_string())?;
    let reg = pt.registration.as_option().cloned().unwrap_or_default();
    let (reg, pub_key) =
        aide_identity::self_signed::<PushRegistration>(&reg, |r| &r.device_public_key).map_err(|e| e.to_string())?;
    if reg.device_public_key != dc.device_public_key || reg.owner_id != t.owner_id {
        return Err("invalid_argument: push registration is not for this device".into());
    }
    Ok((reg, key_id(&pub_key)))
}

/// `deviceRevoked`: whether the device of that key id was signed out.
pub(crate) fn device_revoked(t: &Tenant, key_id: &str) -> bool {
    t.live.lock().unwrap().revocations.revoked_device_keys.iter().any(|k| k == key_id)
}

/// `pushTargets`: the owner's registrations that still verify (a removed or
/// signed-out device's no longer do, and are forgotten).
pub(crate) fn push_targets(s: &Server, t: &Tenant) -> BTreeMap<String, PushTarget> {
    let Ok(mut all) = s.store.push_targets() else { return BTreeMap::new() };
    all.retain(|key, pt| {
        let keep = matches!(verify_push_target(t, pt), Ok((_, dk)) if !device_revoked(t, &dk));
        if !keep {
            let _ = s.store.delete_push_target(key);
        }
        keep
    });
    all
}

/// `pushTargets` as the machines are sent them (WatchUpdates,
/// `broadcastPushTargets`, under t's send_mu).
pub(crate) fn push_targets_message(s: &Server, t: &Tenant) -> PushTargets {
    PushTargets { targets: push_targets(s, t).into_values().collect(), ..Default::default() }
}

pub(crate) async fn register_push(
    s: &Arc<Server>,
    c: &Call,
    req: RegisterPushRequest,
) -> Result<RegisterPushResponse, ConnectError> {
    let p = c.peer();
    register(s, &p.t, p.device_cert.as_ref(), &p.subject.public_key, req)
}

/// `RegisterPush` for a device of t with that device cert and key.
fn register(
    s: &Server,
    t: &Tenant,
    device_cert: Option<&Signed>,
    device_key: &PublicKey,
    req: RegisterPushRequest,
) -> Result<RegisterPushResponse, ConnectError> {
    let Some(device_cert) = device_cert else {
        return Err(errf(ErrorCode::PermissionDenied, "only a trusted device registers for notifications"));
    };
    let pt = PushTarget {
        registration: req.registration,
        device_cert: MessageField::some(device_cert.clone()),
        ..Default::default()
    };
    let (reg, key) = verify_push_target(t, &pt).map_err(|e| errf(ErrorCode::InvalidArgument, e))?;
    if key != key_id(device_key) {
        return Err(errf(ErrorCode::PermissionDenied, "a device registers only itself"));
    }
    if device_revoked(t, &key) {
        return Err(errf(ErrorCode::PermissionDenied, "this device was signed out"));
    }
    let r = if reg.token.is_empty() {
        s.store.delete_push_target(&key)
    } else if reg.token.len() > 200
        || reg.notice_public_key.len() != 32
        || (reg.environment != "production" && reg.environment != "development")
        || reg.kinds.len() > 8
        || !reg.service.is_empty()
    {
        return Err(errf(ErrorCode::InvalidArgument, "bad push registration"));
    } else {
        s.store.put_push_target(&key, &pt)
    };
    r.map_err(unknown)?;
    s.broadcast_push_targets(t);
    Ok(RegisterPushResponse::default())
}

/// `noticesPerMinute`: notices a machine may send per minute; a runaway
/// session must not flood the owner's phone.
pub const NOTICES_PER_MINUTE: usize = 60;

pub(crate) async fn notify(s: &Arc<Server>, c: &Call, req: NotifyRequest) -> Result<NotifyResponse, ConnectError> {
    let p = c.peer();
    notify_from(s, &p.t, &p.subject.id, req)
}

/// `Notify` from the machine of that id.
fn notify_from(s: &Server, t: &Tenant, machine_id: &str, req: NotifyRequest) -> Result<NotifyResponse, ConnectError> {
    if !s.pushing() || req.notices.is_empty() {
        return Ok(NotifyResponse::default());
    }
    if req.notices.len() > 16 {
        return Err(errf(ErrorCode::InvalidArgument, "too many notices at once"));
    }
    if !s.notice_limit.allow(&format!("m:{machine_id}")) {
        return Err(errf(ErrorCode::ResourceExhausted, "too many notices"));
    }
    let targets = push_targets(s, t);
    for sn in &req.notices {
        let Some(pt) = targets.get(&sn.device_key_id) else { continue };
        if sn.sealed.is_empty() || sn.sealed.len() > 3000 || sn.thread.len() > 64 || sn.kind.len() > 32 {
            continue;
        }
        s.deliver(pt, &sn.sealed, &sn.kind, &sn.thread);
    }
    Ok(NotifyResponse::default())
}

/// `apnsPayload`: what the person sees before their phone opens it says
/// nothing ("Aide: something needs you"); the app's notification extension
/// replaces it with the content. As encoding/json writes the map Go builds.
fn apns_payload(sealed: &[u8], kind: &str, thread_id: &str, level: &str) -> Vec<u8> {
    let mut out = String::from("{\"aide\":{\"k\":");
    json_string(&mut out, kind);
    out.push_str(",\"n\":");
    json_string(&mut out, &base64::engine::general_purpose::STANDARD.encode(sealed));
    out.push_str(
        "},\"aps\":{\"alert\":{\"loc-key\":\"notice.body\",\"title-loc-key\":\"notice.title\"},\"interruption-level\":",
    );
    json_string(&mut out, level);
    out.push_str(",\"mutable-content\":1,\"sound\":\"default\",\"thread-id\":");
    json_string(&mut out, thread_id);
    out.push_str("}}");
    out.into_bytes()
}

/// `threadID`: an opaque, stable name for a thread (the push service sees it).
pub(crate) fn thread_id(thread: &str) -> String {
    if thread.is_empty() {
        return String::new();
    }
    let h = Sha256::digest(format!("aide-thread\x00{thread}").as_bytes());
    h[..8].iter().map(|b| format!("{b:02x}")).collect()
}

impl Server {
    /// `pushing`: whether this relay sends notifications at all.
    pub(crate) fn pushing(&self) -> bool {
        self.cfg.push_spool.is_some()
    }

    /// `deliver`: hands one sealed notice to the push service.
    fn deliver(&self, pt: &PushTarget, sealed: &[u8], kind: &str, thread: &str) {
        let reg: PushRegistration =
            aide_identity::unverified(&pt.registration.as_option().cloned().unwrap_or_default()).unwrap_or_default();
        let Some(dir) = &self.cfg.push_spool else { return };
        if !reg.service.is_empty() {
            return;
        }
        // A question also breaks through Focus as time-sensitive; Her says too
        // much for that.
        let time_sensitive = kind == "question";
        let urgent = time_sensitive || kind == "her";
        let level = if time_sensitive { "time-sensitive" } else { "active" };
        let tid = thread_id(thread);
        let push = Push {
            service: String::new(),
            token: reg.token,
            environment: reg.environment,
            payload: apns_payload(sealed, kind, &tid, level),
            urgent,
            thread: tid,
        };
        self.send(Spool { dir: dir.clone() }, push, reg.owner_id);
    }

    /// `send`: at most `push_sem`'s many at a time, off the request.
    fn send(&self, pusher: Spool, p: Push, owner_id: String) {
        let Ok(permit) = self.push_sem.clone().try_acquire_owned() else {
            self.refused("push", &owner_id, "push dropped: too many in-flight deliveries", vec![]);
            return;
        };
        tokio::spawn(async move {
            let _permit = permit;
            let service = p.service.clone();
            let r = tokio::time::timeout(Duration::from_secs(30), tokio::task::spawn_blocking(move || pusher.push(&p)))
                .await;
            let err = match r {
                Ok(Ok(Ok(()))) => return,
                Ok(Ok(Err(e))) => e.to_string(),
                Ok(Err(e)) => e.to_string(),
                Err(_) => "context deadline exceeded".to_string(),
            };
            log::warn("push failed", &[("owner", owner_id), ("service", service), ("err", err)]);
        });
    }
}

#[cfg(test)]
mod tests {
    use std::time::SystemTime;

    use aide_identity::pb::*;
    use aide_identity::*;
    use buffa_types::google::protobuf::Timestamp;

    use super::*;
    use crate::server::Config;

    struct Owner {
        root: SoftwareKey,
        id: String,
        chain: RootChain,
    }

    fn spki(k: &SoftwareKey) -> Vec<u8> {
        marshal_public_key(&k.public())
    }

    fn owner() -> Owner {
        let root = SoftwareKey::generate();
        let id = owner_id(&spki(&root));
        let rc = RootCert {
            owner_id: id.clone(),
            version: 1,
            root_keys: vec![RootKey { public_key: spki(&root), label: "first".into(), ..Default::default() }],
            issued_at: MessageField::some(Timestamp::from(SystemTime::now())),
            ..Default::default()
        };
        let chain = RootChain { certs: vec![sign(&rc, &root).unwrap()], ..Default::default() };
        Owner { root, id, chain }
    }

    fn device(o: &Owner) -> (SoftwareKey, Signed) {
        let k = SoftwareKey::generate();
        let dc = OwnerDeviceCert {
            owner_id: o.id.clone(),
            device_public_key: spki(&k),
            label: "phone".into(),
            issued_at: MessageField::some(Timestamp::from(SystemTime::now())),
            ..Default::default()
        };
        let s = sign(&dc, &o.root).unwrap();
        (k, s)
    }

    fn registration(o: &Owner, k: &SoftwareKey, token: &str) -> PushRegistration {
        PushRegistration {
            owner_id: o.id.clone(),
            device_public_key: spki(k),
            token: token.into(),
            environment: "production".into(),
            notice_public_key: vec![0; 32],
            kinds: vec!["question".into()],
            ..Default::default()
        }
    }

    fn req(r: &PushRegistration, k: &SoftwareKey) -> RegisterPushRequest {
        RegisterPushRequest { registration: MessageField::some(sign(r, k).unwrap()), ..Default::default() }
    }

    fn server(o: &Owner, spool: Option<std::path::PathBuf>) -> (tempfile::TempDir, Arc<Server>, Arc<Tenant>) {
        let dir = tempfile::tempdir().unwrap();
        {
            let st = crate::store::Store::open(&dir.path().join("relay.db")).unwrap();
            st.save_owner(&o.id, &o.chain).unwrap();
        }
        let s = Server::open(Config { data_dir: dir.path().to_path_buf(), push_spool: spool, ..Default::default() })
            .unwrap();
        let t = s.tenant_for(&o.id).unwrap();
        (dir, s, t)
    }

    fn code_msg(e: ConnectError) -> (ErrorCode, String) {
        (e.code, e.message.unwrap_or_default())
    }

    #[test]
    fn register_checks() {
        let o = owner();
        let (_dir, s, t) = server(&o, None);
        let (k, dc) = device(&o);
        let (k2, dc2) = device(&o);
        let pk = k.public();
        let good = registration(&o, &k, "apns-token-1");

        let e = register(&s, &t, None, &pk, req(&good, &k)).unwrap_err();
        assert_eq!(
            code_msg(e),
            (ErrorCode::PermissionDenied, "only a trusted device registers for notifications".into())
        );
        // Another device's registration, under this device's cert.
        let e = register(&s, &t, Some(&dc), &pk, req(&registration(&o, &k2, "x"), &k2)).unwrap_err();
        assert_eq!(
            code_msg(e),
            (ErrorCode::InvalidArgument, "invalid_argument: push registration is not for this device".into())
        );
        let e =
            register(&s, &t, Some(&dc), &pk, req(&PushRegistration { owner_id: "o_other".into(), ..good.clone() }, &k))
                .unwrap_err();
        assert_eq!(e.message.as_deref(), Some("invalid_argument: push registration is not for this device"));
        // Another device's cert and registration, on this device's connection.
        let e = register(&s, &t, Some(&dc2), &pk, req(&registration(&o, &k2, "x"), &k2)).unwrap_err();
        assert_eq!(code_msg(e), (ErrorCode::PermissionDenied, "a device registers only itself".into()));
        for bad in [
            PushRegistration { token: "x".repeat(201), ..good.clone() },
            PushRegistration { notice_public_key: vec![0; 31], ..good.clone() },
            PushRegistration { environment: "staging".into(), ..good.clone() },
            PushRegistration { kinds: vec!["k".into(); 9], ..good.clone() },
            PushRegistration { service: "mipush".into(), ..good.clone() },
        ] {
            let e = register(&s, &t, Some(&dc), &pk, req(&bad, &k)).unwrap_err();
            assert_eq!(code_msg(e), (ErrorCode::InvalidArgument, "bad push registration".into()));
        }
        assert!(s.store.push_targets().unwrap().is_empty());

        register(&s, &t, Some(&dc), &pk, req(&good, &k)).unwrap();
        let kid = key_id(&pk);
        let msg = push_targets_message(&s, &t);
        assert_eq!(msg.targets.len(), 1);
        assert_eq!(msg.targets[0].device_cert.as_option(), Some(&dc));
        assert!(s.store.push_targets().unwrap().contains_key(&kid));
        // An empty token forgets it.
        register(&s, &t, Some(&dc), &pk, req(&registration(&o, &k, ""), &k)).unwrap();
        assert!(s.store.push_targets().unwrap().is_empty());
    }

    /// `TestRevokedDevicePushTargetPruned`: a signed-out device's target is
    /// forgotten, and it can't register again.
    #[test]
    fn revoked_device_pruned() {
        let o = owner();
        let (_dir, s, t) = server(&o, None);
        let (k, dc) = device(&o);
        let pk = k.public();
        register(&s, &t, Some(&dc), &pk, req(&registration(&o, &k, "apns-token-1"), &k)).unwrap();
        assert_eq!(push_targets(&s, &t).len(), 1);
        let kid = key_id(&pk);
        s.apply_revocations(&t, &RevocationList { revoked_device_keys: vec![kid.clone()], ..Default::default() })
            .unwrap();
        assert_eq!(push_targets(&s, &t).len(), 0);
        assert!(s.store.push_targets().unwrap().is_empty(), "forgotten in the store too");
        let e = register(&s, &t, Some(&dc), &pk, req(&registration(&o, &k, "apns-token-1"), &k)).unwrap_err();
        assert_eq!(code_msg(e), (ErrorCode::PermissionDenied, "this device was signed out".into()));
        // A target that no longer verifies (another owner's) is forgotten too.
        let other = owner();
        let (ok, odc) = device(&other);
        let pt = PushTarget {
            registration: MessageField::some(sign(&registration(&other, &ok, "t"), &ok).unwrap()),
            device_cert: MessageField::some(odc),
            ..Default::default()
        };
        s.store.put_push_target("x", &pt).unwrap();
        assert!(push_targets(&s, &t).is_empty());
        assert!(s.store.push_targets().unwrap().is_empty());
    }

    #[test]
    fn thread_ids() {
        assert_eq!(thread_id(""), "");
        // sha256("aide-thread\x00s_1")[:8], as Go's threadID.
        let h = Sha256::digest(b"aide-thread\x00s_1");
        assert_eq!(thread_id("s_1"), h[..8].iter().map(|b| format!("{b:02x}")).collect::<String>());
        assert_eq!(thread_id("s_1").len(), 16);
    }

    #[test]
    fn payload() {
        let p = apns_payload(&[1, 2, 3], "q<&>", "abcd", "active");
        assert_eq!(
            String::from_utf8(p).unwrap(),
            r#"{"aide":{"k":"q\u003c\u0026\u003e","n":"AQID"},"aps":{"alert":{"loc-key":"notice.body","title-loc-key":"notice.title"},"interruption-level":"active","mutable-content":1,"sound":"default","thread-id":"abcd"}}"#
        );
    }

    #[tokio::test]
    async fn notify_spools() {
        let o = owner();
        let spool = tempfile::tempdir().unwrap();
        let (_dir, s, t) = server(&o, Some(spool.path().join("out")));
        let (k, dc) = device(&o);
        let pk = k.public();
        register(&s, &t, Some(&dc), &pk, req(&registration(&o, &k, "tok"), &k)).unwrap();
        let kid = key_id(&pk);
        let notice = |id: &str, sealed: Vec<u8>, kind: &str, thread: &str| SealedNotice {
            device_key_id: id.into(),
            sealed,
            kind: kind.into(),
            thread: thread.into(),
            ..Default::default()
        };
        let e = notify_from(
            &s,
            &t,
            "m_1",
            NotifyRequest { notices: vec![notice(&kid, vec![1], "question", ""); 17], ..Default::default() },
        )
        .unwrap_err();
        assert_eq!(code_msg(e), (ErrorCode::InvalidArgument, "too many notices at once".into()));
        let notices = vec![
            notice(&kid, vec![1, 2, 3], "question", "s_1"),
            notice("nobody", vec![1], "question", ""),
            notice(&kid, vec![], "question", ""),
            notice(&kid, vec![0; 3001], "question", ""),
            notice(&kid, vec![1], "question", &"t".repeat(65)),
            notice(&kid, vec![1], &"k".repeat(33), ""),
            notice(&kid, vec![4], "turn_done", ""),
        ];
        notify_from(&s, &t, "m_1", NotifyRequest { notices, ..Default::default() }).unwrap();
        let out = spool.path().join("out");
        let files = loop {
            let mut f: Vec<_> = std::fs::read_dir(&out)
                .map(|d| d.map(|e| e.unwrap().path()).filter(|p| !p.to_string_lossy().ends_with(".tmp")).collect())
                .unwrap_or_default();
            if f.len() >= 2 {
                f.sort();
                break f;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        assert_eq!(files.len(), 2, "{files:?}");
        let mut got: Vec<String> = files.iter().map(|p| std::fs::read_to_string(p).unwrap()).collect();
        got.sort();
        let tid = thread_id("s_1");
        let want_q = format!(
            r#"{{"environment":"production","payload":{},"service":"","token":"tok","urgent":true}}"#,
            String::from_utf8(apns_payload(&[1, 2, 3], "question", &tid, "time-sensitive")).unwrap()
        );
        let want_t = format!(
            r#"{{"environment":"production","payload":{},"service":"","token":"tok","urgent":false}}"#,
            String::from_utf8(apns_payload(&[4], "turn_done", "", "active")).unwrap()
        );
        let mut want = vec![want_q, want_t];
        want.sort();
        assert_eq!(got, want);
        assert!(files.iter().any(|p| p.to_string_lossy().ends_with(&format!("-{tid}.json"))));
        assert!(files.iter().any(|p| p.to_string_lossy().ends_with("-.json")));

        // At most NOTICES_PER_MINUTE calls a minute (the first was one).
        let one = || NotifyRequest { notices: vec![notice("nobody", vec![1], "question", "")], ..Default::default() };
        for _ in 1..NOTICES_PER_MINUTE {
            notify_from(&s, &t, "m_1", one()).unwrap();
        }
        let e = notify_from(&s, &t, "m_1", one()).unwrap_err();
        assert_eq!(code_msg(e), (ErrorCode::ResourceExhausted, "too many notices".into()));
        notify_from(&s, &t, "m_2", one()).unwrap();
    }

    #[test]
    fn not_pushing() {
        let o = owner();
        let (_dir, s, t) = server(&o, None);
        // No spool: nothing is sent, nothing is checked.
        let n = SealedNotice { device_key_id: "x".into(), ..Default::default() };
        notify_from(&s, &t, "m_1", NotifyRequest { notices: vec![n; 17], ..Default::default() }).unwrap();
    }
}
