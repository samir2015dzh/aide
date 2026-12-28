//! machine_test's opening, names, owner, revocations and grants, and
//! keepstore_test, local_test's gone.

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use aide_identity::pb::{Grant, MachineCert, OwnerDeviceCert, RevocationList, RootCert, RootChain, RootKey, Signed};
use aide_identity::{Signer, SoftwareKey, marshal_public_key, sign};
use tokio_util::sync::CancellationToken;

use super::*;
use crate::checks::timestamp;
use crate::link::Tunnel;
use crate::sessions::Principal;
use crate::text;

/// An owner of test machines: its root key and chain.
pub(crate) struct TestOwner {
    pub(crate) root: SoftwareKey,
    pub(crate) owner_id: String,
    pub(crate) chain: RootChain,
}

pub(crate) fn spki(k: &SoftwareKey) -> Vec<u8> {
    marshal_public_key(&k.public())
}

impl TestOwner {
    pub(crate) fn new() -> TestOwner {
        let root = SoftwareKey::generate();
        let owner_id = aide_identity::owner_id(&spki(&root));
        let rc = RootCert {
            owner_id: owner_id.clone(),
            version: 1,
            issued_at: MessageField::some(timestamp(SystemTime::now())),
            root_keys: vec![RootKey { public_key: spki(&root), label: "first".into(), ..Default::default() }],
            ..Default::default()
        };
        let chain = RootChain { certs: vec![sign(&rc, &root).unwrap()], ..Default::default() };
        TestOwner { root, owner_id, chain }
    }

    pub(crate) fn machine_cert(&self, n: &Machine) -> Signed {
        let mc = MachineCert {
            owner_id: self.owner_id.clone(),
            machine_id: n.machine_id().into(),
            machine_public_key: n.public_key_spki(),
            issued_at: MessageField::some(timestamp(SystemTime::now())),
            ..Default::default()
        };
        sign(&mc, &self.root).unwrap()
    }

    pub(crate) fn grant(&self, client: &SoftwareKey, id: &str, version: u64, machines: &[&str], exec: bool) -> Signed {
        sign(&self.grant_of(client, id, version, machines, exec), &self.root).unwrap()
    }

    pub(crate) fn grant_of(
        &self,
        client: &SoftwareKey,
        id: &str,
        version: u64,
        machines: &[&str],
        exec: bool,
    ) -> Grant {
        let now = SystemTime::now();
        Grant {
            owner_id: self.owner_id.clone(),
            grant_id: id.into(),
            version,
            client_id: aide_identity::client_id(&spki(client)),
            client_public_key: spki(client),
            client_label: "bot".into(),
            machine_ids: machines.iter().map(|m| m.to_string()).collect(),
            not_before: MessageField::some(timestamp(now - Duration::from_secs(3600))),
            expires_at: MessageField::some(timestamp(now + Duration::from_secs(3600))),
            machine_exec: exec,
            ..Default::default()
        }
    }

    pub(crate) fn device_cert(&self, device: &SoftwareKey) -> Signed {
        let dc = OwnerDeviceCert {
            owner_id: self.owner_id.clone(),
            device_public_key: spki(device),
            label: "phone".into(),
            ..Default::default()
        };
        sign(&dc, &self.root).unwrap()
    }
}

pub(crate) fn quiet(dir: &Path) -> Config {
    Config { data_dir: dir.to_path_buf(), log: Some(Arc::new(|_, _, _| {})), ..Default::default() }
}

/// A machine opened in dir and paired with a new owner.
pub(crate) fn paired(dir: &Path) -> (Arc<Machine>, TestOwner) {
    let n = Machine::open(quiet(dir)).unwrap();
    let o = TestOwner::new();
    n.install(&o.owner_id, "http://127.0.0.1:1", &o.chain, &o.machine_cert(&n)).unwrap();
    (n, o)
}

fn tunnel(n: &Machine, p: Principal) -> CancellationToken {
    let close = CancellationToken::new();
    let mut c = n.mu.lock().unwrap();
    let id = c.tunnels.len() as u64 + 100;
    c.tunnels.insert(id, Tunnel { principal: p, close: close.clone() });
    close
}

fn agent(client_id: &str, g: Grant) -> Principal {
    Principal {
        kind: PrincipalKind::Client,
        client_id: client_id.into(),
        grant: Some(g),
        device_key: String::new(),
        signer_key: String::new(),
        literal: false,
    }
}

