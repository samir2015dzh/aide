//! aided updating itself: aide-update's, told what this machine runs.

use std::sync::Arc;

use aide_machine::Updater;
use aide_proto::aide::machine::v1::{SelfUpdate, UpdateMachineResponse};
use aide_update::{Busy, Updates};
use futures_util::future::BoxFuture;
use tokio_util::sync::CancellationToken;

/// The background updater (docs/machine-updates.md): after an update aided
/// stops, and its service starts the new program, which goes back to the one
/// before unless it connects in time.
pub fn auto(
    up: &Arc<Updates>,
    supervised: bool,
    stop: &CancellationToken,
    busy: impl Fn() -> usize + Send + Sync + 'static,
    connected: impl Fn() -> bool + Send + Sync + 'static,
) {
    // Not the service's, or the Windows app's, which updates it.
    if !supervised || up.dir().is_err() {
        return;
    }
    let (up, stop) = (up.clone(), stop.clone());
    tokio::spawn(async move {
        if up.confirm(&stop, connected).await || up.background(&stop, busy).await {
            stop.cancel();
        }
    });
}

/// `update.NewRemote` as the machine takes it: updating from the owner's
/// devices.
pub struct Remote(aide_update::Remote);

impl Remote {
    pub fn new(up: Arc<Updates>, supervised: bool, restart: impl Fn() + Send + Sync + 'static) -> Remote {
        Remote(aide_update::Remote::new(up, supervised, restart))
    }
}

impl Updater for Remote {
    fn status(&self) -> SelfUpdate {
        let st = self.0.status();
        SelfUpdate {
            unsupported: st.unsupported.into(),
            available: st.available,
            waiting: st.waiting,
            error: st.error,
            ..Default::default()
        }
    }

    fn update(&self, now: bool, busy: Busy) -> BoxFuture<'_, Result<UpdateMachineResponse, String>> {
        Box::pin(async move {
            let r = self.0.update(now, busy).await?;
            Ok(UpdateMachineResponse {
                outcome: r.outcome.into(),
                version: r.version,
                latest: r.latest,
                busy: r.busy as u32,
                ..Default::default()
            })
        })
    }
}
