//! `selfupdate.go`: Aide updating itself on this machine from the owner's
//! devices (docs/machine-updates.md §8).

use aide_proto::aide::machine::v1::{SelfUpdate, UpdateMachineResponse};
use connectrpc::ErrorCode;
use futures_util::future::BoxFuture;

use crate::pending_m17::{AuditRecord, audit_log};
use crate::{Machine, Result, cerr, go_text};

/// `Updater`: updates Aide itself on this machine (internal/update's
/// Remote, which aided sets).
pub trait Updater: Send + Sync {
    /// `Status`: what the owner's devices show of it.
    fn status(&self) -> SelfUpdate;
    /// `Update`: looks for a newer release and installs it, now or, while
    /// busy() > 0 and not now, once busy() is 0; aided then restarts on it.
    fn update<'a>(
        &'a self,
        now: bool,
        busy: Box<dyn Fn() -> usize + Send + Sync + 'a>,
    ) -> BoxFuture<'a, Result<UpdateMachineResponse>>;
}

impl Machine {
    /// `UpdateMachine`: updates Aide here as `aided update` does, for the
    /// owner's device that asked.
    pub async fn update_machine(&self, now: bool) -> Result<UpdateMachineResponse> {
        let why = self.cfg.updater.as_ref().map(|u| u.status().unsupported).unwrap_or_else(|| "manual".into());
        match why.as_str() {
            "" => {}
            "app" => {
                return Err(aide_peer::reason::new(
                    ErrorCode::FailedPrecondition,
                    "update_by_app",
                    "Aide on this machine is the Aide app's, which updates it",
                    &[],
                ));
            }
            _ => {
                return Err(aide_peer::reason::new(
                    ErrorCode::FailedPrecondition,
                    "update_by_hand",
                    "aided does not run as its service on this machine, so nothing would start the new version: update it there with `aided update`",
                    &[],
                ));
            }
        }
        let u = self.cfg.updater.as_ref().expect("an updater that is supported");
        let s = self.sessions.clone();
        let r = u.update(now, Box::new(move || s.busy())).await;
        let (detail, r) = match r {
            Ok(res) => (format!("{} → {}: {} (busy {})", res.version, res.latest, res.outcome, res.busy), Ok(res)),
            Err(e) => (go_text(&e), Err(cerr(ErrorCode::FailedPrecondition, go_text(&e)))),
        };
        audit_log(AuditRecord {
            kind: "machine".into(),
            subject: "owner".into(),
            action: "update".into(),
            detail,
            ..Default::default()
        });
        r
    }
}
