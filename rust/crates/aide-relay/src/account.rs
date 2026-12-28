//! `account.go`: the account, setting up and logging in, signing for the
//! owner's devices (docs/accounts.md). The server keeps the owner's account
//! and password itself (an Argon2id hash of it) and a key of its own, listed
//! in the owner's root cert, with which it signs whoever logs in: a device, a
//! machine or an agent. Nobody else approves, and nothing is compared. A
//! device that logged in is the owner, so the server also signs for it
//! (Sign) what adding a machine or an agent, or managing one, takes.
//!
//! The cost, which the owner chose: whoever holds this server's data holds
//! the key that admits anyone, and can guess the password offline at one
//! Argon2id per try; whoever runs the server can do anything the owner can.
//!
//! The MCP gateway's grants (`IssueGrant`, `RenameGrant`, `SetGrantReplaces`)
//! are at the end, for the gateway (crate::gateway).

use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aide_identity::pb::*;
use aide_identity::{Signer, SoftwareKey, key_id, marshal_public_key, parse_public_key};
use aide_proto::aide::relay::v1::__buffa::oneof::machine_update::Update as Kind;
use aide_proto::aide::relay::v1::*;
use buffa::{Message, MessageField};
use buffa_types::google::protobuf::Timestamp;
use connectrpc::{ConnectError, ErrorCode};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::fanout::{timestamp, wake_owner};
use crate::log;
use crate::rpc::{Call, errf, unknown};
use crate::server::{Server, Tenant, client_ip};
use crate::store_account::{Login, parse_key, setup_code_expired};

/// Login calls per address in a minute (`loginsPerMinute`).
pub const LOGINS_PER_MINUTE: usize = 20;
/// After `LOCK_AFTER` wrong passwords in a row the account is locked for
/// `LOCK_FOR`, doubling with each further run, up to `LOCK_MAX`.
pub(crate) const LOCK_AFTER: u32 = 5;
const LOCK_FOR: Duration = Duration::from_secs(60);
const LOCK_MAX: Duration = Duration::from_secs(3600);
/// The shortest password taken (`MinPassword`).
pub const MIN_PASSWORD: usize = 8;
/// Argon2id costs: above OWASP's minimum; well under a second here.
const ARGON_TIME: u32 = 3;
const ARGON_MEMORY: u32 = 64 * 1024;
const ARGON_THREADS: u32 = 4;

/// The server's key in the root cert (`ServerKeyLabel`, `ServerKeyPlatform`).
pub const SERVER_KEY_LABEL: &str = "服务器";
pub const SERVER_KEY_PLATFORM: &str = "server";

/// `ErrWrongPassword`'s text: the answer to a wrong account or password.
const WRONG_PASSWORD: &str = "wrong account or password";

/// What checking a password can come to: wrong (`ErrWrongPassword`), or
/// another error.
enum PwErr {
    Wrong,
    Other(ConnectError),
}

impl From<ConnectError> for PwErr {
    fn from(e: ConnectError) -> Self {
        PwErr::Other(e)
    }
}

impl From<crate::store::StoreError> for PwErr {
    fn from(e: crate::store::StoreError) -> Self {
        PwErr::Other(unknown(e))
    }
}

/// Go's `unicode.ToLower`/`ToUpper` of one rune: its simple mapping (the
/// one rune whose full mapping is longer, U+0130, lowercases to 'i').
fn simple_case(c: char, upper: bool) -> char {
    let mut m: Vec<char> = if upper { c.to_uppercase().collect() } else { c.to_lowercase().collect() };
    match m.len() {
        1 => m.pop().unwrap(),
        _ if !upper && c == '\u{130}' => 'i',
        _ => c,
    }
}

/// `strings.EqualFold`, by rune: equal under simple case folding.
fn equal_fold(a: &str, b: &str) -> bool {
    let fold = |c: char| simple_case(simple_case(c, true), false);
    a.chars().count() == b.chars().count() && a.chars().zip(b.chars()).all(|(x, y)| x == y || fold(x) == fold(y))
}

/// `NormalizeAccount`: an account name as the server compares it.
pub fn normalize_account(s: &str) -> String {
    s.trim().chars().map(|c| simple_case(c, false)).collect()
}

/// `CheckNewLogin`: what is wrong with a new account and password, if anything.
pub fn check_new_login(account: &str, password: &str) -> Result<(), String> {
    let a = normalize_account(account);
    if a.is_empty() {
        return Err("an account name is needed".into());
    }
    if a.len() > 64 || a.contains([' ', '\t', '\r', '\n', '/']) {
        return Err("the account name is at most 64 characters, without spaces or slashes".into());
    }
    if password.chars().count() < MIN_PASSWORD {
        return Err(format!("the password needs at least {MIN_PASSWORD} characters"));
    }
    if equal_fold(password.trim(), &a) {
        return Err("the password can't be the account name".into());
    }
    Ok(())
}

/// `argon2.IDKey`: Go's Argon2id (version 0x13); both round the memory down
/// to a multiple of 4 KiB per thread, and hash the parameter as given. None
/// where Go would panic (no rounds, no threads), and where the library takes
/// less than Go: under 8 KiB per thread (Go then raises it to 8), a salt
/// under 8 bytes, a hash under 4. None of these is made here, nor by the
/// apps from before accounts (`convertOld` takes none of them).
fn id_key(password: &[u8], salt: &[u8], time: u32, memory: u32, threads: u32, len: usize) -> Option<Vec<u8>> {
    if time == 0 || threads == 0 || threads > 255 {
        return None;
    }
    let params = argon2::Params::new(memory, time, threads, Some(len)).ok()?;
    let a = argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params);
    let mut out = vec![0u8; len];
    a.hash_password_into(password, salt, &mut out).ok()?;
    Some(out)
}

/// What the server keeps for a new account and password (`hashPassword`).
fn hash_password(account: &str, password: &str, generation: u64) -> Account {
    let mut salt = vec![0u8; 16];
    rand_core::RngCore::fill_bytes(&mut rand_core::OsRng, &mut salt);
    let hash = id_key(password.as_bytes(), &salt, ARGON_TIME, ARGON_MEMORY, ARGON_THREADS, 32)
        .expect("the server's own Argon2id parameters");
    Account {
        account: normalize_account(account),
        salt,
        time: ARGON_TIME,
        memory_kib: ARGON_MEMORY,
        threads: ARGON_THREADS,
        hash,
        generation,
        ..Default::default()
    }
}

/// `passwordMatches`.
pub fn password_matches(a: &Account, password: &str) -> bool {
    if a.hash.is_empty() || a.threads == 0 || a.threads > 255 {
        return false;
    }
    match id_key(password.as_bytes(), &a.salt, a.time, a.memory_kib, a.threads, a.hash.len()) {
        Some(h) => bool::from(h.ct_eq(&a.hash)),
        None => false,
    }
}

