//! `owner.go`'s local execution machine (786–961): its cert, installing,
//! starting and stopping it. The machine itself is the host's (Config's
//! `machine`, [`MachineHost`]): nothing of it runs in this crate, and with
//! none this device is one that cannot run agents (`errNoLocalMachine`).

use std::sync::Arc;
use std::time::Duration;

use aide_identity::PublicKey;
use aide_identity::pb::{MachineCert, Signed};
use aide_proto::aide::relay::v1::PublishMachineCertRequest;
use buffa::MessageField;

use crate::localmachine::{MachineConfig, MachineEnd, MachineFiles, MachineHost};
use crate::owner::{K_LOCAL_MACHINE, K_MACHINE_DIR, Owner, err_no_local_machine};
use crate::relay::err_left;
use crate::{Result, go_text};

impl Owner {
    /// The host this device's machine comes from; none refuses, as
    /// `NoLocalMachine` does.
    fn machine_host(&self) -> Result<&Arc<dyn MachineHost>> {
        match &self.cfg.machine {
            Some(h) if !self.cfg.no_local_machine => Ok(h),
            _ => Err(err_no_local_machine()),
        }
    }

    /// `SetLocalMachine` turns this device's own machine on (installing it
    /// first, with a cert the server signs, if it is not the owner's yet)
    /// or off; its id.
    pub async fn set_local_machine(self: &Arc<Self>, enabled: bool, name: &str) -> Result<String> {
        self.require_init()?;
        if !enabled {
            self.stop_local_machine().await;
            self.st.set(K_LOCAL_MACHINE, b"0")?;
            return Ok(String::new());
        }
        self.machine_host()?;
        if let Some(running) = self.local() {
            self.st.set(K_LOCAL_MACHINE, b"1")?;
            return Ok(running.machine_id());
        }
        let n = self.open_local_machine()?;
        let owner_id = self.state.lock().unwrap().owner_id.clone();
        let paired = n.paired() && n.owner_id() == owner_id;
        drop(n);
        if paired {
            self.st.set(K_LOCAL_MACHINE, b"1")?;
            self.start_local_machine()?;
            return Ok(self.status().local_machine_id);
        }
        let name = if name.is_empty() { hostname() } else { name.to_string() };
        let root_pub = self.state.lock().unwrap().root_pub;
        let Some(root_pub) = root_pub else {
            return Err(err_left());
        };
        let nc = self.local_machine_cert(&owner_id, &root_pub)?;
        let signed = self.sign_root(&[crate::login::Unsigned::of(&nc)]).await?;
        self.install_local_machine(&signed[0], &name).await?;
        Ok(self.status().local_machine_id)
    }

    /// `localMachineCert` certifies this device's own machine, for this
    /// device's root key to sign: removing the device removes the machine
    /// too.
    pub(crate) fn local_machine_cert(&self, owner_id: &str, root_pub: &PublicKey) -> Result<MachineCert> {
        let n = self.open_local_machine()?;
        Ok(MachineCert {
            owner_id: owner_id.to_string(),
            machine_id: n.machine_id(),
            machine_public_key: n.public_key_spki(),
            issued_at: MessageField::some(crate::login::now_ts()),
            device_key_id: aide_identity::key_id(root_pub),
            ..Default::default()
        })
    }

    /// `installLocalMachine` publishes this device's signed machine cert,
    /// installs it, names the machine and starts it.
    pub(crate) async fn install_local_machine(self: &Arc<Self>, cert: &Signed, name: &str) -> Result<()> {
        let (ctl, _) = self.control().await?;
        ctl.publish_machine_cert(PublishMachineCertRequest {
            machine_cert: MessageField::some(cert.clone()),
            ..Default::default()
        })
        .await?;
        // The trust is gone once it left meanwhile (工单 #239).
        let (owner_id, relay_url, trust) = {
            let s = self.state.lock().unwrap();
            (s.owner_id.clone(), s.relay_url.clone(), s.trust.clone())
        };
        let Some(trust) = trust else {
            return Err(err_left());
        };
        let n = self.open_local_machine()?;
        let mut r = n.install(&owner_id, &relay_url, &trust.root_chain().unwrap_or_default(), cert);
        if r.is_ok() && !name.is_empty() {
            r = n.set_name(name);
        }
        drop(n);
        r?;
        self.st.set(K_LOCAL_MACHINE, b"1")?;
        self.start_local_machine()
    }

