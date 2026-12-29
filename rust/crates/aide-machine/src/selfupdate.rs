//! `selfupdate.go`: Aide updating itself on this machine from the owner's
//! devices (docs/machine-updates.md §8).

use aide_proto::aide::machine::v1::{SelfUpdate, UpdateMachineResponse};
use connectrpc::ErrorCode;
use futures_util::future::BoxFuture;

use crate::audit::AuditRecord;
use crate::{Machine, Result, cerr};

/// `Updater`: updates Aide itself on this machine (internal/update's
/// Remote, which aided sets).
pub trait Updater: Send + Sync {
    /// `Status`: what the owner's devices show of it.
    fn status(&self) -> SelfUpdate;
    /// `Update`: looks for a newer release and installs it, now or, while
    /// busy() > 0 and not now, once busy() is 0; aided then restarts on it.
    fn update(
        &self,
        now: bool,
        busy: Box<dyn Fn() -> usize + Send + Sync>,
    ) -> BoxFuture<'_, std::result::Result<UpdateMachineResponse, String>>;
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
            Err(e) => (e.clone(), Err(cerr(ErrorCode::FailedPrecondition, e))),
        };
        self.audit_log(AuditRecord {
            kind: "machine".into(),
            subject: "owner".into(),
            action: "update".into(),
            detail,
            ..Default::default()
        });
        r
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use aide_proto::aide::machine::v1::UpdateMachineRequest;

    use super::*;
    use crate::sessions::Principal;

    /// An updater that takes note of what it was asked; why says it can't.
    #[derive(Default)]
    struct FakeUpdater {
        why: Mutex<String>,
        asked: Mutex<Option<(bool, usize)>>,
    }

    impl Updater for FakeUpdater {
        fn status(&self) -> SelfUpdate {
            SelfUpdate {
                available: "0.2.0".into(),
                unsupported: self.why.lock().unwrap().clone(),
                ..Default::default()
            }
        }
        fn update(
            &self,
            now: bool,
            busy: Box<dyn Fn() -> usize + Send + Sync>,
        ) -> BoxFuture<'_, std::result::Result<UpdateMachineResponse, String>> {
            *self.asked.lock().unwrap() = Some((now, busy()));
            Box::pin(async { Ok(UpdateMachineResponse { outcome: "updating".into(), ..Default::default() }) })
        }
    }

    fn machine(updater: Option<Arc<dyn Updater>>) -> (tempfile::TempDir, Arc<Machine>) {
        let dir = tempfile::tempdir().unwrap();
        let n = Machine::open_for_test(crate::Config {
            data_dir: dir.path().to_path_buf(),
            log: Some(Arc::new(|_, _, _| {})),
            updater,
            ..Default::default()
        })
        .unwrap()
        .shared();
        (dir, n)
    }

    /// TestUpdateMachine (工单 #250): the owner's device updates Aide on a
    /// machine: its status says whether it can and what is out (to the owner
    /// only), the update gets the sessions a restart would stop, and where
    /// it can't, it says why. A client may not.
    #[tokio::test]
    async fn update_machine() {
        let ask = async |n: &Arc<Machine>, p: Principal, now: bool| {
            n.rpc_update_machine(p, UpdateMachineRequest { now, ..Default::default() }).await
        };
        let client = || Principal::client("c_1", Default::default());
        let refused = |r: Result<UpdateMachineResponse>, code: ErrorCode, says: &str| {
            let e = r.expect_err("updated");
            assert!(e.code == code && crate::text(&e).contains(says), "{e:?}");
        };

        // No updater (nothing set): by hand.
        let (_dir, n) = machine(None);
        assert_eq!(n.status().self_update.unsupported, "manual");
        refused(ask(&n, Principal::owner(), false).await, ErrorCode::FailedPrecondition, "aided update");
        n.close();

        let f = Arc::new(FakeUpdater::default());
        let (_dir, n) = machine(Some(f.clone()));
        let st = n.status_for(Some(&Principal::owner())).self_update;
        assert!(st.is_set() && st.unsupported.is_empty() && st.available == "0.2.0", "the owner's status: {st:?}");
        assert!(n.status_for(Some(&client())).self_update.is_unset(), "a client's status");
        assert_eq!(ask(&n, Principal::owner(), true).await.unwrap().outcome, "updating");
        assert_eq!(*f.asked.lock().unwrap(), Some((true, n.sessions.busy())), "now, busy");
        refused(ask(&n, client(), false).await, ErrorCode::PermissionDenied, "");
        *f.why.lock().unwrap() = "app".into();
        refused(ask(&n, Principal::owner(), false).await, ErrorCode::FailedPrecondition, "Aide app");
        n.close();
    }
}
