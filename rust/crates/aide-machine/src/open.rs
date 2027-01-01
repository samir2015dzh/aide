//! `Open`, its state, its name and its owner, and the parts
//! a machine needs to open and leave (`Retire`, `Unpair`,
//! `Adopt`, `gone`).

use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

use aide_base::legacy;
use aide_identity::pb::__buffa::oneof::credentials::Subject as CredSubject;
use aide_identity::pb::{Credentials, RevocationList, RootChain, Signed};
use aide_identity::{SoftwareKey, Trust};
use buffa::MessageField;

use crate::audit::AuditRecord;
use crate::grants::K_GRANTS;
use crate::machine::{Config, Machine, STORE_NAME};
use crate::sessions::PrincipalKind;
use crate::store::Store;
use crate::{Result, plain};

// The machine's keys in the store.
pub(crate) const K_OWNER_ID: &str = "owner_id";
pub(crate) const K_RELAY_URL: &str = "relay_url";
pub(crate) const K_ROOT_CHAIN: &str = "root_chain";
pub(crate) const K_MACHINE_CERT: &str = "machine_cert";
pub(crate) const K_REVOCATIONS: &str = "revocations";
pub(crate) const K_PAUSED: &str = "paused";
pub(crate) const K_NAME: &str = "name";

/// `KeyPath`: where the machine's key is.
pub fn key_path(data_dir: &Path) -> PathBuf {
    data_dir.join("keys").join("machine.key")
}

/// `keepStore`: renames the database of a machine from before the rename
/// (aide-base's legacy) to aided.db while there is none of that name: its
/// sessions, settings and agents go on. The database itself goes last, so
/// that a rename cut short is done again at the next start.
pub(crate) fn keep_store(data_dir: &Path) -> Result<()> {
    let old = data_dir.join(format!("{}.db", legacy::DAEMON));
    let now = data_dir.join(STORE_NAME);
    if now.exists() || !old.exists() {
        return Ok(());
    }
    for ext in ["-wal", "-shm", ""] {
        let from = PathBuf::from(format!("{}{ext}", old.display()));
        let to = PathBuf::from(format!("{}{ext}", now.display()));
        if let Err(e) = std::fs::rename(&from, &to)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            return Err(plain(format!(
                "the machine's database from before the rename: rename {} {}: {}",
                from.display(),
                to.display(),
                aide_base::gofile::errno_text(&e)
            )));
        }
    }
    Ok(())
}

static NAME_RE: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new("[^a-z0-9-]+").unwrap());

/// `SanitizeName`: s as a machine name: lowercase letters, digits and '-',
/// at most 63 bytes ("machine" if nothing is left).
pub fn sanitize_name(s: &str) -> String {
    let s = clean_name(s);
    if s.is_empty() { "machine".into() } else { s }
}

/// `CleanName`: SanitizeName without the fallback: "" when nothing is left
/// (a name all Chinese, say), which a rename refuses.
pub fn clean_name(s: &str) -> String {
    let lower = s.trim().to_lowercase();
    let s = lower.strip_suffix(".local").unwrap_or(&lower);
    let s = NAME_RE.replace_all(s, "-");
    let mut s = s.trim_matches('-').to_string();
    if s.len() > 63 {
        s = s[..63].trim_matches('-').to_string();
    }
    s
}

/// `gone`: err is the relay refusing a machine it no longer counts as its
/// owner's (the relay's admission errors).
pub(crate) fn gone(err: Option<&aide_peer::Error>) -> bool {
    let Some(e) = err.filter(|e| e.is_admission()) else { return false };
    let msg = e.to_string();
    [
        "machine removed",
        "unknown or removed machine",
        "no longer serves this device's owner",
        "does not serve that owner",
    ]
    .iter()
    .any(|s| msg.contains(s))
}

