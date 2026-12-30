//! `dshinstall.go`: installing the bridge plugin is handed to DSH (工单 #59):
//! the owner presses Install once; aided prepares the package and starts a
//! DSH session in the plugin's folder (a project of its own,
//! AIDE_BRIDGE_PROJECT, that works in place) whose task is
//! install_prompt. DSH reports with `aided dsh-bridge report`; serve_dsh
//! checks the agents again when the report comes, and when the plugin
//! starts answering. The project is Aide's, not the owner's (工单 #283),
//! registered only while an install works in it.

use std::time::SystemTime;

use aide_identity::pb::Workspace;
use aide_proto::aide::machine::v1::{
    self as mv1, DSHBridge, DSHBridgeInstall, DSHBridgeInstallState as IS, DSHBridgeState as BS,
};
use aide_proto::aide::session::v1::{Session, SessionStatus, StartSessionRequest};
use connectrpc::ErrorCode;

use crate::audit::AuditRecord;
use crate::dshbridge::{BridgeErr, dial_bridge};
use crate::dshbridgeinstall::{self as inst, InstallRecord};
use crate::projectname::AIDE_BRIDGE_PROJECT;
use crate::sessions::{Principal, Sessions};
use crate::store::Project;
use crate::{Machine, Result, cerr};

pub(crate) use crate::dshbridge::bridge_dir;

/// `dshBridgeDial`: bounds finding and greeting the bridge, and each quick call.
const DSH_BRIDGE_DIAL: std::time::Duration = std::time::Duration::from_secs(3);

// A test's own waits for the bridge: a quick call's, and a prompt's.
#[cfg(test)]
thread_local! {
    pub(crate) static BRIDGE_DIAL: std::cell::Cell<Option<std::time::Duration>> = const { std::cell::Cell::new(None) };
    pub(crate) static PROMPT_WAIT: std::cell::Cell<Option<std::time::Duration>> = const { std::cell::Cell::new(None) };
}

pub(crate) fn dsh_bridge_dial() -> std::time::Duration {
    #[cfg(test)]
    if let Some(d) = BRIDGE_DIAL.get() {
        return d;
    }
    DSH_BRIDGE_DIAL
}

/// `bridgeProject`: AIDE_BRIDGE_PROJECT in dir, the plugin's folder.
pub(crate) fn bridge_project(dir: &str) -> Project {
    Project {
        id: AIDE_BRIDGE_PROJECT.into(),
        path: dir.into(),
        workspace: Workspace::WORKSPACE_IN_PLACE.into(),
        agents: vec![crate::defaults::DSH_AGENT.into()],
        description: "Where DSH installs the Aide bridge plugin (Connect › DSH › Install)".into(),
        ..Default::default()
    }
}

/// `installing`: the DSH session is still at it (or waits on the owner).
pub(crate) fn installing(s: &Session) -> bool {
    matches!(
        s.status.as_known(),
        Some(
            SessionStatus::SESSION_STATUS_QUEUED
                | SessionStatus::SESSION_STATUS_PREPARING
                | SessionStatus::SESSION_STATUS_RUNNING
                | SessionStatus::SESSION_STATUS_WAITING_INPUT
        )
    )
}

fn ts<P: buffa::message_field::ProtoBox<buffa_types::google::protobuf::Timestamp>>(
    t: Option<SystemTime>,
) -> buffa::MessageField<buffa_types::google::protobuf::Timestamp, P> {
    t.map_or_else(buffa::MessageField::none, |t| buffa::MessageField::some(crate::checks::timestamp(t)))
}

/// `dshBridge`: the bridge's state in the DSH home: whether it answers,
/// and whether its package was prepared and which version this aided
/// ships (工单 #46). Why an installed one does not answer is
/// dsh_bridge_state's to say.
pub(crate) async fn dsh_bridge(home: &str) -> DSHBridge {
    let mut b = dial_dsh_bridge(home).await;
    b.package_path = inst::prepared_package(home);
    b.latest_version = inst::shipped_version();
    b
}

