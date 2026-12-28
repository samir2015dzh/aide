//! `erase.go`: erasing everything the owner has. Not ported yet (O1.6):
//! here are the type `State` holds, the hook `Device` sets, and what the
//! relay connection (O1.2) reads of an erase order.

use std::sync::Arc;

use aide_identity::pb::{EraseOrder, Signed};
use aide_proto::aide::local::v1::EraseItem;
use aide_proto::aide::relay::v1::GetInfoResponse;

use crate::owner::Owner;
use crate::profiles::Device;

/// `eraseRun`: an erase this device started: what there was, and the id
/// each acks as.
pub(crate) struct EraseRun {
    pub id: String,
    pub items: Vec<EraseItem>,
    pub subjects: Vec<String>,
}

impl Device {
    /// `erasedBy`: the profile o was erased from another device (O1.6).
    pub(crate) fn erased_by(&self, o: &Arc<Owner>, erase_id: &str, by: &str) {
        let _ = (o, erase_id, by);
    }
}

impl Owner {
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
}