impl Machine {
    /// `Open`: the machine of cfg.data_dir, its key made if it has none.
    /// The data folder is this process's until it is closed.
    pub fn open(cfg: Config) -> Result<Arc<Machine>> {
        let lock = aide_base::flock::acquire(&cfg.data_dir).map_err(|e| plain(e.to_string()))?;
        keep_store(&cfg.data_dir)?;
        let st = Arc::new(Store::open(&cfg.data_dir.join(STORE_NAME))?);
        let key = SoftwareKey::load_or_create(&key_path(&cfg.data_dir)).map_err(|e| plain(e.to_string()))?;
        let machine_id =
            aide_identity::machine_id(&aide_identity::marshal_public_key(&aide_identity::Signer::public(&key)));
        let n = Machine::build(cfg, st, key, machine_id);
        *n.lock.lock().unwrap() = Some(lock);
        n.audit.open(&n.cfg.data_dir.join("audit"), Some(n.key.clone()))?;
        n.load_custom_agents();
        n.load_state()?;
        if n.cfg.claude_usage {
            // M4.2: the plan usage, read in the background (claudeusage.rs).
            *n.m4_2.sources.lock().unwrap() = crate::claudeusage::Sources::real(n.log.clone());
            n.load_usage_sources();
        }
        let n = n.shared();
        n.load_quota_resumes(); // M4.1: they wait again
        if let Some(h) = &n.cfg.dsh_native {
            h.set(&n);
        }
        Ok(n)
    }

    /// `loadState`: what the store keeps of the machine's settings and its
    /// owner. The other batches' parts of it (hidden, paused agents,
    /// categories, accounts, Her) come with them.
    pub(crate) fn load_state(&self) -> Result<()> {
        self.load_defaults();
        self.load_agent_settings(); // M2.6: hidden, paused, filed as, client names
        self.load_agent_kickoff_packs();
        self.load_agent_accounts(); // M4.2
        self.load_quota_warmup(); // M4.1
        self.load_keep_awake();
        self.forget_her(); // M3.7
        let owner = self.st.get(K_OWNER_ID).ok().flatten().unwrap_or_default();
        let relay = self.st.get(K_RELAY_URL).ok().flatten().unwrap_or_default();
        let owner = String::from_utf8_lossy(&owner).into_owned();
        {
            let mut c = self.mu.lock().unwrap();
            c.owner_id = owner.clone();
            c.relay_url = String::from_utf8_lossy(&relay).into_owned();
            c.revocations = RevocationList::default();
        }
        if owner.is_empty() {
            return Ok(());
        }
        let trust = Arc::new(Trust::new(owner));
        let mut rc = RootChain::default();
        match self.st.get_proto(K_ROOT_CHAIN, &mut rc) {
            Ok(true) => {}
            Ok(false) => return Err(plain("stored root chain missing: <nil>")),
            Err(e) => return Err(plain(format!("stored root chain missing: {}", crate::go_text(&e)))),
        }
        trust.accept_root_chain(&rc).map_err(|e| plain(format!("stored root chain: {e}")))?;
        let mut nc = Signed::default();
        let cert = match self.st.get_proto(K_MACHINE_CERT, &mut nc) {
            Ok(true) if trust.verify_machine_cert(&nc).is_ok() => Some(nc),
            _ => None,
        };
        let name = self.st.get(K_NAME).ok().flatten().unwrap_or_default();
        let mut rev = RevocationList::default();
        let rev = match self.st.get_proto(K_REVOCATIONS, &mut rev) {
            Ok(true) => rev,
            _ => RevocationList::default(),
        };
        let paused = self.st.get(K_PAUSED).ok().flatten().unwrap_or_default();
        {
            let mut c = self.mu.lock().unwrap();
            c.trust = Some(trust);
            c.machine_cert = cert;
            if !name.is_empty() {
                c.machine_name = String::from_utf8_lossy(&name).into_owned();
            }
            c.revocations = rev;
            c.paused = paused == b"1";
        }
        self.load_grants();
        Ok(())
    }

