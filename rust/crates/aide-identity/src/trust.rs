use std::collections::HashMap;
use std::sync::RwLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use buffa::{Message, MessageName};
use buffa_types::google::protobuf::Timestamp;

use crate::keys::{client_id, fingerprint, key_id, machine_id, marshal_public_key, owner_id, parse_public_key};
use crate::pb::__buffa::oneof::credentials::Subject as CredSubject;
use crate::pb::{
    AdminCommand, Credentials, EraseAck, EraseOrder, Grant, MachineCert, OwnerDeviceCert, RootCert, RootChain, Signed,
};
use crate::signed::{self_signed, sign, unverified, verify_with};
use crate::{Error, PublicKey, Signer};

/// Clock skew tolerated when checking validity windows.
pub const CLOCK_SKEW: Duration = Duration::from_secs(5 * 60);

/// The expires_at of a grant that does not expire (9999-12-31 23:59:59 UTC).
pub const NO_EXPIRY_UNIX: i64 = 253_402_300_799;

fn nanos_of(t: SystemTime) -> i128 {
    match t.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_nanos() as i128,
        Err(e) => -(e.duration().as_nanos() as i128),
    }
}

fn ts_nanos(ts: &Timestamp) -> i128 {
    ts.seconds as i128 * 1_000_000_000 + ts.nanos as i128
}

const SKEW: i128 = CLOCK_SKEW.as_nanos() as i128;

#[derive(Clone, Default)]
struct Held {
    chain: Vec<Signed>,
    root: Option<RootCert>,
    root_keys: HashMap<String, PublicKey>,
}

/// Verifies credentials against one owner, anchored on the owner id (the
/// fingerprint of the first trusted device's root key). It keeps the
/// longest root chain it has verified.
pub struct Trust {
    owner_id: String,
    held: RwLock<Held>,
}

impl Clone for Trust {
    /// An independent copy, to verify credentials before deciding whether
    /// to adopt a longer root chain into the original.
    fn clone(&self) -> Self {
        Trust { owner_id: self.owner_id.clone(), held: RwLock::new(self.held.read().unwrap().clone()) }
    }
}

/// Who presented credentials.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubjectKind {
    Machine,
    Client,
    OwnerDevice,
}

/// A verified credential holder.
#[derive(Clone, Debug)]
pub struct Subject {
    pub kind: SubjectKind,
    /// machine_id, client_id or owner_id.
    pub id: String,
    pub public_key: PublicKey,
    /// The root key id that signed the credential.
    pub signer_key_id: String,
    pub machine: Option<MachineCert>,
    /// The name a machine presented with its credentials (authenticated
    /// only in an end-to-end handshake).
    pub machine_name: String,
    pub grant: Option<Grant>,
    pub device: Option<OwnerDeviceCert>,
}

impl Trust {
    pub fn new(owner_id: impl Into<String>) -> Self {
        Trust { owner_id: owner_id.into(), held: RwLock::new(Held::default()) }
    }

    pub fn owner_id(&self) -> &str {
        &self.owner_id
    }

    /// The chain held, or None.
    pub fn root_chain(&self) -> Option<RootChain> {
        let h = self.held.read().unwrap();
        if h.chain.is_empty() {
            return None;
        }
        Some(RootChain { certs: h.chain.clone(), ..Default::default() })
    }

    /// The newest root cert held.
    pub fn root(&self) -> Option<RootCert> {
        self.held.read().unwrap().root.clone()
    }

    pub fn root_version(&self) -> u64 {
        self.held.read().unwrap().root.as_ref().map_or(0, |r| r.version)
    }

    /// Whether key_id is one of the owner's current root keys.
    pub fn has_root_key(&self, key_id: &str) -> bool {
        self.held.read().unwrap().root_keys.contains_key(key_id)
    }

