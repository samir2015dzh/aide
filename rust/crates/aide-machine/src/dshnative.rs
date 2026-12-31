//! A DSH session runs in DSH Desktop, as
//! one of its own (工单 #303), when the Aide plugin is installed there:
//! its process is `aided dsh-bridge acp`, which hands ACP over to the DSH
//! Host behind the plugin. Not the plugin's own install session (it runs
//! by a process of its own, to install the plugin it would run in), nor an
//! ephemeral one. While DSH Desktop can't take it (closed, or its plugin
//! off or too old), a DSH of Aide's own runs it instead, and the session
//! says so (所有者 2026-12-31); once DSH Desktop answers, that one is let
//! go, and the next message is DSH Desktop's again.

use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use aide_proto::aide::session::v1::__buffa::oneof::session_event::Kind;
use aide_proto::aide::session::v1::{SessionStatus, StatusChanged};
use aide_provider::StartSpec;
use aide_provider::acp::{BY_ITSELF, DshRun, Native, NativeSessions, dshnative};
use async_trait::async_trait;

use crate::Machine;
use crate::dshbridge::{BridgeErr, bridge_dir, dial_bridge};
use crate::dshbridgeinstall::{bridge_installed, shipped_version};
use crate::dshinstall::dsh_bridge_dial;
use crate::dshoutdated::newer_version;
use crate::sessions::{Live, Sessions, event};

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
    async fn native(&self, spec: &StartSpec) -> Result<DshRun, aide_provider::Error> {
        let n = self.machine();
        let Some(home) = n.as_ref().and_then(|n| n.dsh_home().ok()) else { return Ok(DshRun::Own) };
        if spec.ephemeral
            || !spec.work_dir.is_empty() && aide_base::paths::same_folder(&spec.work_dir, &bridge_dir(&home))
            || !bridge_installed(&home)
        {
            return Ok(DshRun::Own);
        }
        if let Err(mut e) = dsh_ready(&home).await {
            if e.is_not_running()
                && let Some(n) = &n
            {
                e = BridgeErr::Offline(n.dsh_why_offline(&home)); // as every page says it (工单 #307)
            }
            let gone = e.is_not_running() || matches!(e, BridgeErr::NoNative | BridgeErr::TooOld);
            // Not two DSHs in one session.
            if gone && !matches!(dshnative::held(&home, &spec.resume_ref), Ok((true, _))) {
                return Ok(DshRun::Instead(e.to_string()));
            }
            return Err(aide_provider::Error::new(format!(
                "DSH sessions run in DSH Desktop, and it can't take this one: {e}"
            )));
        }
        let exe = std::env::current_exe().map_err(|e| aide_provider::Error::new(e.to_string()))?;
        let title = n.map(|n| n.dsh_workspace_title(&spec.project, &spec.work_dir)).unwrap_or_default();
        Ok(DshRun::Desktop(Native {
            command: vec![exe.to_string_lossy().into_owned(), "dsh-bridge".into(), "acp".into(), "--home".into(), home],
            workspace_title: title,
        }))
    }

    fn in_desktop(&self) -> bool {
        self.machine().is_some_and(|n| n.dsh_in_desktop())
    }
}

impl Sessions {
    /// Where DSH runs l's session now (acp::IN_DESKTOP, BY_ITSELF): said in
    /// its conversation when it changed, as a StatusChanged with no status,
    /// which changes none.
    pub(crate) fn dsh_runs_in(&self, l: &Arc<Live>, place: &str) {
        let by_itself = place == BY_ITSELF;
        if std::mem::replace(&mut l.mu.lock().unwrap().dsh_by_itself, by_itself) != by_itself {
            let sc = StatusChanged { reason: place.into(), ..Default::default() };
            self.emit(l, event(Kind::Status(Box::new(sc))));
        }
    }

    /// DSH Desktop takes sessions again: the idle ones a DSH of Aide's own
    /// runs are let go, and run there from their next message on.
    pub(crate) fn release_dsh_by_itself(&self) {
        for l in self.all_live() {
            let ps = {
                let st = l.mu.lock().unwrap();
                let idle = st.row.status == SessionStatus::SESSION_STATUS_IDLE && st.row.background.is_empty();
                if st.dsh_by_itself && idle { st.sess.clone() } else { None }
            };
            self.recycle_process(&l, ps.as_ref());
        }
    }
}
