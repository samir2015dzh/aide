//! `devices.go`: the owner's devices (docs/accounts.md §4): every device
//! that logged in with the account and password, and those set up before
//! accounts, whose root key the root cert lists. Any of them signs another
//! out.
//!
//! Here: keeping the root chain current, listing the devices and signing
//! another out, finding out whether the relay's refusal means this device
//! was signed out, and this device's own sign out, sign in and leaving.
//! The devices are listed from the replica's last poll.

use std::sync::Arc;
use std::time::Duration;

use aide_identity::pb::{RootCert, RootChain};
use aide_identity::{PublicKey, Signer, Trust};
use aide_proto::aide::local::v1::{Device as LocalDevice, RegisterPushRequest, RemoveDeviceResponse, SignInRequest};
use aide_proto::aide::machine::v1::ApplyAdminCommandRequest;
use aide_proto::aide::relay::v1::{
    DeviceEntry, GetInfoRequest, ListDevicesRequest, ListMachinesRequest, RemoveDeviceRequest,
};
use buffa::{Message as _, MessageField};
use connectrpc::ErrorCode;

use crate::login::Unsigned;
use crate::machines::{MACHINE_WITHIN, erase_her_command, her_erased};
use crate::owner::{K_ACCOUNT, K_DIRECT_ADDRS, K_OWNER_ID, K_ROOT_CHAIN, K_SIGNED_OUT, Owner};
use crate::relay::{Control, err_not_set_up};
use crate::{Error, Result, go_text, peer_err};

/// `hasKey`: whether the root cert lists the key spki.
pub(crate) fn has_key(rc: &RootCert, spki: &[u8]) -> bool {
    rc.root_keys.iter().any(|rk| rk.public_key == spki)
}

impl Owner {
    /// `adoptChain` keeps a longer root chain the relay handed over.
    pub(crate) fn adopt_chain(&self, c: Option<&RootChain>) {
        let trust = self.state.lock().unwrap().trust.clone();
        let (Some(c), Some(trust)) = (c, trust) else {
            return;
        };
        match trust.accept_root_chain(c) {
            Err(e) => self.warn("root chain from the relay refused", &[("err", e.to_string())]),
            Ok(true) => {
                if let Some(rc) = trust.root_chain() {
                    let _ = self.st.set(K_ROOT_CHAIN, &rc.encode_to_vec());
                }
            }
            Ok(false) => {}
        }
    }

    /// `latestChain` brings the root chain up to date before changing it.
    pub(crate) async fn latest_chain(self: &Arc<Self>) -> Result<Control> {
        let (ctl, _) = self.control().await?;
        let res = ctl.list_machines(ListMachinesRequest::default()).await?.into_owned();
        self.adopt_chain(res.root_chain.as_option());
        Ok(ctl)
    }

    /// `ListDevices` lists the owner's devices, with their own machines:
    /// this device first, then the others by name.
    pub async fn list_devices(self: &Arc<Self>) -> Result<Vec<LocalDevice>> {
        self.require_init()?;
        let machines = self.machines().await?; // the replica's poll brings the chain up to date too
        let s = self.rep_use().await?;
        let (entries, mut err) = {
            let st = self.rep.mu.lock().unwrap();
            match st.data(&s) {
                Some(d) => crate::replica::listed(&d.devices),
                None => (Vec::new(), None),
            }
        };
        if err.is_some() && crate::replica::held() && !entries.is_empty() {
            err = None; // a screen shows them as last listed while the relay is away (工单 #239 O-04)
        }
        if let Some(e) = err {
            return Err(e);
        }
        let own = self.status().device_key_id;
        let mut out: Vec<LocalDevice> = entries
            .into_iter()
            .map(|e| {
                let mut d = LocalDevice {
                    this_device: e.key_id == own,
                    key_id: e.key_id,
                    label: e.label,
                    platform: e.platform,
                    legacy: e.legacy,
                    ..Default::default()
                };
                for m in &machines {
                    if m.device_key_id == d.key_id {
                        d.machine_id = m.machine_id.clone();
                        d.machine_online = m.online;
                    }
                }
                d
            })
            .collect();
        out.sort_by(|a, b| b.this_device.cmp(&a.this_device).then_with(|| a.label.cmp(&b.label)));
        Ok(out)
    }