    /// Verifies c against the anchor and adopts it if it extends the chain
    /// held. A chain the held one extends (or equals) is accepted without
    /// change; one that differs from it at some version is a fork, refused.
    /// Reports whether the chain changed.
    pub fn accept_root_chain(&self, c: &RootChain) -> Result<bool, Error> {
        let certs = &c.certs;
        let (held_len, last, keys) = {
            let h = self.held.read().unwrap();
            for (i, (a, b)) in h.chain.iter().zip(certs.iter()).enumerate() {
                if a.body != b.body {
                    return Err(Error::new(format!("conflicting root cert v{}", i + 1)));
                }
                if a != b {
                    return Err(Error::new(format!("tampered root cert v{}", i + 1)));
                }
            }
            if certs.len() <= h.chain.len() {
                if certs.is_empty() {
                    return Err(Error::new("empty root chain"));
                }
                return Ok(false);
            }
            (h.chain.len(), h.root.clone(), h.root_keys.clone())
        };
        let (rc, new_keys) = verify_chain(&self.owner_id, last.as_ref(), &keys, &certs[held_len..])?;
        let mut h = self.held.write().unwrap();
        for (i, (a, b)) in h.chain.iter().zip(certs.iter()).enumerate() {
            if a.body != b.body {
                return Err(Error::new(format!("conflicting root cert v{}", i + 1)));
            }
        }
        if certs.len() <= h.chain.len() {
            return Ok(false);
        }
        let from = h.chain.len();
        h.chain.extend(certs[from..].iter().cloned());
        h.root = Some(rc);
        h.root_keys = new_keys;
        Ok(true)
    }

    fn verify_by_root<M: Message + MessageName>(&self, s: &Signed) -> Result<M, Error> {
        let pub_key = self.held.read().unwrap().root_keys.get(&s.signer_key_id).copied();
        match pub_key {
            Some(k) => verify_with::<M>(s, &k),
            None => Err(Error::new("not signed by a current owner root key")),
        }
    }

    /// Checks that s is signed by a current root key, and parses its body.
    pub fn verify_root_signed<M: Message + MessageName>(&self, s: &Signed) -> Result<M, Error> {
        self.verify_by_root(s)
    }

    pub fn verify_machine_cert(&self, s: &Signed) -> Result<(MachineCert, PublicKey), Error> {
        let nc: MachineCert = self.verify_by_root(s).map_err(|e| e.wrap("machine cert"))?;
        if nc.owner_id != self.owner_id {
            return Err(Error::new("machine cert: wrong owner"));
        }
        let pub_key = parse_public_key(&nc.machine_public_key)?;
        if nc.machine_id != machine_id(&nc.machine_public_key) {
            return Err(Error::new("machine cert: machine id does not match key"));
        }
        Ok((nc, pub_key))
    }

    /// A grant's root signature, owner, and client key and id, without its
    /// validity window.
    pub fn verify_grant_crypto(&self, s: &Signed) -> Result<(Grant, PublicKey), Error> {
        let g: Grant = self.verify_by_root(s).map_err(|e| e.wrap("grant"))?;
        if g.owner_id != self.owner_id {
            return Err(Error::new("grant: wrong owner"));
        }
        let pub_key = parse_public_key(&g.client_public_key)?;
        if g.client_id != client_id(&g.client_public_key) {
            return Err(Error::new("grant: client id does not match key"));
        }
        Ok((g, pub_key))
    }

    pub fn verify_grant(&self, s: &Signed, now: SystemTime) -> Result<(Grant, PublicKey), Error> {
        let (g, pub_key) = self.verify_grant_crypto(s)?;
        let now = nanos_of(now);
        if let Some(nb) = g.not_before.as_option()
            && now + SKEW < ts_nanos(nb)
        {
            return Err(Error::new("grant: not yet valid"));
        }
        match g.expires_at.as_option() {
            Some(exp) if now - SKEW <= ts_nanos(exp) => Ok((g, pub_key)),
            _ => Err(Error::new("grant: expired")),
        }
    }

    pub fn verify_device_cert(&self, s: &Signed) -> Result<(OwnerDeviceCert, PublicKey), Error> {
        let d: OwnerDeviceCert = self.verify_by_root(s).map_err(|e| e.wrap("device cert"))?;
        if d.owner_id != self.owner_id {
            return Err(Error::new("device cert: wrong owner"));
        }
        let pub_key = parse_public_key(&d.device_public_key)?;
        Ok((d, pub_key))
    }

    pub fn verify_admin_command(&self, s: &Signed, machine_id: &str, now: SystemTime) -> Result<AdminCommand, Error> {
        let c: AdminCommand = self.verify_by_root(s).map_err(|e| e.wrap("admin command"))?;
        if c.owner_id != self.owner_id || c.target_machine_id != machine_id {
            return Err(Error::new("admin command: wrong owner or target"));
        }
        match c.expires_at.as_option() {
            Some(exp) if nanos_of(now) <= ts_nanos(exp) => Ok(c),
            _ => Err(Error::new("admin command: expired")),
        }
    }