/// The account's run of wrong passwords (`loginGuard`); `Server.logins`
/// holds it under its mutex.
#[derive(Default)]
pub(crate) struct LoginGuard {
    wrong: u32,
    runs: u32,
    until: Option<Instant>,
}

impl LoginGuard {
    /// How long it stays locked (zero: not locked).
    fn locked(&self, now: Instant) -> Duration {
        self.until.map(|u| u.saturating_duration_since(now)).unwrap_or_default()
    }

    fn failed(&mut self, now: Instant) {
        self.wrong += 1;
        if self.wrong >= LOCK_AFTER {
            let d = if self.runs >= 7 { LOCK_MAX } else { (LOCK_FOR * (1 << self.runs)).min(LOCK_MAX) };
            self.until = Some(now + d);
            self.wrong = 0;
            self.runs += 1;
        }
    }

    fn succeeded(&mut self) {
        *self = LoginGuard::default();
    }
}

/// The answer while the account is locked.
fn locked_error(d: Duration) -> ConnectError {
    let minutes = (d.as_nanos() / 60_000_000_000) as u64 + 1;
    errf(ErrorCode::ResourceExhausted, format!("too many wrong passwords; try again in {minutes} minutes"))
}

impl Server {
    fn locked(&self, now: Instant) -> Result<(), ConnectError> {
        let d = self.logins.lock().unwrap().locked(now);
        if d > Duration::ZERO { Err(locked_error(d)) } else { Ok(()) }
    }

    /// `SetupCode`: the code to set the server up with, or "" once it is set up.
    pub fn setup_code(&self) -> Result<String, String> {
        Ok(self.setup_code_until()?.0)
    }

    /// `SetupCodeUntil`: the code to set the server up with and when it
    /// expires (None: never), or "" once it is set up. An expired code is
    /// replaced by a new one (`Config.setup_code_ttl`).
    pub fn setup_code_until(&self) -> Result<(String, Option<SystemTime>), String> {
        if !self.single_owner().is_empty() {
            return Ok((String::new(), None));
        }
        self.store.setup_code_at(SystemTime::now(), self.cfg.setup_code_ttl).map_err(|e| e.to_string())
    }

    /// `SetPassword`: sets the account's password on the server's own
    /// computer (aide-relay password), for an owner who forgot it: every
    /// device and agent that logged in is signed out, as with a new password.
    /// It returns how many.
    pub async fn set_password(self: &Arc<Self>, account: &str, password: &str) -> Result<usize, String> {
        let owner = self.single_owner();
        if owner.is_empty() {
            return Err("this server is not set up yet".into());
        }
        check_new_login(account, password)?;
        let t = self.tenant_for(&owner)?;
        let next = {
            let _g = self.setup_mu.lock().await;
            let acct = self.store.account().map_err(|e| e.to_string())?.ok_or(
                "this server has no account (it was set up before accounts, without a password login)".to_string(),
            )?;
            let (account, password, generation) = (account.to_string(), password.to_string(), acct.generation + 1);
            let next = tokio::task::spawn_blocking(move || hash_password(&account, &password, generation))
                .await
                .map_err(|e| e.to_string())?;
            self.store.set_account(&next).map_err(|e| e.to_string())?;
            next
        };
        self.logins.lock().unwrap().succeeded();
        self.sign_out_before(&t, next.generation, "")
    }

    /// `checkPassword`: the server's key and the account for the right
    /// account and password, converting a password login from before
    /// accounts with them first (`convertOld`).
    ///
    /// It also keeps the account's lock: refused while locked, a wrong
    /// password counted, a right one clearing the count. The caller holds
    /// setup_mu, so that guesses in flight together, which all passed their
    /// caller's check of the lock, are compared one by one and no more than
    /// `LOCK_AFTER` of them before it locks (工单 #239 L-02); it keeps
    /// holding it until what it signs with the key is kept (L-L02).
    fn check_password(&self, t: &Arc<Tenant>, account: &str, password: &str) -> Result<(SoftwareKey, Account), PwErr> {
        let now = Instant::now();
        self.locked(now)?;
        let r = self.check_password_unguarded(t, account, password);
        match &r {
            Err(PwErr::Wrong) => self.logins.lock().unwrap().failed(now),
            Ok(_) => self.logins.lock().unwrap().succeeded(),
            Err(PwErr::Other(_)) => {}
        }
        r
    }

    fn check_password_unguarded(
        &self,
        t: &Arc<Tenant>,
        account: &str,
        password: &str,
    ) -> Result<(SoftwareKey, Account), PwErr> {
        let acct = match self.store.account()? {
            None => {
                let Some(old) = self.store.old_password_login()? else {
                    return Err(errf(
                        ErrorCode::FailedPrecondition,
                        "this server has no account: it was set up before accounts, without a password login (docs/accounts.md §5)",
                    )
                    .into());
                };
                self.convert_old(t, &old, account, password)?;
                self.store.account()?.ok_or_else(|| PwErr::Other(unknown("the account converted is gone")))?
            }
            Some(a) => {
                if a.account != normalize_account(account) || !password_matches(&a, password) {
                    return Err(PwErr::Wrong);
                }
                a
            }
        };
        match self.store.server_key() {
            Ok(Some(key)) => Ok((key, acct)),
            Ok(None) => Err(unknown("the server's key: <nil>").into()),
            Err(e) => Err(unknown(format!("the server's key: {e}")).into()),
        }
    }