    /// `openLocalMachine`.
    pub(crate) fn open_local_machine(&self) -> Result<Box<dyn MachineFiles>> {
        self.machine_host()?.open(&self.local_machine_config())
    }

    /// `localMachineConfig`: where this profile's machine is.
    pub(crate) fn local_machine_config(&self) -> MachineConfig {
        let dir = self.st.get_or_empty(K_MACHINE_DIR);
        MachineConfig {
            data_dir: if dir.is_empty() {
                self.cfg.data_dir.join("machine")
            } else {
                String::from_utf8_lossy(&dir).into_owned().into()
            },
            // A device that is only a machine has no owner of its own to
            // hear an erase on: its machine does (erase.go).
            self_erase: !self.initialized() && self.machine_only(),
        }
    }

    /// `startLocalMachine`: runs this device's machine, under the run's
    /// context, until it stops.
    pub(crate) fn start_local_machine(self: &Arc<Self>) -> Result<()> {
        let parent = {
            let s = self.state.lock().unwrap();
            if s.local_machine.is_some() {
                return Ok(());
            }
            s.run.clone()
        };
        let host = self.machine_host()?.clone();
        let stop = parent.map(|p| p.child_token()).unwrap_or_default();
        let (n, end) = host.start(&self.local_machine_config(), stop.clone())?;
        let (tx, rx) = tokio::sync::watch::channel(false);
        {
            let mut s = self.state.lock().unwrap();
            s.local_machine = Some(n.clone());
            s.local_cancel = Some(stop);
            s.local_done = Some(rx);
        }
        let o = self.clone();
        tokio::spawn(async move {
            let end = end.await;
            if let MachineEnd::Failed(e) = &end {
                o.warn("local machine stopped", &[("err", e.clone())]);
            }
            {
                let mut s = o.state.lock().unwrap();
                if s.local_machine.as_ref().is_some_and(|m| Arc::ptr_eq(m, &n)) {
                    s.local_cancel = None;
                    s.local_machine = None;
                    s.local_done = None;
                }
            }
            let _ = tx.send(true);
            if end == MachineEnd::Erased
                && let Some(f) = o.on_erase.get()
            {
                f(&o, "", "");
            }
        });
        Ok(())
    }

    /// `stopLocalMachine` stops the local machine and waits until it is
    /// closed.
    pub(crate) async fn stop_local_machine(&self) {
        let (cancel, done) = {
            let mut s = self.state.lock().unwrap();
            s.local_machine = None;
            (s.local_cancel.take(), s.local_done.take())
        };
        let Some(cancel) = cancel else {
            return;
        };
        cancel.cancel();
        if let Some(mut done) = done
            && tokio::time::timeout(Duration::from_secs(10), done.wait_for(|d| *d)).await.is_err()
        {
            self.warn("local machine did not stop in time", &[]);
        }
    }

    /// `machine.Retire` of this profile's machine, when this device has
    /// machines at all (a phone has none to retire).
    pub(crate) fn retire_local_machine(&self) -> Result<()> {
        match &self.cfg.machine {
            Some(h) => h.retire(&self.local_machine_config()),
            None => Ok(()),
        }
    }

    /// Logs what a stopped run of the machine said (go_text of it).
    pub(crate) fn warn_err(&self, msg: &str, e: &crate::Error) {
        self.warn(msg, &[("err", go_text(e))]);
    }
}

/// `os.Hostname()`.
pub(crate) fn hostname() -> String {
    #[cfg(unix)]
    {
        let mut buf = [0u8; 256];
        // SAFETY: gethostname writes at most buf.len() bytes into buf.
        let r = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) };
        if r == 0 {
            let n = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
            return String::from_utf8_lossy(&buf[..n]).into_owned();
        }
        String::new()
    }
    #[cfg(not(unix))]
    {
        std::env::var("COMPUTERNAME").unwrap_or_default()
    }
}
