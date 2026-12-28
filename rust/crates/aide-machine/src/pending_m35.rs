//! Stand-ins for what M3.5 (notify.go) ports: the push targets the relay
//! sends this machine (`acceptPushTargets`), and those a revocation drops
//! (`prunePushTargets`). M3.5 removes this file.

use aide_proto::aide::relay::v1::PushTargets;

use crate::Machine;

impl Machine {
    /// `acceptPushTargets`.
    pub(crate) fn accept_push_targets(&self, _t: &PushTargets) {}

    /// `prunePushTargets`.
    pub(crate) fn prune_push_targets(&self) {}
}