    /// `logIn`: signs j in: its credential, by the server's key.
    fn log_in(
        &self,
        t: &Arc<Tenant>,
        key: &SoftwareKey,
        acct: &Account,
        j: &Joiner,
    ) -> Result<LogInResponse, ConnectError> {
        let now = SystemTime::now();
        let mut label = j.label.trim().to_string();
        if label.is_empty() {
            label = j.hostname.trim().to_string();
        }
        let mut res =
            LogInResponse { owner_id: t.owner_id.clone(), account: acct.account.clone(), ..Default::default() };
        let machine = |res: &mut LogInResponse, spki: &[u8], device_key_id: &str, name: &str| {
            let id = aide_identity::machine_id(spki);
            res.machine_name = self.free_machine_name(t, name, &id);
            let removed = t.live.lock().unwrap().revocations.revoked_machine_ids.contains(&id);
            if removed {
                return Err(errf(
                    ErrorCode::FailedPrecondition,
                    "this machine was removed by its owner; erase it here (aided erase), then log it in again: it comes back under a new key",
                ));
            }
            let nc = MachineCert {
                owner_id: t.owner_id.clone(),
                machine_id: id.clone(),
                machine_public_key: spki.to_vec(),
                issued_at: timestamp(now),
                device_key_id: device_key_id.to_string(),
                ..Default::default()
            };
            let nc = aide_identity::sign(&nc, key).map_err(unknown)?;
            self.store.put_machine_cert(&id, &nc).map_err(unknown)?;
            Ok(nc)
        };
        let kind = j.kind.as_known();
        let mut l = match kind {
            Some(JoinKind::JOIN_KIND_DEVICE) => {
                let pub_key = parse_public_key(&j.public_key).map_err(unknown)?;
                let dc = OwnerDeviceCert {
                    owner_id: t.owner_id.clone(),
                    device_public_key: j.public_key.clone(),
                    label: label.clone(),
                    issued_at: timestamp(now),
                    ..Default::default()
                };
                res.credential = MessageField::some(aide_identity::sign(&dc, key).map_err(unknown)?);
                let l = Login {
                    key_id: key_id(&pub_key),
                    kind: j.kind,
                    label: label.clone(),
                    platform: j.platform.clone(),
                    generation: 0,
                    at: 0,
                };
                if !j.machine_public_key.is_empty() {
                    let name = match j.machine_name.trim() {
                        "" => label.as_str(),
                        n => n,
                    };
                    let nc = machine(&mut res, &j.machine_public_key, &l.key_id, name)?;
                    res.machine_cert = MessageField::some(nc);
                }
                l
            }
            Some(JoinKind::JOIN_KIND_MACHINE) => {
                let nc = machine(&mut res, &j.public_key, "", &label)?;
                res.credential = MessageField::some(nc);
                Login {
                    key_id: aide_identity::machine_id(&j.public_key),
                    kind: j.kind,
                    label: label.clone(),
                    platform: j.platform.clone(),
                    generation: 0,
                    at: 0,
                }
            }
            _ => {
                // An agent (check_joiner took no other kind).
                if label.is_empty() {
                    label = "agent".into();
                }
                let g = default_grant(&t.owner_id, &j.public_key, &label, now);
                let sg = aide_identity::sign(&g, key).map_err(unknown)?;
                self.store.put_grant(&g, &sg).map_err(unknown)?;
                res.credential = MessageField::some(sg);
                self.push_grants(t);
                Login {
                    key_id: g.grant_id.clone(),
                    kind: j.kind,
                    label: label.clone(),
                    platform: j.platform.clone(),
                    generation: 0,
                    at: 0,
                }
            }
        };
        l.generation = acct.generation;
        l.at = crate::store::unix(now);
        self.store.put_login(&l).map_err(unknown)?;
        res.root_chain = t.trust.root_chain().map(MessageField::some).unwrap_or_default();
        wake_owner(t);
        Ok(res)
    }

    /// `freeMachineName`: name unless another of t's machines (than id) has
    /// it, else name with the first suffix (-2, -3…) none has, within a
    /// machine name's 63 bytes.
    fn free_machine_name(&self, t: &Tenant, name: &str, id: &str) -> String {
        let taken: HashSet<String> = {
            let live = t.live.lock().unwrap();
            live.reported.iter().filter(|(mid, _)| mid.as_str() != id).map(|(_, r)| r.name.clone()).collect()
        };
        free_name(&taken, name)
    }

    /// `signOutBefore`: signs out every device and agent that logged in
    /// before generation, except the device with key id keep, and returns
    /// how many. Machines stay: they run the owner's tasks, and are removed
    /// one by one.
    fn sign_out_before(&self, t: &Arc<Tenant>, generation: u64, keep: &str) -> Result<usize, String> {
        let logins = self.store.logins().map_err(|e| e.to_string())?;
        let mut r = RevocationList::default();
        let mut gone = Vec::new();
        for l in logins {
            if l.generation >= generation {
                continue;
            }
            match l.kind.as_known() {
                Some(JoinKind::JOIN_KIND_DEVICE) if l.key_id != keep => r.revoked_device_keys.push(l.key_id.clone()),
                Some(JoinKind::JOIN_KIND_AGENT) => r.revoked_grant_ids.push(l.key_id.clone()),
                _ => continue,
            }
            gone.push(l.key_id);
        }
        if gone.is_empty() {
            return Ok(0);
        }
        // Their logins go once they are revoked: if revoking fails, they are
        // still listed, to be signed out again (工单 #239 L-L03).
        self.revoke_devices(t, r)?;
        for id in &gone {
            let _ = self.store.delete_login(id);
        }
        Ok(gone.len())
    }

    /// `revokeDevices`: applies r, and also removes the own machines of the
    /// devices it signs out.
    fn revoke_devices(&self, t: &Arc<Tenant>, mut r: RevocationList) -> Result<(), String> {
        if !r.revoked_device_keys.is_empty() {
            for (id, sg) in self.store.machine_certs().map_err(|e| e.to_string())? {
                if let Ok(nc) = aide_identity::unverified::<MachineCert>(&sg)
                    && !nc.device_key_id.is_empty()
                    && r.revoked_device_keys.contains(&nc.device_key_id)
                {
                    r.revoked_machine_ids.push(id);
                }
            }
        }
        self.apply_revocations(t, &r)
    }

    /// `removeDevice`.
    async fn remove_device(
        self: &Arc<Self>,
        t: &Arc<Tenant>,
        key_id: &str,
    ) -> Result<RemoveDeviceResponse, ConnectError> {
        let _g = self.setup_mu.lock().await;
        let logins = self.store.logins().map_err(unknown)?;
        if logins.iter().any(|l| l.kind.as_known() == Some(JoinKind::JOIN_KIND_DEVICE) && l.key_id == key_id) {
            let r = RevocationList { revoked_device_keys: vec![key_id.to_string()], ..Default::default() };
            self.revoke_devices(t, r).map_err(unknown)?;
            let _ = self.store.delete_login(key_id);
            log::info("device signed out", &[("device", key_id.into())]);
            return Ok(RemoveDeviceResponse::default());
        }
        // A device from before accounts: the next root cert without its root
        // key, and what that key signed signed again by the server's.
        let cur = t.trust.root().unwrap_or_default();
        let mut keep = Vec::new();
        let mut found = false;
        for rk in cur.root_keys {
            if let Ok(pub_key) = parse_public_key(&rk.public_key)
                && aide_identity::key_id(&pub_key) == key_id
                && rk.platform != SERVER_KEY_PLATFORM
            {
                found = true;
                continue;
            }
            keep.push(rk);
        }
        if !found {
            return Err(errf(ErrorCode::NotFound, "no such device"));
        }
        let key = match self.store.server_key() {
            Ok(Some(k)) => k,
            _ => {
                return Err(errf(
                    ErrorCode::FailedPrecondition,
                    "this server has no key of its own yet: log in once with the account and password",
                ));
            }
        };
        let res = self.replace_root_keys(t, &key, &key, keep, key_id)?;
        // Its own machine goes with it.
        let gone: Vec<String> = self
            .store
            .machine_certs()
            .map_err(unknown)?
            .into_iter()
            .filter(|(_, sg)| aide_identity::unverified::<MachineCert>(sg).is_ok_and(|nc| nc.device_key_id == key_id))
            .map(|(id, _)| id)
            .collect();
        if !gone.is_empty() {
            let r = RevocationList { revoked_machine_ids: gone, ..Default::default() };
            self.apply_revocations(t, &r).map_err(unknown)?;
        }
        log::info(
            "device removed",
            &[
                ("device", key_id.into()),
                ("reissued_machines", res.reissued_machines.to_string()),
                ("reissued_grants", res.reissued_grants.to_string()),
            ],
        );
        Ok(res)
    }

