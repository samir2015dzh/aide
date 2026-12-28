//! `erase.go`: erasing everything on a trusted device
//! (docs/erase-everything.md). The device that starts it signs the order
//! and keeps running until FinishErase, to show the others acking; any
//! other device of the owner erases itself when the relay refuses it and
//! shows it the order.
//!
//! Also what the owner needs of `internal/machine`'s erase.go
//! (`ErrErased`, `AckErase`, `RemoveExcept`, `KeyPath`). Erasing this
//! device's own machine goes through its host (`MachineHost::erase_her`,
//! `MachineHost::erase`): the machine does it.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use aide_identity::pb::{EraseOrder, OwnerDeviceCert, Signed};
use aide_identity::{Signer, SoftwareKey};
use aide_proto::aide::local::v1::{EraseItem, EraseStatusResponse, Erased};
use aide_proto::aide::relay::v1::{AckEraseRequest, EraseOwnerRequest, GetInfoRequest, GetInfoResponse};
use buffa::{Message as _, MessageField};
use connectrpc::ErrorCode;
use rand_core::RngCore as _;

use crate::login::{Unsigned, now_ts};
use crate::owner::{K_ERASED, Owner};
use crate::profiles::Device;
use crate::relay::Public;
use crate::{Error, Result, go_text, plain};

/// `machine.ErrErased`: what a machine's run ends with once the owner's
/// erase order came (`MachineEnd::Erased`), and what an agent says.
pub const ERR_ERASED: &str = "the owner erased everything";

/// `finishAfter`: when the device that erased everything erases itself if
/// the app did not ask it to (FinishErase) by then.
pub(crate) const FINISH_AFTER: Duration = Duration::from_secs(2 * 60);

/// `eraseRun`: an erase this device started: what there was, and the id
/// each acks as. `seq` tells runs apart (Go compares the pointers).
#[derive(Clone, Default)]
pub(crate) struct EraseRun {
    pub id: String,
    pub items: Vec<EraseItem>,
    pub subjects: Vec<String>,
    pub seq: u64,
}

/// `machine.KeyPath`: a machine's key in its data directory.
pub(crate) fn machine_key_path(data_dir: &Path) -> PathBuf {
    data_dir.join("keys").join("machine.key")
}

/// `machine.AckErase` tells the relay (its public service), with key, that
/// subject (the id the owner knows it by) is erasing for order erase_id; a
/// trusted device passes its device cert. Callers go on erasing when it
/// fails.
pub(crate) async fn ack_erase(
    public: &Public,
    erase_id: &str,
    subject: &str,
    device_cert: Option<Signed>,
    key: &impl Signer,
) -> Result<()> {
    let ack = aide_identity::sign_erase_ack(erase_id, subject, device_cert, key).map_err(plain)?;
    let req = AckEraseRequest { ack: MessageField::some(ack), ..Default::default() };
    match tokio::time::timeout(Duration::from_secs(10), public.ack_erase(req)).await {
        Ok(r) => r.map(|_| ()),
        Err(_) => Err(Error::new(ErrorCode::DeadlineExceeded, "context deadline exceeded")),
    }
}

/// `machine.RemoveExcept` removes everything in dir but the paths in keep.
pub(crate) fn remove_except(dir: &Path, keep: &[PathBuf]) -> std::io::Result<()> {
    let entries = match std::fs::read_dir(dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        r => r?,
    };
    for e in entries {
        let path = dir.join(e?.file_name());
        if keep.contains(&path) {
            continue;
        }
        if keep.iter().any(|k| k.starts_with(&path)) {
            remove_except(&path, keep)?;
            continue;
        }
        let meta = std::fs::symlink_metadata(&path)?;
        if meta.is_dir() {
            std::fs::remove_dir_all(&path)?;
        } else {
            std::fs::remove_file(&path)?;
        }
    }
    Ok(())
}

/// Sixteen random bytes in hex (`rand.Read`, `hex.EncodeToString`).
fn random_id() -> String {
    let mut b = [0u8; 16];
    rand_core::OsRng.fill_bytes(&mut b);
    b.iter().map(|x| format!("{x:02x}")).collect()
}