async fn dial_dsh_bridge(home: &str) -> DSHBridge {
    match dial_bridge(home, dsh_bridge_dial()).await {
        Ok(b) => DSHBridge {
            state: BS::DSH_BRIDGE_STATE_RUNNING.into(),
            version: b.hello.version.clone(),
            attachments: b.hello.has("images"),
            queue: b.hello.has("queue"),
            ..Default::default()
        },
        Err(e @ BridgeErr::NotInstalled) => {
            DSHBridge { state: BS::DSH_BRIDGE_STATE_NOT_INSTALLED.into(), detail: e.to_string(), ..Default::default() }
        }
        Err(BridgeErr::Incompatible(r)) => {
            DSHBridge { state: BS::DSH_BRIDGE_STATE_INCOMPATIBLE.into(), detail: r, ..Default::default() }
        }
        Err(_) => DSHBridge {
            state: BS::DSH_BRIDGE_STATE_NOT_RUNNING.into(),
            detail: crate::dshbridge::ERR_NOT_RUNNING.into(),
            ..Default::default()
        },
    }
}

impl Machine {
    /// `InstallDSHBridge`: hands installing the bridge plugin to DSH. One
    /// already under way is returned as it is, not started twice.
    pub(crate) async fn install_dsh_bridge(self: &std::sync::Arc<Self>) -> Result<mv1::InstallDSHBridgeResponse> {
        let home = self.dsh_home().map_err(|e| cerr(ErrorCode::FailedPrecondition, e.to_string()))?;
        let owner = Principal::owner();
        if let (Some(rec), None) = inst::last_install(&home)
            && let Ok(s) = self.sessions.get(&owner, &rec.session_id)
            && installing(&s)
        {
            return Ok(mv1::InstallDSHBridgeResponse {
                session_id: rec.session_id,
                package_path: rec.package,
                ..Default::default()
            });
        }
        let p = inst::prepare_bridge(&home, SystemTime::now()).map_err(|e| cerr(ErrorCode::FailedPrecondition, e))?;
        let aided = std::env::current_exe().map_err(crate::plain)?.to_string_lossy().into_owned();
        // Registered and its session started together: never let go in between.
        let started = {
            let _g = self.dsh.project_mu.lock().await;
            let proj = bridge_project(&bridge_dir(&home));
            self.st.put_project(&proj)?;
            self.changes().project(&proj.id);
            let req = StartSessionRequest {
                agent: crate::defaults::DSH_AGENT.into(),
                project_id: AIDE_BRIDGE_PROJECT.into(),
                title: format!("安装 DSH 的 Aide 插件 {}", p.version),
                prompt: inst::install_prompt(&home, &p.package, &p.version, &aided),
                ..Default::default()
            };
            self.sessions.start(&owner, &req).await
        };
        let sess = match started {
            Ok(s) => s,
            Err(e) => {
                self.release_bridge_project();
                return Err(e);
            }
        };
        let rec = InstallRecord {
            session_id: sess.session_id.clone(),
            package: p.package.clone(),
            started_at: crate::go_time_json(SystemTime::now()),
        };
        inst::start_install(&home, &rec).map_err(crate::plain)?;
        self.audit_log(AuditRecord {
            kind: "dsh.bridge.install".into(),
            subject: "owner".into(),
            session: sess.session_id.clone(),
            decision: "allow".into(),
            detail: format!("package={} backup={}", p.package, p.backup),
            ..Default::default()
        });
        self.check_agents(true, std::time::Duration::ZERO); // the Connect page shows DSH at it at once
        Ok(mv1::InstallDSHBridgeResponse { session_id: sess.session_id, package_path: p.package, ..Default::default() })
    }

    /// `dshBridgeState`: the bridge as the owner is shown it: dsh_bridge,
    /// with how the last install handed to DSH went, and why it does not
    /// answer (工单 #307). Whether it is out of date is noted (工单 #283),
    /// and the install's project let go once no install works in it.
    pub(crate) async fn dsh_bridge_state(&self, home: &str) -> DSHBridge {
        let mut b = dsh_bridge(home).await;
        b.install = match self.dsh_bridge_install(home, b.state.as_known() == Some(BS::DSH_BRIDGE_STATE_RUNNING)) {
            Some(i) => buffa::MessageField::some(i),
            None => buffa::MessageField::none(),
        };
        let now = SystemTime::now();
        self.note_dsh_bridge_offline(home, &mut b, now);
        self.note_dsh_bridge_outdated(&mut b, now);
        self.release_bridge_project();
        b
    }