    /// `relayDevices` asks the server for the owner's devices.
    pub(crate) async fn relay_devices(self: &Arc<Self>) -> Result<Vec<DeviceEntry>> {
        let (ctl, _) = self.control().await?;
        Ok(ctl.list_devices(ListDevicesRequest::default()).await?.into_owned().devices)
    }

    /// `RemoveDevice` signs another device out: the server no longer admits
    /// it, and removes its own machine. With erase_her, Her's data on that
    /// machine is erased first (docs/her-server.md §5.6): the machine must
    /// answer, or nothing is removed.
    pub async fn remove_device(self: &Arc<Self>, key_id: &str, erase_her: bool) -> Result<RemoveDeviceResponse> {
        self.require_init()?;
        if key_id == self.status().device_key_id {
            return Err(Error::new(ErrorCode::InvalidArgument, "sign this device out from another of your devices"));
        }
        let ctl = self.latest_chain().await?;
        if erase_her {
            let machines = self.machines().await?;
            let own = machines.iter().filter(|m| m.device_key_id == key_id).map(|m| m.machine_id.clone()).next_back();
            let Some(own) = own else {
                return Err(Error::new(
                    ErrorCode::InvalidArgument,
                    "that device has no machine of its own, where Her's data would be",
                ));
            };
            let c = self.relay().await?;
            let n = c.machine(&own, MACHINE_WITHIN).await.map_err(|e| {
                Error::new(
                    ErrorCode::Unavailable,
                    format!(
                        "its machine doesn't answer, so Her's data there can't be erased now: {}",
                        go_text(&peer_err(e))
                    ),
                )
            })?;
            let owner_id = self.state.lock().unwrap().owner_id.clone();
            let signed = self.sign_root(&[Unsigned::of(&erase_her_command(&owner_id, &own))]).await?;
            let req = ApplyAdminCommandRequest { command: MessageField::some(signed[0].clone()), ..Default::default() };
            let r = match n.admin().apply_admin_command(req).await {
                Ok(res) => her_erased(&res.into_owned().message),
                Err(e) => Err(e),
            };
            if let Err(e) = r {
                return Err(Error::new(
                    ErrorCode::FailedPrecondition,
                    format!("Her's data stays on its machine, so the device stays: {}", go_text(&e)),
                ));
            }
        }
        let res = ctl
            .remove_device(RemoveDeviceRequest { key_id: key_id.to_string(), ..Default::default() })
            .await?
            .into_owned();
        let _ = self.latest_chain().await;
        self.wrote(true, true, &[]).await;
        Ok(RemoveDeviceResponse {
            reissued_machines: res.reissued_machines,
            reissued_grants: res.reissued_grants,
            ..Default::default()
        })
    }

    /// `checkRemoved` finds out, after the server refused this device
    /// (refusal), whether it is still one of the owner's: another may have
    /// signed it out, or the owner erased everything.
    pub(crate) async fn check_removed(self: &Arc<Self>, refusal: Option<String>) {
        let (owner_id, relay_url, root_pub, trust) = {
            let s = self.state.lock().unwrap();
            (s.owner_id.clone(), s.relay_url.clone(), s.root_pub, s.trust.clone())
        };
        if owner_id.is_empty() {
            return;
        }
        let req = GetInfoRequest { owner_id: owner_id.clone(), ..Default::default() };
        let Ok(Ok(info)) =
            tokio::time::timeout(Duration::from_secs(10), self.public_client(&relay_url).get_info(req)).await
        else {
            return;
        };
        let info = info.into_owned();
        let mut removed =
            info.owner_id != owner_id || refusal.as_deref().is_some_and(|r| r.contains("this device was signed out"));
        if !removed {
            self.adopt_chain(info.root_chain.as_option());
            removed = self.legacy_removed(trust.as_deref(), root_pub.as_ref());
        }
        let (erasing, has_hook) = {
            let mut s = self.state.lock().unwrap();
            if s.owner_id == owner_id {
                // not left meanwhile
                s.removed = removed;
            }
            (s.erasing.is_some(), self.on_erase.get().is_some())
        };
        // The owner erased everything from another device: this one erases
        // itself (the one that erased waits for FinishErase).
        if removed
            && !erasing
            && has_hook
            && let Some(order) = self.erase_order(&info)
        {
            let by = self.device_name(info.erase_order.as_option());
            let o = self.clone();
            tokio::spawn(async move {
                if let Some(f) = o.on_erase.get() {
                    f(&o, &order.erase_id, &by);
                }
            });
        }
    }