impl Owner {
    /// `EraseEverything` signs the owner's erase order and hands it to the
    /// relay, which forgets the owner and refuses every device, machine
    /// and agent of it from then on.
    pub async fn erase_everything(self: &Arc<Self>) -> Result<String> {
        self.require_init()?;
        if self.state.lock().unwrap().erasing.is_some() {
            return Err(Error::new(ErrorCode::FailedPrecondition, "this device is already erasing everything"));
        }
        let mut run = self.erase_items().await?;
        run.id = random_id();
        run.seq = crate::relay::next_id();
        let (owner_id, by) = {
            let s = self.state.lock().unwrap();
            let dc = s
                .device_cert
                .as_ref()
                .and_then(|c| aide_identity::unverified::<OwnerDeviceCert>(c).ok())
                .unwrap_or_default();
            (s.owner_id.clone(), dc.label)
        };
        let order = EraseOrder {
            owner_id,
            erase_id: run.id.clone(),
            issued_at: MessageField::some(now_ts()),
            by,
            ..Default::default()
        };
        let signed = self.sign_root(&[Unsigned::of(&order)]).await?;
        let (ctl, _) = self.control().await?;
        self.state.lock().unwrap().erasing = Some(run.clone());
        let req = EraseOwnerRequest { order: MessageField::some(signed[0].clone()), ..Default::default() };
        if let Err(e) = ctl.erase_owner(req).await {
            let mut s = self.state.lock().unwrap();
            if s.erasing.as_ref().is_some_and(|r| r.seq == run.seq) {
                s.erasing = None;
            }
            return Err(e);
        }
        // The app calls FinishErase once the others had their moment; a
        // window closed meanwhile doesn't leave this device half erased.
        let o = self.clone();
        let (id, seq) = (run.id.clone(), run.seq);
        tokio::spawn(async move {
            tokio::time::sleep(FINISH_AFTER).await;
            let still = o.state.lock().unwrap().erasing.as_ref().is_some_and(|r| r.seq == seq);
            if still && let Some(f) = o.on_erase.get() {
                f(&o, &id, "");
            }
        });
        Ok(run.id)
    }

    /// `eraseItems` lists what an erase reaches: the trusted devices,
    /// machines and agents, with the id each acks as. A device's own
    /// machine is the device's: it erases with it.
    async fn erase_items(self: &Arc<Self>) -> Result<EraseRun> {
        let mut run = EraseRun::default();
        let mut add = |kind: &str, name: &str, subject: &str, this: bool, online: bool| {
            run.items.push(EraseItem {
                kind: kind.into(),
                name: name.into(),
                this_device: this,
                online,
                ..Default::default()
            });
            run.subjects.push(subject.into());
        };
        for d in &self.list_devices().await? {
            add("device", &d.label, &d.key_id, d.this_device, d.machine_online && !d.this_device);
        }
        for m in &self.machines().await? {
            if m.device_key_id.is_empty() {
                add("machine", &m.machine_name, &m.machine_id, false, m.online);
            }
        }
        for c in self.list_clients().await? {
            if !c.revoked {
                // A connector's key is the center's: ending its connection
                // with the owner is all there is to do, and it is done at
                // once.
                let subject = if c.custodian.is_empty() { c.client_id.as_str() } else { "" };
                add("agent", &c.label, subject, false, false);
            }
        }
        Ok(run)
    }

    /// `EraseStatus` says which of an erase's devices, machines and agents
    /// acked; without an erase id, what erasing everything would reach
    /// now.
    pub async fn erase_status(self: &Arc<Self>, erase_id: &str) -> Result<EraseStatusResponse> {
        if erase_id.is_empty() {
            self.require_init()?;
            let run = self.erase_items().await?;
            return Ok(EraseStatusResponse { items: run.items, ..Default::default() });
        }
        let (run, relay_url, owner_id) = {
            let s = self.state.lock().unwrap();
            (s.erasing.clone(), s.relay_url.clone(), s.owner_id.clone())
        };
        let Some(run) = run.filter(|r| r.id == erase_id) else {
            return Err(Error::new(ErrorCode::NotFound, "no erase in progress with this id"));
        };
        let mut acked = std::collections::HashSet::new();
        let req = GetInfoRequest { owner_id, ..Default::default() };
        if let Ok(info) = self.public_client(&relay_url).get_info(req).await {
            acked.extend(info.into_owned().erase_acks);
        }
        let mut res = EraseStatusResponse::default();
        for (it, subject) in run.items.iter().zip(&run.subjects) {
            let mut it = it.clone();
            it.done = !it.this_device && (subject.is_empty() || acked.contains(subject));
            res.items.push(it);
        }
        Ok(res)
    }