    /// The owner's order to erase everything, signed by a current root key.
    pub fn verify_erase_order(&self, s: &Signed) -> Result<EraseOrder, Error> {
        let o: EraseOrder = self.verify_by_root(s).map_err(|e| e.wrap("erase order"))?;
        if o.owner_id != self.owner_id || o.erase_id.is_empty() {
            return Err(Error::new("erase order: wrong owner"));
        }
        Ok(o)
    }

    /// Adopts a longer root chain carried in c, then verifies the subject
    /// credential against the current root keys.
    pub fn verify_credentials(&self, c: &Credentials, now: SystemTime) -> Result<Subject, Error> {
        if let Some(rc) = c.root_chain.as_option() {
            self.accept_root_chain(rc)?;
        }
        match &c.subject {
            Some(CredSubject::MachineCert(s)) => {
                let (nc, pub_key) = self.verify_machine_cert(s)?;
                Ok(Subject {
                    kind: SubjectKind::Machine,
                    id: nc.machine_id.clone(),
                    public_key: pub_key,
                    signer_key_id: s.signer_key_id.clone(),
                    machine: Some(nc),
                    machine_name: c.machine_name.clone(),
                    grant: None,
                    device: None,
                })
            }
            Some(CredSubject::Grant(s)) => {
                let (g, pub_key) = self.verify_grant(s, now)?;
                Ok(Subject {
                    kind: SubjectKind::Client,
                    id: g.client_id.clone(),
                    public_key: pub_key,
                    signer_key_id: s.signer_key_id.clone(),
                    machine: None,
                    machine_name: String::new(),
                    grant: Some(g),
                    device: None,
                })
            }
            Some(CredSubject::DeviceCert(s)) => {
                let (d, pub_key) = self.verify_device_cert(s)?;
                Ok(Subject {
                    kind: SubjectKind::OwnerDevice,
                    id: d.owner_id.clone(),
                    public_key: pub_key,
                    signer_key_id: s.signer_key_id.clone(),
                    machine: None,
                    machine_name: String::new(),
                    grant: None,
                    device: Some(d),
                })
            }
            None => Err(Error::new("credentials carry no subject")),
        }
    }
}

/// The owner a root chain names, unverified ("" if none).
pub fn chain_owner(c: &RootChain) -> String {
    match c.certs.first().map(unverified::<RootCert>) {
        Some(Ok(rc)) => rc.owner_id,
        _ => String::new(),
    }
}

/// Checks a whole chain against an owner id and returns its newest cert.
pub fn verify_root_chain(c: &RootChain, owner_id: &str) -> Result<RootCert, Error> {
    if c.certs.is_empty() {
        return Err(Error::new("empty root chain"));
    }
    verify_chain(owner_id, None, &HashMap::new(), &c.certs).map(|(rc, _)| rc)
}

/// Verifies certs following prev (None: certs start at version 1), whose
/// root keys are prev_keys; returns the last cert and its keys.
fn verify_chain(
    owner: &str,
    prev: Option<&RootCert>,
    prev_keys: &HashMap<String, PublicKey>,
    certs: &[Signed],
) -> Result<(RootCert, HashMap<String, PublicKey>), Error> {
    let mut prev = prev.cloned();
    let mut prev_keys = prev_keys.clone();
    for s in certs {
        let rc = RootCert::decode_from_slice(&s.body)?;
        if rc.owner_id != owner {
            return Err(Error::new("root cert is for a different owner"));
        }
        let mut keys = HashMap::new();
        for rk in &rc.root_keys {
            let pub_key = parse_public_key(&rk.public_key).map_err(|e| e.wrap("root key"))?;
            keys.insert(key_id(&pub_key), pub_key);
        }
        if keys.is_empty() || keys.len() != rc.root_keys.len() {
            return Err(Error::new("root cert needs distinct root keys"));
        }
        let signers = match &prev {
            None => {
                if rc.version != 1 || rc.root_keys.len() != 1 || owner_id(&rc.root_keys[0].public_key) != owner {
                    return Err(Error::new("root cert v1 must list the one key the owner id names"));
                }
                &keys
            }
            Some(p) => {
                if rc.version != p.version + 1 {
                    return Err(Error::new(format!("root cert v{} does not follow v{}", rc.version, p.version)));
                }
                &prev_keys
            }
        };
        let Some(pub_key) = signers.get(&s.signer_key_id).copied() else {
            return Err(Error::new(format!(
                "root cert v{} is not signed by a device of v{}",
                rc.version,
                rc.version.wrapping_sub(1)
            )));
        };
        let rc: RootCert = verify_with(s, &pub_key).map_err(|e| e.wrap(&format!("root cert v{}", rc.version)))?;
        prev = Some(rc);
        prev_keys = keys;
    }
    Ok((prev.expect("certs is not empty"), prev_keys))
}