    /// `SetName`: the name it reports and presents to agents on their
    /// end-to-end connections. An agent holds the machine to the name it
    /// presented when the connection was made, so the agents' connections
    /// made under another name are closed.
    pub fn set_name(&self, name: &str) -> Result<()> {
        let name = sanitize_name(name);
        self.st.set(K_NAME, name.as_bytes())?;
        let close: Vec<_> = {
            let mut c = self.mu.lock().unwrap();
            let renamed = c.machine_name != name;
            c.machine_name = name;
            if !renamed {
                return Ok(());
            }
            c.tunnels.values().filter(|t| t.principal.kind == PrincipalKind::Client).map(|t| t.close.clone()).collect()
        };
        for t in close {
            t.cancel();
        }
        Ok(())
    }

    /// `Paired`: it has its owner's cert.
    pub fn paired(&self) -> bool {
        self.mu.lock().unwrap().machine_cert.is_some()
    }

    /// `isPaused`.
    pub(crate) fn is_paused(&self) -> bool {
        self.mu.lock().unwrap().paused
    }

    /// `Connected`: to its relay, now.
    pub fn connected(&self) -> bool {
        self.mu.lock().unwrap().connected
    }

    /// `Refused`: the relay refused this machine the last time it
    /// connected because it is no longer its owner's.
    pub fn refused(&self) -> bool {
        self.mu.lock().unwrap().refused
    }

    /// `RelayURL`.
    pub fn relay_url(&self) -> String {
        self.mu.lock().unwrap().relay_url.clone()
    }

    /// `PublicKeySPKI`: the machine's public key (PKIX DER).
    pub fn public_key_spki(&self) -> Vec<u8> {
        aide_identity::marshal_public_key(&aide_identity::Signer::public(&self.key))
    }

    /// `credentials`: what the machine presents to the relay and its
    /// peers.
    pub(crate) fn credentials(&self) -> Credentials {
        let c = self.mu.lock().unwrap();
        Credentials {
            root_chain: c.trust.as_ref().and_then(|t| t.root_chain()).map(MessageField::some).unwrap_or_default(),
            machine_name: c.machine_name.clone(),
            subject: Some(CredSubject::MachineCert(Box::new(c.machine_cert.clone().unwrap_or_default()))),
            ..Default::default()
        }
    }

    /// `Unpair`: forgets the owner, so the machine can pair again; its key,
    /// projects and sessions stay.
    pub fn unpair(&self) -> Result<()> {
        for k in [K_OWNER_ID, K_RELAY_URL, K_MACHINE_CERT, K_GRANTS] {
            self.st.set(k, b"")?;
        }
        {
            let mut c = self.mu.lock().unwrap();
            c.owner_id.clear();
            c.relay_url.clear();
            c.trust = None;
            c.machine_cert = None;
            c.refused = false;
            c.grants.clear();
        }
        self.audit_log(AuditRecord { kind: "unpaired".into(), ..Default::default() });
        Ok(())
    }

    /// `Adopt`: a longer root chain and a newer cert for this machine's
    /// key, issued by one of the owner's devices in this process, without
    /// waiting for the relay to pass them on.
    pub fn adopt(&self, chain: &RootChain, cert: &Signed) {
        self.accept_root_chain(chain);
        self.accept_machine_cert(cert);
    }
}

/// `Retire`: forgets the owner of the machine in cfg.data_dir (which must
/// not be running) and retires its key: it comes back under a new key, so
/// a new machine id, with its projects and sessions. The old key stays in
/// keys/retired, for the audit log's checkpoints it signed.
pub fn retire(cfg: Config) -> Result<()> {
    let data_dir = cfg.data_dir.clone();
    let n = Machine::open(cfg)?;
    let old = n.machine_id.clone();
    let r = n.unpair();
    if r.is_ok() {
        n.audit_log(AuditRecord {
            kind: "retired".into(),
            subject: old.clone(),
            detail: "the machine key is replaced; this machine gets a new id".into(),
            ..Default::default()
        });
    }
    n.close();
    r?;
    let key = key_path(&data_dir);
    let dir = key.parent().map(|p| p.join("retired")).unwrap_or_default();
    aide_base::gofile::mkdir_all(&dir, 0o700).map_err(|e| plain(e.to_string()))?;
    std::fs::rename(&key, dir.join(format!("{old}.key"))).map_err(|e| plain(e.to_string()))
}

#[cfg(test)]
pub(crate) mod tests;