    /// `eraseOrder`: the erase order the relay holds for the owner, if it
    /// verifies.
    pub(crate) fn erase_order(&self, info: &GetInfoResponse) -> Option<EraseOrder> {
        let trust = self.state.lock().unwrap().trust.clone();
        let (Some(order), Some(trust)) = (info.erase_order.as_option(), trust) else {
            return None;
        };
        if let Some(rc) = info.root_chain.as_option() {
            let _ = trust.accept_root_chain(rc);
        }
        match trust.verify_erase_order(order) {
            Ok(o) => Some(o),
            Err(e) => {
                self.warn("an erase order that does not verify", &[("err", e.to_string())]);
                None
            }
        }
    }

    /// `deviceName` is the device that erased everything, by its name: as
    /// the order names it, else (an order from before accounts) the device
    /// whose root key signed it.
    pub(crate) fn device_name(&self, order: Option<&Signed>) -> String {
        let Some(order) = order else {
            return String::new();
        };
        if let Ok(eo) = aide_identity::unverified::<EraseOrder>(order)
            && !eo.by.is_empty()
        {
            return eo.by;
        }
        let trust = self.state.lock().unwrap().trust.clone();
        for k in trust.and_then(|t| t.root()).map(|r| r.root_keys).unwrap_or_default() {
            if let Ok(p) = aide_identity::parse_public_key(&k.public_key)
                && aide_identity::key_id(&p) == order.signer_key_id
            {
                return k.label;
            }
        }
        String::new()
    }

    /// `eraseData` erases what this profile keeps besides its directory:
    /// it acks (its device key, and its machine's), then has its machine
    /// erased. It returns the worktrees kept.
    pub(crate) async fn erase_data(&self, erase_id: &str, keep_dir: &Path) -> Vec<String> {
        let (relay_url, root_pub, device, cert) = {
            let s = self.state.lock().unwrap();
            (s.relay_url.clone(), s.root_pub, s.device.clone(), s.device_cert.clone())
        };
        let public = self.public_client(&relay_url);
        if !erase_id.is_empty()
            && let (Some(device), Some(root_pub)) = (device, root_pub)
            && let Err(e) = ack_erase(&public, erase_id, &aide_identity::key_id(&root_pub), cert, &*device).await
        {
            self.warn("telling the owner this device is erasing", &[("err", go_text(&e))]);
        }
        self.stop_local_machine().await;
        let cfg = self.local_machine_config();
        let mut kept = Vec::new();
        if let Ok(key) = SoftwareKey::load(&machine_key_path(&cfg.data_dir)) {
            if !erase_id.is_empty() {
                // "": the machine acked itself
                let subject = aide_identity::machine_id(&aide_identity::marshal_public_key(&key.public()));
                if let Err(e) = ack_erase(&public, erase_id, &subject, None, &key).await {
                    self.warn("telling the owner this device's machine is erasing", &[("err", go_text(&e))]);
                }
            }
            match &self.cfg.machine {
                Some(host) => {
                    if let Err(e) = host.erase_her(&cfg) {
                        self.warn("erasing Her's data on this device's machine", &[("err", go_text(&e))]);
                    }
                    match host.erase(&cfg, keep_dir) {
                        Ok(k) => kept = k,
                        Err(e) => self.warn("erasing this device's machine", &[("err", go_text(&e))]),
                    }
                }
                // No machine here to erase it (a device whose machine only
                // Go ran): its directory goes with the profile's, the
                // worktrees it made where they are.
                None => self.warn("erasing this device's machine", &[("err", "no machine on this device".into())]),
            }
        }
        self.close(); // Windows removes no file that is open
        kept
    }

    /// `setErased`.
    pub(crate) fn set_erased(&self, e: Erased) {
        let _ = self.st.set(K_ERASED, &e.encode_to_vec());
        self.state.lock().unwrap().erased = Some(e);
    }
}

impl Device {
    /// `EraseEverything` starts an erase on the current profile.
    pub async fn erase_everything(&self) -> Result<String> {
        self.owner().erase_everything().await
    }

