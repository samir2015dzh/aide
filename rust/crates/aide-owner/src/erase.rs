//! `erase.go`: erasing everything the owner has. Not ported yet (O1.6):
//! here are the type `State` holds and the hook `Device` sets.

use std::sync::Arc;

use aide_proto::aide::local::v1::EraseItem;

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
