//! `machineonly.go`: a computer that is only a machine (no owner of its
//! own: an owner's machine, set up from another device). Here (O1.2):
//! whether a profile is one, its status, making its machine the device's
//! own once it logs in as a device, and leaving; the local API on a
//! machine only is O1.3's.

use std::sync::Arc;
use std::time::Duration;

use aide_identity::pb::{RootChain, Signed};
use aide_proto::aide::local::v1::GetStatusResponse;
use aide_proto::aide::relay::v1::PublishMachineCertRequest;
use buffa::MessageField;

use crate::owner::{K_MACHINE_ONLY, Owner};
use crate::{Result, go_text};

impl Owner {
    /// `machineOnly`.
    pub(crate) fn machine_only(&self) -> bool {
        self.st.get_or_empty(K_MACHINE_ONLY) == b"1"
    }

    /// `rebindLocalMachine` publishes the cert that makes this device's
    /// running machine its own, and hands it the cert and the chain listing
    /// the device.
    pub(crate) async fn rebind_local_machine(self: &Arc<Self>, chain: &RootChain, cert: &Signed) -> Result<()> {
        let (ctl, _) = self.control().await?;
        ctl.publish_machine_cert(PublishMachineCertRequest {
            machine_cert: MessageField::some(cert.clone()),
            ..Default::default()
        })
        .await?;
        if let Some(n) = self.local() {
            n.adopt(chain, cert)?;
        }
        Ok(())
    }

    /// `machineOnlyStatus` describes this device when it is only a
    /// machine.
    pub(crate) fn machine_only_status(&self, st: &mut GetStatusResponse) {
        st.machine_only = true;
        let n = {
            let s = self.state.lock().unwrap();
            st.account = s.account.clone();
            s.local_machine.clone()
        };
        let Some(n) = n else {
            return;
        };
        st.owner_id = n.owner_id();
        st.relay_url = n.relay_url();
        st.relay_connected = n.connected();
        st.removed = n.refused();
    }

    /// `leaveAsMachine` stops the turns under way, has the relay remove
    /// this machine from its owner (when it can be reached; otherwise the
    /// owner's devices list it offline until they remove it), and retires
    /// it: it keeps its projects and sessions, and joins again, to any
    /// owner, under a new id.
    pub(crate) async fn leave_as_machine(self: &Arc<Self>) -> Result<()> {
        if let Some(n) = self.local() {
            n.interrupt_active().await;
            match tokio::time::timeout(Duration::from_secs(15), n.leave_owner()).await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => self.warn(
                    "leaving: the relay did not remove this machine; the owner's devices list it until they do",
                    &[("err", go_text(&e))],
                ),
                Err(_) => self.warn(
                    "leaving: the relay did not remove this machine; the owner's devices list it until they do",
                    &[("err", "context deadline exceeded".into())],
                ),
            }
        }
        self.stop_local_machine().await;
        self.retire_local_machine()?;
        self.st.set(K_MACHINE_ONLY, b"")
    }
}