// The machine makes its key once and keeps it: its id is the key's, the
// same each time it opens; while it is open, its data folder is its own.
#[test]
fn open_keeps_its_key_and_folder() {
    let dir = tempfile::tempdir().unwrap();
    let n = Machine::open(quiet(dir.path())).unwrap();
    let id = n.machine_id().to_string();
    assert!(id.starts_with("m_"), "{id}");
    assert_eq!(id, aide_identity::machine_id(&n.public_key_spki()));
    assert!(key_path(dir.path()).exists());
    let again = Machine::open(quiet(dir.path())).err().expect("opened twice");
    assert!(text(&again).starts_with("another aided is already using"), "{}", text(&again));
    assert!(!n.paired() && n.owner_id().is_empty());
    n.close();
    let n = Machine::open(quiet(dir.path())).unwrap();
    assert_eq!(n.machine_id(), id);
    n.close();
}

// TestKeepStoreFromBeforeTheRename: a machine from before the rename keeps
// its database: it is renamed, with its write-ahead log, at the first
// start; a machine with a database of the new name keeps that one.
#[test]
fn keep_store_from_before_the_rename() {
    let dir = tempfile::tempdir().unwrap();
    let old = dir.path().join(format!("{}.db", legacy::DAEMON));
    let st = Store::open(&old).unwrap();
    st.set("kept", b"yes").unwrap();
    st.close();
    std::fs::write(format!("{}-wal", old.display()), b"").unwrap();
    keep_store(dir.path()).unwrap();
    assert!(!old.exists(), "the old database left");
    assert!(!PathBuf::from(format!("{}-wal", old.display())).exists(), "its log left");
    let st = Store::open(&dir.path().join(STORE_NAME)).unwrap();
    assert_eq!(st.get("kept").unwrap().as_deref(), Some(&b"yes"[..]));
    st.close();
    // Both there: the new one is kept, the old one left alone.
    std::fs::write(&old, b"old").unwrap();
    keep_store(dir.path()).unwrap();
    assert_eq!(std::fs::read(&old).unwrap(), b"old");
}

#[test]
fn names() {
    for (s, want) in [
        ("HomeBook.local", "homebook"),
        ("  My Mac!  ", "my-mac"),
        ("机器", "machine"),
        ("--a--", "a"),
        (&"x".repeat(70), &"x".repeat(63)),
    ] {
        assert_eq!(sanitize_name(s), want, "sanitize_name({s:?})");
    }
    assert_eq!(clean_name("机器"), "");

    // A rename closes the agents' connections made under the old name, not
    // the owner's; the same name closes none. The name stays (as the
    // owner's machine's: one of no owner reads only that it has none).
    let dir = tempfile::tempdir().unwrap();
    let (n, _) = paired(dir.path());
    n.set_name("first").unwrap();
    let a = tunnel(&n, agent("c_1", Grant::default()));
    let o = tunnel(&n, Principal::owner());
    n.set_name("first").unwrap();
    assert!(!a.is_cancelled());
    n.set_name("Second One").unwrap();
    assert!(a.is_cancelled() && !o.is_cancelled());
    assert_eq!(n.name(), "second-one");
    n.close();
    let n = Machine::open(quiet(dir.path())).unwrap();
    assert_eq!(n.name(), "second-one");
    assert_eq!(n.credentials().machine_name, "second-one");
    n.close();
}

// Logging in installs the owner's chain and the machine's cert, which
// opening it again reads back; a cert for another key is refused.
#[test]
fn install_and_load_state() {
    let dir = tempfile::tempdir().unwrap();
    let (n, o) = paired(dir.path());
    assert!(n.paired());
    assert_eq!((n.owner_id(), n.relay_url()), (o.owner_id.clone(), "http://127.0.0.1:1".to_string()));
    let other = Machine::open(quiet(tempfile::tempdir().unwrap().path())).unwrap();
    let e = n.install(&o.owner_id, "http://x", &o.chain, &o.machine_cert(&other)).unwrap_err();
    assert_eq!(text(&e), "received a certificate for a different key");
    let e = n.install("o_other", "http://x", &o.chain, &o.machine_cert(&n)).unwrap_err();
    assert!(text(&e).starts_with("owner root chain: "), "{}", text(&e));
    n.close();
    let n = Machine::open(quiet(dir.path())).unwrap();
    assert!(n.paired());
    assert_eq!(n.owner_id(), o.owner_id);
    n.unpair().unwrap();
    assert!(!n.paired() && n.owner_id().is_empty());
    n.close();
    let n = Machine::open(quiet(dir.path())).unwrap();
    assert!(!n.paired());
    n.close();
}

// A machine whose chain went missing does not open.
#[test]
fn stored_root_chain_missing() {
    let dir = tempfile::tempdir().unwrap();
    let (n, _) = paired(dir.path());
    n.st.delete(K_ROOT_CHAIN).unwrap();
    n.close();
    let e = Machine::open(quiet(dir.path())).err().unwrap();
    assert_eq!(text(&e), "stored root chain missing: <nil>");
}