    /// `legacyRemoved`: a device set up before accounts, whose root key
    /// the root cert no longer lists. (A device that logged in is told so
    /// when it connects: "this device was signed out".)
    pub(crate) fn legacy_removed(&self, trust: Option<&Trust>, root_pub: Option<&PublicKey>) -> bool {
        let dev = self.state.lock().unwrap().device.clone();
        let (Some(trust), Some(root_pub)) = (trust, root_pub) else {
            return false;
        };
        if dev.is_some_and(|d| d.public() == *root_pub) {
            return false;
        }
        !has_key(&trust.root().unwrap_or_default(), &aide_identity::marshal_public_key(root_pub))
    }

    /// `Leave` forgets the owner on this device once it was signed out, so
    /// it can log in again. Its own machine, removed with it, is retired:
    /// it keeps its projects and comes back under a new id.
    pub async fn leave(self: &Arc<Self>) -> Result<()> {
        if !self.initialized() && self.machine_only() {
            return self.leave_as_machine().await;
        }
        if !self.state.lock().unwrap().removed {
            return Err(Error::new(
                ErrorCode::FailedPrecondition,
                "this device is still one of the owner's; remove it from another device first",
            ));
        }
        self.stop_local_machine().await;
        self.retire_local_machine()?;
        {
            let mut s = self.state.lock().unwrap();
            if let Some(c) = s.client.take() {
                c.close();
            }
            s.owner_id.clear();
            s.relay_url.clear();
            s.root_pub = None;
            s.trust = None;
            s.device = None;
            s.device_cert = None;
            s.removed = false;
            s.mcp_url.clear();
            s.mcp_old = false;
            s.signed_out = false;
            s.account.clear();
        }
        for k in [K_OWNER_ID, K_SIGNED_OUT, K_ACCOUNT, K_DIRECT_ADDRS] {
            self.st.set(k, b"")?;
        }
        self.st.clear_grants()
    }

    /// `SignOut` stops using this profile's keys without giving them up: it
    /// stops its notifications, and Run (restarted by the device) neither
    /// connects nor starts its machine until SignIn.
    pub async fn sign_out(self: &Arc<Self>) -> Result<()> {
        self.require_init()?;
        let r =
            tokio::time::timeout(Duration::from_secs(10), self.register_push(&RegisterPushRequest::default())).await;
        let err = match r {
            Ok(Ok(())) => None,
            Ok(Err(e)) => Some(go_text(&e)),
            Err(_) => Some("context deadline exceeded".to_string()),
        };
        if let Some(e) = err {
            self.debug("signing out: notifications not stopped", &[("err", e)]);
        }
        self.st.set(K_SIGNED_OUT, b"1")?;
        self.state.lock().unwrap().signed_out = true;
        Ok(())
    }

    /// `SignIn` takes this profile's keys up again. If the owner meanwhile
    /// removed this device, or started over, it signs in removed, for
    /// Leave.
    pub async fn sign_in(self: &Arc<Self>, req: &SignInRequest) -> Result<()> {
        if !self.initialized() {
            return Err(Error::new(ErrorCode::FailedPrecondition, crate::text(&err_not_set_up())));
        }
        if !self.is_signed_out() {
            return Ok(());
        }
        let (owner_id, relay_url, root_pub, trust) = {
            let s = self.state.lock().unwrap();
            (s.owner_id.clone(), s.relay_url.clone(), s.root_pub, s.trust.clone())
        };
        let info = self
            .public_client(&relay_url)
            .get_info(GetInfoRequest { owner_id: owner_id.clone(), ..Default::default() })
            .await
            .map_err(|e| Error::new(ErrorCode::Unavailable, format!("relay unreachable: {}", go_text(&e))))?
            .into_owned();
        let mut removed = info.owner_id != owner_id;
        if !removed {
            self.adopt_chain(info.root_chain.as_option());
            removed = self.legacy_removed(trust.as_deref(), root_pub.as_ref());
        }
        self.st.set(K_SIGNED_OUT, b"")?;
        if !req.account.is_empty() {
            self.st.set(K_ACCOUNT, req.account.as_bytes())?;
        }
        let mut s = self.state.lock().unwrap();
        s.signed_out = false;
        s.removed = removed;
        if !req.account.is_empty() {
            s.account = req.account.clone();
        }
        Ok(())
    }
}