    /// `replaceRootKeys`: makes the next root cert list keys, signed by
    /// signer (a key of the current one), and has the server's key sign
    /// again every machine cert and grant that the key with id gone had
    /// signed (a grant one version up), so they keep working.
    fn replace_root_keys(
        &self,
        t: &Arc<Tenant>,
        signer: &SoftwareKey,
        key: &SoftwareKey,
        keys: Vec<RootKey>,
        gone: &str,
    ) -> Result<RemoveDeviceResponse, ConnectError> {
        let cur = t.trust.root().unwrap_or_default();
        let next = RootCert {
            owner_id: t.owner_id.clone(),
            root_keys: keys,
            version: cur.version + 1,
            issued_at: timestamp(SystemTime::now()),
            ..Default::default()
        };
        let next = aide_identity::sign(&next, signer).map_err(unknown)?;
        // What the leaving key signed, before the chain without it.
        let certs = self.store.machine_certs().map_err(unknown)?;
        let grants = self.store.grants().map_err(unknown)?;
        let mut chain = t.trust.root_chain().unwrap_or_default();
        chain.certs.push(next);
        self.accept_root_chain(t, &chain).map_err(unknown)?;
        let mut res = RemoveDeviceResponse::default();
        for (id, sg) in certs {
            if sg.signer_key_id != gone {
                continue;
            }
            let Ok(mut nc) = aide_identity::unverified::<MachineCert>(&sg) else { continue };
            nc.issued_at = timestamp(SystemTime::now());
            let again = aide_identity::sign(&nc, key).map_err(unknown)?;
            self.store.put_machine_cert(&id, &again).map_err(unknown)?;
            {
                let live = t.live.lock().unwrap();
                for q in live.watchers.get(&id).into_iter().flat_map(|w| w.values()) {
                    q.put(Kind::MachineCert(Box::new(again.clone())));
                }
            }
            res.reissued_machines += 1;
        }
        for sg in grants {
            if sg.signer_key_id != gone {
                continue;
            }
            let Ok(mut g) = aide_identity::unverified::<Grant>(&sg) else { continue };
            g.version += 1;
            let again = aide_identity::sign(&g, key).map_err(unknown)?;
            self.store.put_grant(&g, &again).map_err(unknown)?;
            res.reissued_grants += 1;
        }
        if res.reissued_grants > 0 {
            self.push_grants(t);
        }
        Ok(res)
    }

    /// `convertOld` (docs/accounts.md §5): checks account and password
    /// against old, the password key sealed by the password, opens the key
    /// with it, and has it sign the next root cert: without itself, with a
    /// new key of the server's own. What it had signed is signed again by the
    /// server's key, the account is kept as an Argon2id hash, and old is
    /// forgotten.
    fn convert_old(&self, t: &Arc<Tenant>, old: &OldPasswordLogin, account: &str, password: &str) -> Result<(), PwErr> {
        let Some(k) = old.kdf.as_option() else { return Err(PwErr::Wrong) };
        if old.account != normalize_account(account)
            || k.salt.len() < 16
            || k.time == 0
            || k.time > 10
            || k.memory_kib < 8 * 1024
            || k.memory_kib > 256 * 1024
            || k.threads == 0
            || k.threads > 16
        {
            return Err(PwErr::Wrong);
        }
        let derived = id_key(password.as_bytes(), &k.salt, k.time, k.memory_kib, k.threads, 64).ok_or(PwErr::Wrong)?;
        let verifier: [u8; 32] = Sha256::digest(&derived[..32]).into();
        if !bool::from(verifier[..].ct_eq(&old.verifier[..])) {
            return Err(PwErr::Wrong);
        }
        let gcm = aes_gcm::Aes256Gcm::new_from_slice(&derived[32..]).map_err(unknown)?;
        let mut aad = format!("{}{}\x00", aide_identity::legacy::PASSWORD_KEY, t.owner_id).into_bytes();
        aad.extend_from_slice(&old.public_key);
        let opened = <[u8; 12]>::try_from(&old.nonce[..])
            .ok()
            .and_then(|n| gcm.decrypt(&n.into(), Payload { msg: &old.sealed_key, aad: &aad }).ok());
        let Some(der) = opened else {
            return Err(unknown("the password does not open the old password key").into());
        };
        let password_key = parse_key(&der).map_err(unknown)?;
        if marshal_public_key(&password_key.public()) != old.public_key {
            return Err(unknown("the old password key is not the one named").into());
        }
        let pk_id = key_id(&password_key.public());
        let key = SoftwareKey::generate();
        let mut keys = Vec::new();
        let mut listed = false;
        for rk in t.trust.root().unwrap_or_default().root_keys {
            if rk.public_key == old.public_key {
                listed = true;
                continue;
            }
            keys.push(rk);
        }
        if !listed {
            return Err(errf(
                ErrorCode::FailedPrecondition,
                "the old password login was turned off; this server has no account",
            )
            .into());
        }
        keys.push(RootKey {
            public_key: marshal_public_key(&key.public()),
            label: SERVER_KEY_LABEL.into(),
            platform: SERVER_KEY_PLATFORM.into(),
            ..Default::default()
        });
        // The key first: what is signed next needs it.
        self.store.set_server_key(&key)?;
        let res = self.replace_root_keys(t, &password_key, &key, keys, &pk_id)?;
        self.store.set_account(&hash_password(account, password, 1))?;
        self.store.delete_old_password_login()?;
        log::info(
            "the old password login is now the account",
            &[
                ("reissued_machines", res.reissued_machines.to_string()),
                ("reissued_grants", res.reissued_grants.to_string()),
            ],
        );
        Ok(())
    }
}

/// The name free among taken (`freeMachineName`'s choice).
fn free_name(taken: &HashSet<String>, name: &str) -> String {
    if name.is_empty() || !taken.contains(name) {
        return name.to_string();
    }
    let mut i = 2;
    loop {
        let suffix = format!("-{i}");
        let base = truncate_utf8(name, 63 - suffix.len() as isize);
        let candidate = format!("{}{suffix}", base.trim_end_matches('-'));
        if !taken.contains(&candidate) {
            return candidate;
        }
        i += 1;
    }
}