    /// `FinishErase` erases this device after the others had their moment:
    /// the current profile goes, an empty one opens on its first run.
    pub async fn finish_erase(self: &Arc<Self>) -> Result<()> {
        let (id, o) = {
            let g = self.inner.lock().unwrap();
            (g.current.clone(), g.profiles[&g.current].clone())
        };
        let run = o.state.lock().unwrap().erasing.clone();
        let Some(run) = run else {
            return Err(Error::new(ErrorCode::FailedPrecondition, "no erase in progress"));
        };
        let mut pending = Vec::new();
        if let Ok(st) = o.erase_status(&run.id).await {
            for it in st.items {
                if !it.done && !it.this_device {
                    pending.push(it.name);
                }
            }
        }
        self.erase_profile(&id, &o, &run.id, pending, "").await
    }

    /// `erasedBy` erases profile o, whose owner erased everything from
    /// another device (or from this one, its FinishErase not asked in
    /// time). It goes on in the background, for a minute at most.
    pub(crate) fn erased_by(self: &Arc<Self>, o: &Arc<Owner>, erase_id: &str, by: &str) {
        let id = {
            let g = self.inner.lock().unwrap();
            g.profiles.iter().find(|(_, p)| Arc::ptr_eq(p, o)).map(|(id, _)| id.clone())
        };
        let Some(id) = id else {
            return;
        };
        let (d, o, erase_id, by) = (self.clone(), o.clone(), erase_id.to_string(), by.to_string());
        tokio::spawn(async move {
            let r = tokio::time::timeout(Duration::from_secs(60), d.erase_profile(&id, &o, &erase_id, Vec::new(), &by))
                .await
                .unwrap_or_else(|_| Err(Error::new(ErrorCode::DeadlineExceeded, "context deadline exceeded")));
            if let Err(e) = r {
                o.warn("erasing this device", &[("err", go_text(&e))]);
            }
        });
    }

    /// `eraseProfile` erases profile id: its data, then its directory. The
    /// current one is replaced by an empty profile, which says what was
    /// done.
    pub(crate) async fn erase_profile(
        self: &Arc<Self>,
        id: &str,
        o: &Arc<Owner>,
        erase_id: &str,
        pending: Vec<String>,
        by: &str,
    ) -> Result<()> {
        {
            let mut s = o.state.lock().unwrap();
            if s.wiping {
                return Ok(());
            }
            s.wiping = true;
        }
        let _life = self.life.lock().await;
        let current = self.inner.lock().unwrap().current == id;
        if current {
            self.stop().await;
        }
        // Worktrees with uncommitted changes are kept beside the profiles.
        let kept = o.erase_data(erase_id, &self.cfg.data_dir.join("kept-worktrees")).await;
        let dir = self.profiles_dir().join(id);
        let keep: Vec<PathBuf> = kept.iter().map(PathBuf::from).collect();
        if let Err(e) = remove_except(&dir, &keep) {
            o.warn("erasing this device's profile", &[("err", e.to_string())]);
        }
        let _ = std::fs::remove_dir(&dir); // left when a worktree could not be moved out
        let mut g = self.inner.lock().unwrap();
        g.profiles.remove(id);
        if !current {
            return Ok(());
        }
        let next = self.empty_profile(&mut g)?;
        g.profiles[&next].set_erased(Erased {
            erase_id: erase_id.to_string(),
            at: MessageField::some(now_ts()),
            pending,
            kept_worktrees: kept,
            by: by.to_string(),
            ..Default::default()
        });
        self.set_current(&mut g, &next)?;
        Self::start_locked(&mut g);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `RemoveExcept` keeps the paths named, and what leads to them, and
    /// removes the rest; a directory that is not there is no error.
    #[test]
    fn remove_except_keeps_what_it_names() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path();
        for p in ["a/keep/x", "a/drop/y", "b/z", "c"] {
            let p = d.join(p);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, b"1").unwrap();
        }
        remove_except(d, &[d.join("a/keep"), d.join("c")]).unwrap();
        let mut left = Vec::new();
        for e in walk(d) {
            left.push(e.strip_prefix(d).unwrap().to_string_lossy().replace('\\', "/"));
        }
        left.sort();
        assert_eq!(left, ["a", "a/keep", "a/keep/x", "c"]);
        remove_except(&d.join("nothing"), &[]).unwrap();
    }

    fn walk(d: &Path) -> Vec<PathBuf> {
        let mut out = Vec::new();
        for e in std::fs::read_dir(d).unwrap() {
            let p = e.unwrap().path();
            out.push(p.clone());
            if p.is_dir() {
                out.extend(walk(&p));
            }
        }
        out
    }
}