/// Says, with key s, that subject (the id the owner knows it by) got the
/// erase order erase_id and is erasing. A trusted device passes its device
/// cert, which ties s to its root key.
pub fn sign_erase_ack(
    erase_id: &str,
    subject: &str,
    device_cert: Option<Signed>,
    s: &impl Signer,
) -> Result<Signed, Error> {
    let mut ack = EraseAck {
        erase_id: erase_id.to_string(),
        public_key: marshal_public_key(&s.public()),
        subject: subject.to_string(),
        ..Default::default()
    };
    if let Some(dc) = device_cert {
        ack.device_cert = buffa::MessageField::some(dc);
    }
    sign(&ack, s)
}

/// Checks an ack against the key it carries: its subject is named by that
/// key (a machine's or an agent's id) or, for a trusted device, by its
/// device cert, which trust (the erased owner's; None: none) verifies.
pub fn verify_erase_ack(s: &Signed, trust: Option<&Trust>) -> Result<EraseAck, Error> {
    let (a, _) = self_signed::<EraseAck>(s, |a| &a.public_key).map_err(|e| e.wrap("erase ack"))?;
    let Some(dc) = a.device_cert.as_option() else {
        if a.subject != machine_id(&a.public_key) && a.subject != client_id(&a.public_key) {
            return Err(Error::new("erase ack: its subject is not named by its key"));
        }
        return Ok(a);
    };
    let Some(trust) = trust else {
        return Err(Error::new("erase ack: no owner to verify its device cert against"));
    };
    match trust.verify_device_cert(dc) {
        Ok((_, pub_key)) if marshal_public_key(&pub_key) == a.public_key => {}
        Ok(_) => return Err(Error::new("erase ack: its device cert does not name its key (<nil>)")),
        Err(e) => return Err(Error::new(format!("erase ack: its device cert does not name its key ({e})"))),
    }
    if dc.signer_key_id != a.subject && fingerprint(&a.public_key) != a.subject {
        return Err(Error::new("erase ack: its subject is neither its device key nor the root key of its device cert"));
    }
    Ok(a)
}