/// `truncateUTF8`: s within max_bytes, cut at a rune's start.
pub(crate) fn truncate_utf8(s: &str, max_bytes: isize) -> &str {
    if s.len() as isize <= max_bytes {
        return s;
    }
    if max_bytes <= 0 {
        return "";
    }
    let mut n = 0;
    for (i, _) in s.char_indices() {
        if i as isize > max_bytes {
            break;
        }
        n = i;
    }
    if n == 0 && !s.is_empty() {
        let size = s.chars().next().map(char::len_utf8).unwrap_or(0);
        return if size as isize <= max_bytes { &s[..size] } else { "" };
    }
    &s[..n]
}

/// `DefaultGrant`: what an agent that logs in gets: every machine, project
/// and coding agent, its own tasks, until revoked.
pub(crate) fn default_grant(owner_id: &str, client_key: &[u8], label: &str, now: SystemTime) -> Grant {
    Grant {
        owner_id: owner_id.into(),
        grant_id: format!("g_{}", aide_identity::random_code(26).to_ascii_lowercase()),
        version: 1,
        client_id: aide_identity::client_id(client_key),
        client_public_key: client_key.to_vec(),
        client_label: label.into(),
        machine_ids: vec!["*".into()],
        project_ids: vec!["*".into()],
        agents: vec!["*".into()],
        task_visibility: TaskVisibility::TASK_VISIBILITY_OWN.into(),
        not_before: timestamp(now - Duration::from_secs(60)),
        expires_at: MessageField::some(Timestamp {
            seconds: aide_identity::NO_EXPIRY_UNIX,
            nanos: 0,
            ..Default::default()
        }),
        first_issued_at: timestamp(now),
        ..Default::default()
    }
}

/// Why spki is no P-256 key: Go's x509 text for none at all (the usual
/// case), else the identity crate's (Go's x509 texts are not ported).
fn key_error(spki: &[u8]) -> Option<String> {
    match parse_public_key(spki) {
        Ok(_) => None,
        Err(_) if spki.is_empty() => Some("asn1: syntax error: sequence truncated".into()),
        Err(e) => Some(e.to_string()),
    }
}

/// `checkJoiner`: what is wrong with what asks to log in.
fn check_joiner(j: Option<&Joiner>) -> Result<&Joiner, ConnectError> {
    let bad = |msg: String| errf(ErrorCode::InvalidArgument, msg);
    let Some(j) = j else { return Err(bad("say what logs in".into())) };
    if let Some(e) = key_error(&j.public_key) {
        return Err(bad(format!("its key: {e}")));
    }
    if !j.machine_public_key.is_empty() {
        if j.kind.as_known() != Some(JoinKind::JOIN_KIND_DEVICE) {
            return Err(bad("only a device brings a machine of its own".into()));
        }
        if let Some(e) = key_error(&j.machine_public_key) {
            return Err(bad(format!("its machine's key: {e}")));
        }
    }
    if j.label.chars().count() > 100
        || j.platform.chars().count() > 40
        || j.hostname.chars().count() > 255
        || j.machine_name.len() > 63
    {
        return Err(bad("a name too long".into()));
    }
    match j.kind.as_known() {
        Some(JoinKind::JOIN_KIND_DEVICE | JoinKind::JOIN_KIND_MACHINE | JoinKind::JOIN_KIND_AGENT) => Ok(j),
        _ => Err(bad("say what logs in: a device, a machine or an agent".into())),
    }
}

fn kind_name(k: &buffa::EnumValue<JoinKind>) -> String {
    match k.as_known() {
        Some(k) => buffa::Enumeration::proto_name(&k).to_string(),
        None => k.to_i32().to_string(),
    }
}

/// Runs f, sync work under setup_mu (Argon2id, the store), off the
/// runtime's threads.
async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, ConnectError> + Send + 'static,
) -> Result<T, ConnectError> {
    tokio::task::spawn_blocking(f).await.map_err(unknown)?
}

// ---------------------------------------------------------------------------
// Setting up, and logging in (the public service).