    /// `releaseBridgeProject`: lets the install's project go when it is
    /// registered and none of its sessions is at work: the install ended,
    /// reported or not. Only its record goes; its folder and its sessions
    /// stay (工单 #283).
    pub(crate) fn release_bridge_project(&self) {
        let Ok(_g) = self.dsh.project_mu.try_lock() else {
            return; // an install registers it now
        };
        if !matches!(self.st.project(AIDE_BRIDGE_PROJECT), Ok(Some(_))) {
            return;
        }
        if self.sessions.active_by_project().get(AIDE_BRIDGE_PROJECT).copied().unwrap_or(0) > 0 {
            return;
        }
        if let Err(e) = self.st.delete_project(AIDE_BRIDGE_PROJECT) {
            self.warn("the DSH plugin's install project not let go", &[("err", crate::text(&e))]);
            return;
        }
        self.forget_default_project(AIDE_BRIDGE_PROJECT);
        self.changes().project(AIDE_BRIDGE_PROJECT);
        self.audit_log(AuditRecord {
            kind: "dsh.bridge.project".into(),
            subject: "machine".into(),
            decision: "allow".into(),
            detail: format!("unregistered {AIDE_BRIDGE_PROJECT} (install ended; its folder kept)"),
            ..Default::default()
        });
    }

    fn dsh_bridge_install(&self, home: &str, running: bool) -> Option<DSHBridgeInstall> {
        let (rec, rep) = inst::last_install(home);
        let rec = rec?;
        let mut i = DSHBridgeInstall {
            session_id: rec.session_id.clone(),
            started_at: ts(crate::parse_go_time(&rec.started_at)),
            ..Default::default()
        };
        match &rep {
            Some(r) if r.ok && running => i.state = IS::DSH_BRIDGE_INSTALL_STATE_DONE.into(),
            Some(r) if r.ok => {
                i.state = IS::DSH_BRIDGE_INSTALL_STATE_RESTART.into();
                i.reason = r.reason.clone();
            }
            Some(r) => {
                i.state = IS::DSH_BRIDGE_INSTALL_STATE_FAILED.into();
                i.reason = r.reason.clone();
            }
            // No report, but the plugin answers: installed all the same.
            None if running => i.state = IS::DSH_BRIDGE_INSTALL_STATE_DONE.into(),
            None => match self.sessions.get(&Principal::owner(), &rec.session_id) {
                Ok(s) if installing(&s) => i.state = IS::DSH_BRIDGE_INSTALL_STATE_RUNNING.into(),
                _ => {
                    i.state = IS::DSH_BRIDGE_INSTALL_STATE_FAILED.into();
                    i.reason = "DSH 的安装任务已经结束，但没有回报结果：打开那个任务看它做到了哪一步。".into();
                }
            },
        }
        if let Some(r) = rep {
            i.reported_at = ts(crate::parse_go_time(&r.at));
        }
        Some(i)
    }

    /// `PrepareDSHBridge`: backs up DSH's configuration and writes the
    /// bridge plugin's package into the DSH home, for DSH Desktop to install.
    pub(crate) fn prepare_dsh_bridge(&self) -> Result<mv1::PrepareDSHBridgeResponse> {
        let home = self.dsh_home().map_err(crate::plain)?;
        let p = inst::prepare_bridge(&home, SystemTime::now()).map_err(|e| cerr(ErrorCode::FailedPrecondition, e))?;
        self.audit_log(AuditRecord {
            kind: "dsh.bridge.prepare".into(),
            subject: "owner".into(),
            decision: "allow".into(),
            detail: format!("package={} backup={}", p.package, p.backup),
            ..Default::default()
        });
        Ok(mv1::PrepareDSHBridgeResponse {
            package_path: p.package,
            version: p.version,
            backup_dir: p.backup,
            backed_up: p.backed_up,
            desktop_profile: p.desktop_profile,
            ..Default::default()
        })
    }
}

impl Sessions {
    /// `sessionProject`'s bridge part: the plugin's install project let go
    /// after its install, registered again in the folder the session works
    /// in, for a turn the owner asks of it after.
    pub(crate) fn bridge_project_again(&self, worktree: &str) -> Result<Option<Project>> {
        let dir = if worktree.is_empty() {
            let Some(n) = self.machine() else { return Ok(None) };
            let Ok(home) = n.dsh_home() else { return Ok(None) };
            bridge_dir(&home)
        } else {
            worktree.to_string()
        };
        let p = bridge_project(&dir);
        self.st.put_project(&p)?;
        if let Some(n) = self.machine() {
            n.changes().project(&p.id);
        }
        Ok(Some(p))
    }
}