/// Whether a grant's scope list ("*": all) holds v.
pub fn allows(scope: &[String], v: &str) -> bool {
    scope.iter().any(|s| s == "*" || s == v)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::SoftwareKey;
    use crate::pb::RootKey;
    use buffa::MessageField;

    /// An owner's chain at v1: the one root key.
    fn owner() -> (SoftwareKey, String, RootChain) {
        let k = SoftwareKey::generate();
        let id = owner_id(&marshal_public_key(&k.public()));
        let v1 = root_cert(&id, 1, &[&k], &k);
        (k, id, RootChain { certs: vec![v1], ..Default::default() })
    }

    fn root_cert(owner: &str, version: u64, keys: &[&SoftwareKey], by: &SoftwareKey) -> Signed {
        let root_keys = keys
            .iter()
            .map(|k| RootKey { public_key: marshal_public_key(&k.public()), ..Default::default() })
            .collect();
        sign(&RootCert { owner_id: owner.into(), version, root_keys, ..Default::default() }, by).unwrap()
    }

    fn trust(id: &str, c: &RootChain) -> Trust {
        let t = Trust::new(id);
        assert!(t.accept_root_chain(c).unwrap());
        t
    }

    #[test]
    fn a_tampered_prefix_is_refused_and_the_same_chain_taken_at_once() {
        let (first, id, v1) = owner();
        let t = trust(&id, &v1);
        let second = SoftwareKey::generate();
        let mut v2 = v1.clone();
        v2.certs.push(root_cert(&id, 2, &[&first, &second], &first));

        // The held cert's body with another signature.
        let mut poisoned = v2.clone();
        poisoned.certs[0].signature[0] ^= 0xff;
        assert_eq!(t.accept_root_chain(&poisoned).unwrap_err().to_string(), "tampered root cert v1");
        assert_eq!(t.root_version(), 1);
        verify_root_chain(&t.root_chain().unwrap(), &id).unwrap();

        // A clone adopts v2 without the original.
        assert!(t.clone().accept_root_chain(&v2).unwrap());
        assert_eq!(t.root_version(), 1);

        let changed: usize = std::thread::scope(|s| {
            let all: Vec<_> = (0..8).map(|_| s.spawn(|| t.accept_root_chain(&v2).unwrap())).collect();
            all.into_iter().map(|h| h.join().unwrap() as usize).sum()
        });
        assert_eq!((changed, t.root_version()), (1, 2));
        verify_root_chain(&t.root_chain().unwrap(), &id).unwrap();
    }

    #[test]
    fn a_grant_an_attacker_signed_or_changed_is_refused() {
        let (first, id, v1) = owner();
        let t = trust(&id, &v1);
        let client = marshal_public_key(&SoftwareKey::generate().public());
        let g = Grant {
            owner_id: id.clone(),
            client_id: client_id(&client),
            client_public_key: client,
            expires_at: MessageField::some(Timestamp { seconds: NO_EXPIRY_UNIX, ..Default::default() }),
            ..Default::default()
        };
        let now = SystemTime::now();
        let mut good = sign(&g, &first).unwrap();
        t.verify_grant(&good, now).unwrap();
        assert!(t.verify_grant(&sign(&g, &SoftwareKey::generate()).unwrap(), now).is_err());
        let hour_ago = nanos_of(now) / 1_000_000_000 - 3600;
        let expired = MessageField::some(Timestamp { seconds: hour_ago as i64, ..Default::default() });
        let expired = Grant { expires_at: expired, ..g.clone() };
        assert!(t.verify_grant(&sign(&expired, &first).unwrap(), now).is_err());
        let anothers = Grant { client_id: client_id(b"another key"), ..g.clone() };
        assert!(t.verify_grant(&sign(&anothers, &first).unwrap(), now).is_err());
        *good.body.last_mut().unwrap() ^= 1;
        assert!(t.verify_grant(&good, now).is_err());
    }

    #[test]
    fn an_erase_order_and_its_acks_count_only_from_whom_they_name() {
        let (first, id, mut chain) = owner();
        let (second, stranger) = (SoftwareKey::generate(), SoftwareKey::generate());
        chain.certs.push(root_cert(&id, 2, &[&first, &second], &first));
        let t = trust(&id, &chain);
        let order = |owner: &str, erase: &str, by: &SoftwareKey| {
            sign(&EraseOrder { owner_id: owner.into(), erase_id: erase.into(), ..Default::default() }, by).unwrap()
        };
        assert_eq!(t.verify_erase_order(&order(&id, "e1", &second)).unwrap().erase_id, "e1");
        let (other, other_id, _) = owner();
        for (why, s) in [
            ("signed by a stranger", order(&id, "e1", &stranger)),
            ("for another owner", order(&other_id, "e1", &first)),
            ("without an erase id", order(&id, "", &first)),
            ("of another owner's key", order(&id, "e1", &other)),
        ] {
            assert!(t.verify_erase_order(&s).is_err(), "an order {why} verified");
        }

        // A machine or an agent acks with its own key.
        let spki = marshal_public_key(&stranger.public());
        for subject in [machine_id(&spki), client_id(&spki)] {
            let a = verify_erase_ack(&sign_erase_ack("e1", &subject, None, &stranger).unwrap(), None).unwrap();
            assert_eq!((a.erase_id, a.subject), ("e1".into(), subject));
        }
        for subject in [machine_id(&marshal_public_key(&second.public())), key_id(&stranger.public())] {
            let ack = sign_erase_ack("e1", &subject, None, &stranger).unwrap();
            assert!(verify_erase_ack(&ack, Some(&t)).is_err(), "an ack for {subject} verified");
        }

        // A trusted device acks with its device key, which its device cert,
        // signed by its root key, names.
        let device = SoftwareKey::generate();
        let cert = |by: &SoftwareKey| {
            let d = OwnerDeviceCert {
                owner_id: id.clone(),
                device_public_key: marshal_public_key(&device.public()),
                ..Default::default()
            };
            sign(&d, by).unwrap()
        };
        let ack = |root: &SoftwareKey, cert: Signed, by: &SoftwareKey| {
            sign_erase_ack("e1", &key_id(&root.public()), Some(cert), by).unwrap()
        };
        let good = ack(&second, cert(&second), &device);
        assert_eq!(verify_erase_ack(&good, Some(&t)).unwrap().subject, key_id(&second.public()));
        for (why, a) in [
            ("for another root key", ack(&first, cert(&second), &device)),
            ("by another key", ack(&second, cert(&second), &stranger)),
            ("with a stranger's cert", ack(&stranger, cert(&stranger), &device)),
        ] {
            assert!(verify_erase_ack(&a, Some(&t)).is_err(), "a device's ack {why} verified");
        }
        assert!(verify_erase_ack(&good, None).is_err(), "a device's ack verified without its owner");
    }
}