// Retiring replaces the key: the machine comes back under a new id, not
// paired, its old key kept.
#[test]
fn retire_replaces_the_key() {
    let dir = tempfile::tempdir().unwrap();
    let (n, _) = paired(dir.path());
    let old = n.machine_id().to_string();
    n.close();
    retire(quiet(dir.path())).unwrap();
    assert!(dir.path().join("keys").join("retired").join(format!("{old}.key")).exists());
    let n = Machine::open(quiet(dir.path())).unwrap();
    assert_ne!(n.machine_id(), old);
    assert!(!n.paired());
    n.close();
}

// Revocations only add up: a revoked grant's and a signed-out device's
// connections close, the rest stay; the list is kept.
#[test]
fn revocations() {
    let dir = tempfile::tempdir().unwrap();
    let (n, o) = paired(dir.path());
    let mid = n.machine_id().to_string();
    let k = SoftwareKey::generate();
    let a1 = tunnel(&n, agent("c_1", o.grant_of(&k, "g_1", 1, &[&mid], false)));
    let a2 = tunnel(&n, agent("c_2", o.grant_of(&k, "g_2", 1, &[&mid], false)));
    let mut dev = Principal::owner();
    dev.device_key = "k_phone".into();
    let d = tunnel(&n, dev);
    let r = RevocationList {
        revoked_grant_ids: vec!["g_1".into()],
        min_grant_versions: [("g_3".to_string(), 2)].into_iter().collect(),
        ..Default::default()
    };
    n.apply_revocations(&r);
    assert!(a1.is_cancelled() && !a2.is_cancelled() && !d.is_cancelled());
    n.apply_revocations(&RevocationList { revoked_device_keys: vec!["k_phone".into()], ..Default::default() });
    assert!(d.is_cancelled() && !a2.is_cancelled());
    assert!(n.device_signed_out("k_phone") && !n.device_signed_out("k_other"));
    // Never taken back.
    n.apply_revocations(&RevocationList {
        min_grant_versions: [("g_3".to_string(), 1)].into_iter().collect(),
        ..Default::default()
    });
    n.close();
    let n = Machine::open(quiet(dir.path())).unwrap();
    let c = n.mu.lock().unwrap();
    assert_eq!(c.revocations.revoked_grant_ids, vec!["g_1".to_string()]);
    assert_eq!(c.revocations.revoked_device_keys, vec!["k_phone".to_string()]);
    assert_eq!(c.revocations.min_grant_versions.get("g_3"), Some(&2));
    drop(c);
    n.close();
}

// checkGrant: a grant lets its agent in while it covers this machine and is
// not revoked or superseded; once a newer version came, the older one no
// longer does, here or after a restart.
#[test]
fn grants() {
    let dir = tempfile::tempdir().unwrap();
    let (n, o) = paired(dir.path());
    let mid = n.machine_id().to_string();
    let k = SoftwareKey::generate();
    assert!(n.check_grant(&o.grant_of(&k, "g_1", 1, &[&mid], false)).is_ok());
    assert!(n.check_grant(&o.grant_of(&k, "g_any", 1, &["*"], false)).is_ok());
    let e = n.check_grant(&o.grant_of(&k, "g_2", 1, &["m_other"], false)).unwrap_err();
    assert_eq!(text(&e), "grant does not cover this machine");
    assert!(n.check_grant(&o.grant_of(&k, "g_1", 2, &[&mid], false)).is_ok());
    let e = n.check_grant(&o.grant_of(&k, "g_1", 1, &[&mid], false)).unwrap_err();
    assert_eq!(text(&e), "a newer version of this grant exists");
    n.apply_revocations(&RevocationList { revoked_grant_ids: vec!["g_any".into()], ..Default::default() });
    let e = n.check_grant(&o.grant_of(&k, "g_any", 1, &["*"], false)).unwrap_err();
    assert_eq!(text(&e), "grant revoked");
    n.close();
    let n = Machine::open(quiet(dir.path())).unwrap();
    let e = n.check_grant(&o.grant_of(&k, "g_1", 1, &[&mid], false)).unwrap_err();
    assert_eq!(text(&e), "a newer version of this grant exists");
    n.close();
}

// TestGone: only the relay saying the machine is no longer its owner's
// counts as removal; a reset relay or a passing failure does not.
#[test]
fn gone_is_only_removal() {
    let refused = |m: &str| aide_peer::Error::Admission(m.into());
    for (e, want) in [
        (Some(refused("machine removed")), true),
        (Some(refused("unknown or removed machine")), true),
        (
            Some(refused(
                "this center no longer serves this device's owner (the owner identity was reset); pair this device again",
            )),
            true,
        ),
        (Some(refused("this relay does not serve that owner")), true),
        (Some(refused("relay is not claimed yet")), false),
        (Some(refused("database is locked")), false),
        (Some(aide_peer::Error::other("dial relay: connection refused")), false),
        (None, false),
    ] {
        assert_eq!(gone(e.as_ref()), want, "gone({e:?})");
    }
}
