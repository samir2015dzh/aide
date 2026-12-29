//! `dshnative.go` (the machine's): a DSH session runs in DSH Desktop, as
//! one of its own (工单 #303), when the Aide plugin is installed there:
//! its process is `aided dsh-bridge acp`, which hands ACP over to the DSH
//! Host behind the plugin. Not the plugin's own install session (it runs
//! by a process of its own, to install the plugin it would run in), nor an
//! ephemeral one.

use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use aide_provider::StartSpec;
use aide_provider::acp::{Native, NativeSessions};
use async_trait::async_trait;

use crate::Machine;
use crate::dshbridge::{BridgeErr, bridge_dir, dial_bridge};
use crate::dshbridgeinstall::{bridge_installed, shipped_version};
use crate::dshinstall::dsh_bridge_dial;
use crate::dshoutdated::newer_version;

/// `dshStarting`: how long a plugin that answers without "native" may
/// still be starting (DSH Desktop brings its services up one by one).
const DSH_STARTING: Duration = Duration::from_secs(10);

/// The machine's `dshNative`, set as DSH's provider's Native: it answers
/// for the machine last opened with it (a check may open one before the
/// one that runs).
#[derive(Default)]
pub struct DshNative {
    m: Mutex<Weak<Machine>>,
}

impl DshNative {
    pub fn new() -> Arc<DshNative> {
        Arc::new(DshNative::default())
    }

    pub(crate) fn set(&self, n: &Arc<Machine>) {
        *self.m.lock().unwrap() = Arc::downgrade(n);
    }

    fn machine(&self) -> Option<Arc<Machine>> {
        self.m.lock().unwrap().upgrade()
    }
}

impl Machine {
    /// `dshInDesktop`: DSH's sessions here run in DSH Desktop.
    pub(crate) fn dsh_in_desktop(&self) -> bool {
        self.dsh_home().is_ok_and(|h| bridge_installed(&h))
    }
}

/// `dshReady`: the plugin answers, and can run Aide's sessions, waiting a
/// little for one starting.
async fn dsh_ready(home: &str) -> Result<(), BridgeErr> {
    let began = Instant::now();
    loop {
        let err = match dial_bridge(home, dsh_bridge_dial()).await {
            // It is: gone with DSH Desktop, closed.
            Err(BridgeErr::NotInstalled) => return Err(BridgeErr::NotRunning(String::new())),
            Ok(b) => {
                if b.hello.has("native") {
                    return Ok(());
                }
                if newer_version(&shipped_version(), &b.hello.version) {
                    return Err(BridgeErr::NoNative); // from before it could
                }
                BridgeErr::NoNative
            }
            Err(e) => e,
        };
        if err.is_not_running() || began.elapsed() > DSH_STARTING {
            return Err(err);
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

#[async_trait]
impl NativeSessions for DshNative {
    async fn native(&self, spec: &StartSpec) -> Result<Option<Native>, aide_provider::Error> {
        let n = self.machine();
        let Some(home) = n.as_ref().and_then(|n| n.dsh_home().ok()) else { return Ok(None) };
        if spec.ephemeral
            || !spec.work_dir.is_empty() && aide_base::paths::same_folder(&spec.work_dir, &bridge_dir(&home))
            || !bridge_installed(&home)
        {
            return Ok(None);
        }
        if let Err(mut e) = dsh_ready(&home).await {
            if e.is_not_running()
                && let Some(n) = &n
            {
                e = BridgeErr::Offline(n.dsh_why_offline(&home)); // as every page says it (工单 #307)
            }
            return Err(aide_provider::Error::new(format!(
                "DSH sessions run in DSH Desktop, and it can't take this one: {e}"
            )));
        }
        let exe = std::env::current_exe().map_err(|e| aide_provider::Error::new(e.to_string()))?;
        let title = n.map(|n| n.dsh_workspace_title(&spec.project, &spec.work_dir)).unwrap_or_default();
        Ok(Some(Native {
            command: vec![exe.to_string_lossy().into_owned(), "dsh-bridge".into(), "acp".into(), "--home".into(), home],
            workspace_title: title,
        }))
    }

    fn in_desktop(&self) -> bool {
        self.machine().is_some_and(|n| n.dsh_in_desktop())
    }
}
