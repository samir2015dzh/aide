//! `dshoffline.go`: the bridge plugin installed and not answering
//! (工单 #307). The machine works out why (dshbridgeoffline::why_offline)
//! and says it on DSHBridge.offline, so every page of every app says the
//! same, and "restart DSH Desktop" only where a restart is what is
//! missing. And the machine's DSH state (Go's Machine fields dshBridge,
//! dshHeard, dshPending, dshOut and their locks).

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use aide_proto::aide::machine::v1::{DSHBridge, DSHBridgeInstallState as IS, DSHBridgeOffline, DSHBridgeState as BS};

use crate::Machine;
use crate::dshbridgeoffline::{Offline, installed_plugin, offline_text, why_offline};

/// `dshOfflineLook`: how often why the plugin does not answer is looked
/// at again.
pub(crate) const DSH_OFFLINE_LOOK: Duration = Duration::from_secs(30);

/// The machine's DSH state. Taken after the Core lock where both are,
/// never before it.
#[derive(Default)]
pub(crate) struct State {
    pub(crate) mu: Mutex<Inner>,
    /// `dshOutdatedMu`: one look at the plugin's out-of-date state at a time.
    pub(crate) outdated_mu: Mutex<()>,
    /// `dshProjectMu`: the plugin's install project is registered and its
    /// session started together, never let go in between.
    pub(crate) project_mu: tokio::sync::Mutex<()>,
}

#[derive(Default)]
pub(crate) struct Inner {
    /// `dshBridge`: the DSH bridge plugin, as the last check of DSH found it.
    pub(crate) bridge: Option<DSHBridge>,
    /// `dshHeard`: when that plugin last answered, since aided started.
    pub(crate) heard: Option<SystemTime>,
    /// `dshPending`: a message waits for DSH Desktop (dshmail.rs).
    pub(crate) pending: bool,
    /// `dshOut`: what each DSH session sent through Aide, when.
    pub(crate) out: HashMap<String, Vec<SystemTime>>,
}

fn offline_proto(o: Offline) -> DSHBridgeOffline {
    match o {
        Offline::Unknown => DSHBridgeOffline::DSH_BRIDGE_OFFLINE_UNKNOWN,
        Offline::Closed => DSHBridgeOffline::DSH_BRIDGE_OFFLINE_DSH_CLOSED,
        Offline::Restart => DSHBridgeOffline::DSH_BRIDGE_OFFLINE_RESTART,
        Offline::Starting => DSHBridgeOffline::DSH_BRIDGE_OFFLINE_STARTING,
        Offline::Silent => DSHBridgeOffline::DSH_BRIDGE_OFFLINE_SILENT,
    }
}

impl Machine {
    /// `dshAnswered`: the plugin answered at at.
    pub(crate) fn dsh_answered(&self, at: SystemTime) {
        self.dsh.mu.lock().unwrap().heard = Some(at);
    }

    /// `dshWhyOffline`.
    pub(crate) fn dsh_why_offline(&self, home: &str) -> Offline {
        let heard = self.dsh.mu.lock().unwrap().heard;
        why_offline(&installed_plugin(home), heard, SystemTime::now())
    }

    /// `noteDSHBridgeOffline`: says on b why the plugin does not answer,
    /// when it is installed. Its install's state follows, for the apps that
    /// don't read offline: waiting for a restart only when it does, and one
    /// that does not come up as failed, which has them offer the install again.
    pub(crate) fn note_dsh_bridge_offline(&self, home: &str, b: &mut DSHBridge, now: SystemTime) {
        match b.state.as_known() {
            Some(BS::DSH_BRIDGE_STATE_RUNNING) => {
                self.dsh_answered(now);
                return;
            }
            Some(BS::DSH_BRIDGE_STATE_INCOMPATIBLE) => return,
            _ => {}
        }
        let in_state = |b: &DSHBridge| b.install.as_option().and_then(|i| i.state.as_known());
        let p = installed_plugin(home);
        if !p.installed {
            // Never there, or removed since, whatever an earlier install or run left behind.
            b.state = BS::DSH_BRIDGE_STATE_NOT_INSTALLED.into();
            b.detail = crate::dshbridge::ERR_NOT_INSTALLED.into();
            if in_state(b) == Some(IS::DSH_BRIDGE_INSTALL_STATE_RESTART) {
                b.install.get_or_insert_default().state = IS::DSH_BRIDGE_INSTALL_STATE_DONE.into();
            }
            return;
        }
        b.state = BS::DSH_BRIDGE_STATE_NOT_RUNNING.into();
        b.installed_version = p.version.clone();
        match in_state(b) {
            Some(IS::DSH_BRIDGE_INSTALL_STATE_RUNNING) => return,
            Some(IS::DSH_BRIDGE_INSTALL_STATE_FAILED) => {
                // It says why itself, unless the plugin was put there after
                // all: by hand after it failed, or by the task that ended
                // without a report.
                let i = b.install.as_option().unwrap();
                let at = |t: Option<&buffa_types::google::protobuf::Timestamp>| t.map(crate::feed::as_time);
                let (reported, started) = (at(i.reported_at.as_option()), at(i.started_at.as_option()));
                let newer = |t: Option<SystemTime>| match (p.at, t) {
                    (Some(a), Some(t)) => a > t,
                    (Some(_), None) => true,
                    _ => false,
                };
                if reported.is_some() && !newer(reported)
                    || reported.is_none() && (p.version != b.latest_version || !newer(started))
                {
                    return;
                }
            }
            _ => {}
        }
        let why = self.dsh_why_offline(home);
        b.offline = offline_proto(why).into();
        b.detail = offline_text(why);
        if !b.install.is_set() {
            return;
        }
        let i = b.install.get_or_insert_default();
        if i.state.as_known() == Some(IS::DSH_BRIDGE_INSTALL_STATE_FAILED) {
            i.reason.clear(); // it is there after all
        }
        match why {
            Offline::Restart => i.state = IS::DSH_BRIDGE_INSTALL_STATE_RESTART.into(),
            Offline::Silent => {
                i.state = IS::DSH_BRIDGE_INSTALL_STATE_FAILED.into();
                i.reason = "插件装过，但在 DSH Desktop 里一直没上线，可能版本过旧。重启解决不了，请重新安装。".into();
            }
            _ => {
                i.state = IS::DSH_BRIDGE_INSTALL_STATE_DONE.into();
                i.reason.clear();
            }
        }
    }

    /// `lookDSHOffline`: looks again at why the plugin does not answer, and
    /// tells the owner's devices when that is no longer what they were told.
    pub(crate) async fn look_dsh_offline(&self, home: &str) {
        let Some(was) = self.dsh.mu.lock().unwrap().bridge.clone() else {
            return; // DSH is not here, or its first check is under way
        };
        let b = self.dsh_bridge_state(home).await;
        let st = |b: &DSHBridge| b.install.as_option().map(|i| i.state.to_i32()).unwrap_or(0);
        if b.state == was.state
            && b.offline == was.offline
            && b.installed_version == was.installed_version
            && st(&b) == st(&was)
        {
            return;
        }
        {
            let mut d = self.dsh.mu.lock().unwrap();
            if d.bridge.as_ref() == Some(&was) {
                d.bridge = Some(b);
            }
        }
        self.kick_status();
    }
}