pub(crate) async fn set_up(s: &Arc<Server>, c: &Call, req: SetUpRequest) -> Result<LogInResponse, ConnectError> {
    let remote = client_ip(&c.remote);
    if !s.login_limit.allow(&remote) {
        return Err(errf(ErrorCode::ResourceExhausted, "too many attempts; wait a minute"));
    }
    let _g = s.setup_mu.lock().await;
    if !s.single_owner().is_empty() {
        return Err(errf(ErrorCode::AlreadyExists, "this server is set up already: log in with its account"));
    }
    let (code, until, _) = s.store.setup_code_kept().map_err(unknown)?;
    if code.is_empty() {
        return Err(errf(
            ErrorCode::FailedPrecondition,
            "this server has no setup code yet: print one on the server with aide-relay setup-code",
        ));
    }
    if setup_code_expired(until, SystemTime::now()) {
        return Err(errf(
            ErrorCode::FailedPrecondition,
            "the setup code expired: print a new one on the server with aide-relay setup-code",
        ));
    }
    let typed: String = req.setup_code.trim().chars().map(|c| simple_case(c, true)).collect();
    if !bool::from(typed.as_bytes().ct_eq(code.as_bytes())) {
        return Err(errf(ErrorCode::PermissionDenied, "wrong setup code"));
    }
    check_new_login(&req.account, &req.password).map_err(|e| errf(ErrorCode::InvalidArgument, e))?;
    check_joiner(req.joiner.as_option())?;
    let s2 = s.clone();
    blocking(move || {
        let s = s2;
        let key = SoftwareKey::generate();
        let spki = marshal_public_key(&key.public());
        let owner_id = aide_identity::owner_id(&spki);
        let rc = RootCert {
            owner_id: owner_id.clone(),
            version: 1,
            issued_at: timestamp(SystemTime::now()),
            root_keys: vec![RootKey {
                public_key: spki,
                label: SERVER_KEY_LABEL.into(),
                platform: SERVER_KEY_PLATFORM.into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let rc = aide_identity::sign(&rc, &key).map_err(unknown)?;
        let acct = hash_password(&req.account, &req.password, 1);
        let chain = RootChain { certs: vec![rc], ..Default::default() };
        s.store.save_setup(&owner_id, &chain, &key.to_pkcs8_der(), Some(&acct)).map_err(unknown)?;
        s.mu.lock().unwrap().single = owner_id.clone();
        let t = s.tenant_for(&owner_id).map_err(unknown)?;
        log::info("server set up", &[("owner", owner_id), ("remote", remote)]);
        let j = req.joiner.as_option().expect("checked");
        s.log_in(&t, &key, &acct, j)
    })
    .await
}

pub(crate) async fn log_in(s: &Arc<Server>, c: &Call, req: LogInRequest) -> Result<LogInResponse, ConnectError> {
    let owner = s.single_owner();
    if owner.is_empty() {
        return Err(errf(
            ErrorCode::FailedPrecondition,
            "this server is not set up yet: set it up with the setup code it printed",
        ));
    }
    let remote = client_ip(&c.remote);
    if !s.login_limit.allow(&remote) {
        return Err(errf(ErrorCode::ResourceExhausted, "too many attempts; wait a minute"));
    }
    s.locked(Instant::now())?;
    check_joiner(req.joiner.as_option())?;
    if s.store.logins_off().map_err(unknown)? {
        return Err(errf(
            ErrorCode::FailedPrecondition,
            "logging in is turned off for this account; turn it on from a device that is logged in",
        ));
    }
    let t = s.tenant_for(&owner).map_err(unknown)?;
    // Until the login is kept: a new password set meanwhile signs it out
    // too (工单 #239 L-L02).
    let _g = s.setup_mu.lock().await;
    let s2 = s.clone();
    blocking(move || {
        let s = s2;
        let (key, acct) = match s.check_password(&t, &req.account, &req.password) {
            Ok(v) => v,
            Err(PwErr::Wrong) => {
                log::info("login refused", &[("remote", remote)]);
                return Err(errf(ErrorCode::PermissionDenied, WRONG_PASSWORD));
            }
            Err(PwErr::Other(e)) => return Err(e),
        };
        let j = req.joiner.as_option().expect("checked");
        let res = s.log_in(&t, &key, &acct, j)?;
        log::info("logged in", &[("kind", kind_name(&j.kind)), ("remote", remote)]);
        Ok(res)
    })
    .await
}

// ---------------------------------------------------------------------------
// The owner's devices: signing for them, the account, the device list.

/// `signable`: what the server signs for a device of the owner, by type:
/// the message decoded, and the owner it is for.
fn sign_one(key: &SoftwareKey, owner_id: &str, u: &Unsigned) -> Result<Signed, ConnectError> {
    fn decoded<M: Message + buffa::MessageName + Default>(
        body: &[u8],
        owner: impl Fn(&M) -> &str,
        owner_id: &str,
        key: &SoftwareKey,
    ) -> Result<Signed, ConnectError> {
        let m = M::decode_from_slice(body).map_err(|e| errf(ErrorCode::InvalidArgument, e.to_string()))?;
        if owner(&m) != owner_id {
            return Err(errf(ErrorCode::InvalidArgument, "that is for another owner"));
        }
        aide_identity::sign(&m, key).map_err(unknown)
    }
    let t = u.r#type.as_str();
    if t == aide_identity::message_type::<MachineCert>() {
        decoded::<MachineCert>(&u.body, |m| &m.owner_id, owner_id, key)
    } else if t == aide_identity::message_type::<Grant>() {
        decoded::<Grant>(&u.body, |m| &m.owner_id, owner_id, key)
    } else if t == aide_identity::message_type::<AdminCommand>() {
        decoded::<AdminCommand>(&u.body, |m| &m.owner_id, owner_id, key)
    } else if t == aide_identity::message_type::<EraseOrder>() {
        decoded::<EraseOrder>(&u.body, |m| &m.owner_id, owner_id, key)
    } else {
        Err(errf(ErrorCode::InvalidArgument, format!("the server does not sign {t}")))
    }
}

pub(crate) async fn sign(s: &Arc<Server>, c: &Call, req: SignRequest) -> Result<SignResponse, ConnectError> {
    let t = &c.peer().t;
    let Some(key) = s.store.server_key().map_err(unknown)? else {
        return Err(errf(
            ErrorCode::FailedPrecondition,
            "this server has no key of its own yet: log in once with the account and password (docs/accounts.md §5)",
        ));
    };
    if req.messages.len() > 1000 {
        return Err(errf(ErrorCode::InvalidArgument, "too many at once"));
    }
    let mut out = SignResponse::default();
    for u in &req.messages {
        out.signed.push(sign_one(&key, &t.owner_id, u)?);
    }
    Ok(out)
}

pub(crate) async fn get_login(
    s: &Arc<Server>,
    _c: &Call,
    _req: GetLoginRequest,
) -> Result<GetLoginResponse, ConnectError> {
    let acct = s.store.account().map_err(unknown)?;
    let off = s.store.logins_off().map_err(unknown)?;
    let mut res = GetLoginResponse {
        account: acct.as_ref().map(|a| a.account.clone()).unwrap_or_default(),
        off,
        ..Default::default()
    };
    if acct.is_none() {
        let old = s.store.old_password_login().map_err(unknown)?;
        res.convert = old.is_some();
        res.account = old.map(|o| o.account).unwrap_or_default();
    }
    Ok(res)
}

pub(crate) async fn set_login(
    s: &Arc<Server>,
    c: &Call,
    req: SetLoginRequest,
) -> Result<SetLoginResponse, ConnectError> {
    let t = c.peer().t.clone();
    s.locked(Instant::now())?;
    let name = match s.store.account().map_err(unknown)? {
        Some(a) => a.account,
        None => s.store.old_password_login().map_err(unknown)?.map(|o| o.account).unwrap_or_default(),
    };
    let _g = s.setup_mu.lock().await;
    let s2 = s.clone();
    blocking(move || {
        let s = s2;
        match s.check_password(&t, &name, &req.current_password) {
            Ok(_) => {}
            Err(PwErr::Wrong) => return Err(errf(ErrorCode::PermissionDenied, "the current password is wrong")),
            Err(PwErr::Other(e)) => return Err(e),
        }
        let mut acct = s.store.account().map_err(unknown)?.unwrap_or_default();
        let mut res = SetLoginResponse::default();
        let account = if req.account.is_empty() { acct.account.clone() } else { normalize_account(&req.account) };
        if !req.new_password.is_empty() {
            check_new_login(&account, &req.new_password).map_err(|e| errf(ErrorCode::InvalidArgument, e))?;
            let next = hash_password(&account, &req.new_password, acct.generation + 1);
            s.store.set_account(&next).map_err(unknown)?;
            let n = s.sign_out_before(&t, next.generation, &req.device_key).map_err(unknown)?;
            res.signed_out = n as u32;
        } else if account != acct.account {
            check_new_login(&account, &"x".repeat(MIN_PASSWORD)).map_err(|e| errf(ErrorCode::InvalidArgument, e))?;
            acct.account = account.clone();
            s.store.set_account(&acct).map_err(unknown)?;
        }
        s.store.set_logins_off(req.off).map_err(unknown)?;
        res.account = account;
        log::info(
            "account changed",
            &[("new_password", (!req.new_password.is_empty()).to_string()), ("off", req.off.to_string())],
        );
        Ok(res)
    })
    .await
}

pub(crate) async fn list_devices(
    s: &Arc<Server>,
    c: &Call,
    _req: ListDevicesRequest,
) -> Result<ListDevicesResponse, ConnectError> {
    devices(s, &c.peer().t)
}

/// `devices`: the owner's devices: those that logged in, and those whose
/// root key the root cert lists (set up before accounts).
pub(crate) fn devices(s: &Server, t: &Tenant) -> Result<ListDevicesResponse, ConnectError> {
    let logins = s.store.logins().map_err(unknown)?;
    let (online, revoked) = {
        let live = t.live.lock().unwrap();
        let revoked: HashSet<String> = live.revocations.revoked_device_keys.iter().cloned().collect();
        let mut online = HashSet::new();
        for p in live.peers.values() {
            if p.role == Role::ROLE_OWNER {
                online.insert(key_id(&p.subject.public_key));
                online.insert(p.signer.clone());
            }
        }
        (online, revoked)
    };
    let mut res = ListDevicesResponse::default();
    for rk in t.trust.root().unwrap_or_default().root_keys {
        if rk.platform == SERVER_KEY_PLATFORM || rk.platform == "password" {
            continue;
        }
        let Ok(pub_key) = parse_public_key(&rk.public_key) else { continue };
        let id = key_id(&pub_key);
        res.devices.push(DeviceEntry {
            online: online.contains(&id),
            key_id: id,
            label: rk.label,
            platform: rk.platform,
            legacy: true,
            ..Default::default()
        });
    }
    for l in logins {
        if l.kind.as_known() != Some(JoinKind::JOIN_KIND_DEVICE) || revoked.contains(&l.key_id) {
            continue;
        }
        res.devices.push(DeviceEntry {
            online: online.contains(&l.key_id),
            key_id: l.key_id,
            label: l.label,
            platform: l.platform,
            logged_in_at: MessageField::some(Timestamp { seconds: l.at, nanos: 0, ..Default::default() }),
            ..Default::default()
        });
    }
    Ok(res)
}

pub(crate) async fn remove_device(
    s: &Arc<Server>,
    c: &Call,
    req: RemoveDeviceRequest,
) -> Result<RemoveDeviceResponse, ConnectError> {
    let p = c.peer();
    if key_id(&p.subject.public_key) == req.key_id || p.signer == req.key_id {
        return Err(errf(ErrorCode::InvalidArgument, "sign this device out from another of your devices"));
    }
    s.remove_device(&p.t, &req.key_id).await
}

/// The setup code ("" once set up).
pub(crate) fn setup_code(s: &Server) -> Result<String, String> {
    s.setup_code()
}

// ---------------------------------------------------------------------------
// Agents whose key a server holds: the MCP gateway's (crate::relaylink).

/// `IssueGrant`: signs in an agent whose key a server holds for it (the MCP
/// gateway, docs/mcp-gateway.md): as LogIn with an agent, for the right
/// account and password, with the grant's custodian and task visibility
/// set. It returns the signed grant and the root chain.
///
/// replaces are the clients of the same app's earlier connections, which
/// this one takes the place of (Grant.replaces_client_ids, 工单 #234).
pub(crate) async fn issue_grant(
    s: &Arc<Server>,
    account: String,
    password: String,
    client_key: Vec<u8>,
    label: String,
    custodian: String,
    replaces: Vec<String>,
) -> Result<(Signed, Option<RootChain>), ConnectError> {
    let owner = s.single_owner();
    if owner.is_empty() {
        return Err(errf(ErrorCode::FailedPrecondition, "this server is not set up yet"));
    }
    s.locked(Instant::now())?;
    if s.store.logins_off().map_err(unknown)? {
        return Err(errf(ErrorCode::FailedPrecondition, "logging in is turned off for this account"));
    }
    let t = s.tenant_for(&owner).map_err(unknown)?;
    // Until the login is kept (LogIn).
    let _g = s.setup_mu.lock().await;
    let s2 = s.clone();
    blocking(move || {
        let s = s2;
        let (key, acct) = match s.check_password(&t, &account, &password) {
            Ok(v) => v,
            Err(PwErr::Wrong) => return Err(errf(ErrorCode::PermissionDenied, WRONG_PASSWORD)),
            Err(PwErr::Other(e)) => return Err(e),
        };
        let now = SystemTime::now();
        let mut g = default_grant(&owner, &client_key, &label, now);
        g.custodian = custodian;
        g.replaces_client_ids = replaces;
        // An agent product reached through the gateway sees what is going on,
        // as the owner chose for those when they were approved.
        g.task_visibility = TaskVisibility::TASK_VISIBILITY_ALL.into();
        let sg = aide_identity::sign(&g, &key).map_err(unknown)?;
        s.store.put_grant(&g, &sg).map_err(unknown)?;
        let l = Login {
            key_id: g.grant_id.clone(),
            kind: JoinKind::JOIN_KIND_AGENT.into(),
            label,
            platform: "mcp".into(),
            generation: acct.generation,
            at: crate::store::unix(now),
        };
        s.store.put_login(&l).map_err(unknown)?;
        s.push_grants(&t);
        wake_owner(&t);
        Ok((sg, t.trust.root_chain()))
    })
    .await
}

/// The owner's tenant and the server's key, for a change to a grant the
/// server signs again.
fn resigning(s: &Server) -> Result<(Arc<Tenant>, SoftwareKey), ConnectError> {
    let owner = s.single_owner();
    if owner.is_empty() {
        return Err(errf(ErrorCode::FailedPrecondition, "this server is not set up yet"));
    }
    let t = s.tenant_for(&owner).map_err(unknown)?;
    match s.store.server_key() {
        Ok(Some(key)) => Ok((t, key)),
        Ok(None) => Err(unknown("the server's key: <nil>")),
        Err(e) => Err(unknown(format!("the server's key: {e}"))),
    }
}

fn not_custodied(grant_id: &str) -> ConnectError {
    errf(ErrorCode::NotFound, format!("no agent with grant {grant_id} whose key a server holds"))
}

/// `resignGrant`: signs g again as the next version of its grant, which
/// machines then hold it to. The caller holds grant_mu from reading g.
fn resign_grant(s: &Server, t: &Arc<Tenant>, key: &SoftwareKey, mut g: Grant) -> Result<Signed, ConnectError> {
    g.version += 1;
    let sg = aide_identity::sign(&g, key).map_err(unknown)?;
    s.store.put_grant(&g, &sg).map_err(unknown)?;
    let mut r = RevocationList { owner_id: t.owner_id.clone(), ..Default::default() };
    r.min_grant_versions.insert(g.grant_id.clone(), g.version);
    s.apply_revocations(t, &r).map_err(unknown)?;
    Ok(sg)
}

/// `RenameGrant`: names an agent whose key a server holds (issue_grant) to
/// instead of from: its grant signed again by the server, the label alone
/// changed, as the next version, which machines then hold it to (as the
/// owner's rename). None when the grant is not named from (the owner
/// renamed it since).
pub(crate) fn rename_grant(s: &Server, grant_id: &str, from: &str, to: &str) -> Result<Option<Signed>, ConnectError> {
    let (t, key) = resigning(s)?;
    let _g = s.grant_mu.lock().unwrap();
    let grants = s.grants().map_err(unknown)?;
    let cur = grants.into_iter().map(|(g, _)| g).rfind(|g| g.grant_id == grant_id);
    let Some(mut g) = cur.filter(|g| !g.custodian.is_empty()) else { return Err(not_custodied(grant_id)) };
    if g.client_label != from {
        return Ok(None);
    }
    g.client_label = to.into();
    resign_grant(s, &t, &key, g).map(Some)
}

/// `SetGrantReplaces`: says of an agent whose key a server holds which
/// clients it took the place of (工单 #234), for a connection made before
/// its grant said so: its grant signed again by the server, that alone
/// changed. None when it says so already.
pub(crate) fn set_grant_replaces(
    s: &Server,
    grant_id: &str,
    replaces: Vec<String>,
) -> Result<Option<Signed>, ConnectError> {
    let (t, key) = resigning(s)?;
    let _g = s.grant_mu.lock().unwrap();
    let grants = s.grants().map_err(unknown)?;
    let mut cur: Option<Grant> = None;
    for (g, _) in grants {
        if g.grant_id == grant_id && cur.as_ref().is_none_or(|c| g.version > c.version) {
            cur = Some(g);
        }
    }
    let Some(mut g) = cur.filter(|g| !g.custodian.is_empty()) else { return Err(not_custodied(grant_id)) };
    if g.replaces_client_ids == replaces {
        return Ok(None);
    }
    g.replaces_client_ids = replaces;
    resign_grant(s, &t, &key, g).map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_logins() {
        assert_eq!(normalize_account("  Me\t"), "me");
        assert_eq!(normalize_account("İSTANBUL"), "istanbul");
        assert_eq!(check_new_login(" ", "long enough").unwrap_err(), "an account name is needed");
        assert_eq!(
            check_new_login("a b", "long enough").unwrap_err(),
            "the account name is at most 64 characters, without spaces or slashes"
        );
        assert!(check_new_login(&"a".repeat(65), "long enough").is_err());
        assert!(check_new_login(&"a".repeat(64), "long enough").is_ok());
        assert_eq!(check_new_login("me", "seven77").unwrap_err(), "the password needs at least 8 characters");
        assert!(check_new_login("me", "八个字符的密码啊").is_ok());
        assert_eq!(check_new_login("password", " PASSWORD ").unwrap_err(), "the password can't be the account name");
        assert!(equal_fold("ſtraße", "STRAßE") && equal_fold("K", "k") && !equal_fold("a", "b"));
    }

    #[test]
    fn passwords() {
        let a = hash_password(" Me ", "correct horse", 1);
        assert_eq!((a.account.as_str(), a.time, a.memory_kib, a.threads, a.generation), ("me", 3, 65536, 4, 1));
        assert_eq!((a.salt.len(), a.hash.len()), (16, 32));
        assert!(password_matches(&a, "correct horse"));
        assert!(!password_matches(&a, "correct horsE"));
        assert!(!password_matches(&Account { threads: 0, ..a.clone() }, "correct horse"));
        assert!(!password_matches(&Account::default(), ""));
    }

    // What Go's argon2.IDKey computes (no secret, no associated data), the
    // memory rounded down (33 KiB with 4 threads is 32, hashed as 33).
    #[test]
    fn argon2_as_go() {
        let hex = |b: &[u8]| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
        // argon2.IDKey([]byte("password"), []byte("somesalt"), 2, 64, 4, 32)
        let k = id_key(b"password", b"somesalt", 2, 64, 4, 32).unwrap();
        assert_eq!(hex(&k), "d5ca7eae4ce6e2269a2dd0362ca3927b49dc0d0e8b344cfadb9e9d499fd5409e");
        // argon2.IDKey([]byte("p"), []byte("saltsalt"), 1, 33, 4, 16), and 32
        let go33 = [3, 91, 225, 69, 167, 95, 190, 189, 86, 203, 140, 117, 155, 148, 93, 230];
        let go32 = [73, 159, 14, 222, 19, 198, 151, 19, 103, 187, 150, 102, 111, 210, 184, 253];
        assert_eq!(id_key(b"p", b"saltsalt", 1, 33, 4, 16).unwrap(), go33);
        assert_eq!(id_key(b"p", b"saltsalt", 1, 32, 4, 16).unwrap(), go32);
        assert!(id_key(b"p", b"saltsalt", 1, 7, 4, 16).is_none());
        assert!(id_key(b"p", b"saltsalt", 0, 64, 4, 16).is_none());
    }

    #[test]
    fn guard() {
        let mut g = LoginGuard::default();
        let now = Instant::now();
        for _ in 0..LOCK_AFTER - 1 {
            g.failed(now);
        }
        assert_eq!(g.locked(now), Duration::ZERO);
        g.failed(now);
        assert_eq!(g.locked(now), LOCK_FOR);
        assert_eq!(
            locked_error(g.locked(now)).message.as_deref(),
            Some("too many wrong passwords; try again in 2 minutes")
        );
        for _ in 0..LOCK_AFTER {
            g.failed(now);
        }
        assert_eq!(g.locked(now), 2 * LOCK_FOR);
        for _ in 0..10 * LOCK_AFTER {
            g.failed(now);
        }
        assert_eq!(g.locked(now), LOCK_MAX);
        g.succeeded();
        assert_eq!(g.locked(now), Duration::ZERO);
    }

    #[test]
    fn machine_names() {
        let taken: HashSet<String> =
            ["box", "box-2", &"x".repeat(63), &format!("{}-", "y".repeat(61))].into_iter().map(String::from).collect();
        assert_eq!(free_name(&taken, "box"), "box-3");
        assert_eq!(free_name(&taken, "free"), "free");
        assert_eq!(free_name(&taken, ""), "");
        assert_eq!(free_name(&taken, &"x".repeat(63)), format!("{}-2", "x".repeat(61)));
        assert_eq!(free_name(&taken, &format!("{}-", "y".repeat(61))), format!("{}-2", "y".repeat(61)));
        assert_eq!(truncate_utf8("ab€c", 4), "ab");
        assert_eq!(truncate_utf8("ab€c", 5), "ab€");
        assert_eq!(truncate_utf8("€€", 2), "");
        assert_eq!(truncate_utf8("abc", 0), "");
        assert_eq!(truncate_utf8("abc", 3), "abc");
    }
}
