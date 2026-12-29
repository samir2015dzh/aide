//! An agent on a machine's own computer reaches that machine over its
//! endpoint for this user's agents (paths::local), not through the relay:
//! the shortest way, and one that works while the relay cannot be reached.
//! The machine serves it as it serves a tunnel: the same handshake and the
//! same grant, as the machine knows it (Go's local.go).

use std::io;
use std::time::Duration;

use aide_peer::{BoxIo, Client, LocalDial};

use crate::app::{App, MachineRef};

/// localDial: how a Dialer reaches a machine on this computer.
pub(crate) fn dial() -> LocalDial {
    std::sync::Arc::new(|machine_id: &str| {
        let path = aide_base::paths::local(machine_id);
        Box::pin(async move {
            if path.is_empty() {
                return Err(io::Error::other("machines of this computer are reached through the relay"));
            }
            let io = within(Duration::from_millis(500), aide_local::dial(path)).await?;
            Ok(Box::new(io) as BoxIo)
        })
    })
}

pub(crate) async fn within<T>(d: Duration, f: impl Future<Output = io::Result<T>>) -> io::Result<T> {
    tokio::time::timeout(d, f)
        .await
        .unwrap_or_else(|_| Err(io::Error::new(io::ErrorKind::TimedOut, "context deadline exceeded")))
}

impl App {
    /// withoutRelay is what a command works with while the relay cannot be
    /// reached: the machines as the relay last listed them, those of this
    /// computer online and the others not. None when none is here.
    pub(crate) fn without_relay(&self) -> Option<(Client, Vec<MachineRef>)> {
        self.id.as_ref()?;
        let here = |id: &str| {
            let path = aide_base::paths::local(id);
            !path.is_empty() && std::fs::metadata(path).is_ok()
        };
        let machines: Vec<MachineRef> = self
            .machines_seen
            .iter()
            .map(|m| MachineRef { id: m.id.clone(), name: m.name.clone(), online: here(&m.id), entry: None })
            .collect();
        if !machines.iter().any(|m| m.online) {
            return None;
        }
        Some((Client::detached(self.dialer(true), self.l().trust.clone()), machines))
    }
}
