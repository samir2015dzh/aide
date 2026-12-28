//! `herlegacy.go`: Her is no longer part of Aide. What is left is for the
//! machines that ran her once: saying so to the apps that still ask, and
//! letting go of what she kept. Her home's erasing (`HerData`, `EraseHer`,
//! `eraseHerHome`) is M1.7's, in erase.rs.

use aide_proto::aide::machine::v1::HerStatus;
use connectrpc::ErrorCode;

use crate::{Machine, Result, cerr};

/// kHerGrant and kHerNews were hers on the mesh (erase.rs has kHer).
const K_HER_GRANT: &str = "her_grant";
const K_HER_NEWS: &str = "her_news";

/// `herRemoved`: HerStatus.unsupported on every machine now: an app from
/// before reads it as a machine that can't run Her, not as one to update.
const HER_REMOVED: &str = "removed";

/// setHer's answers, which the owner's device reads.
pub(crate) const HER_OFF: &str = "Her is off";
pub(crate) const HER_ERASED: &str = "Her is off, and her data is erased";

impl Machine {
    /// `herStatus`: this machine has no Her, and whether her data from
    /// then is still here (`herData`, as M1.7's `herDataKept` reads it).
    pub(crate) fn her_status(&self) -> HerStatus {
        HerStatus { unsupported: HER_REMOVED.into(), data: crate::erase::her_kept_of(self), ..Default::default() }
    }

    /// `setHer`: AdminCommand.set_her from an app that still has the
    /// switch. On: refused. Off: it is off already; with erase her data
    /// goes, as the app asked.
    pub(crate) fn set_her(&self, on: bool, erase: bool) -> Result<String> {
        if on {
            return Err(cerr(ErrorCode::FailedPrecondition, "Aide no longer has Her: update the app on this device"));
        }
        if !erase {
            return Ok(HER_OFF.into());
        }
        if let Err(e) = crate::erase::erase_her_home(self) {
            return Ok(format!("{HER_OFF}, but her data stays: {}", crate::text(&e)));
        }
        Ok(HER_ERASED.into())
    }

    /// `forgetHer`: drops what a machine kept for Her as one of the owner's
    /// agents: her grant and the news that waited for her, her client key
    /// and her inbox key. The grant itself is the owner's to revoke;
    /// without the keys nobody can use it.
    pub(crate) fn forget_her(&self) {
        for k in [K_HER_GRANT, K_HER_NEWS] {
            if self.st.get(k).ok().flatten().is_some_and(|v| !v.is_empty()) {
                let _ = self.st.set(k, &[]);
            }
        }
        let keys = self.cfg.data_dir.join("keys");
        for p in [keys.join("her.key"), keys.join("her-inbox.key")] {
            if std::fs::remove_file(&p).is_ok() {
                self.info("Her's key removed: Aide no longer has Her", &[("path", p.to_string_lossy().into_owned())]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    use crate::machine::{Config, Providers};

    fn open(dir: &std::path::Path) -> Arc<Machine> {
        Machine::open_for_test(Config {
            data_dir: dir.to_path_buf(),
            log: Some(Arc::new(|_, _, _| {})),
            providers: Providers::new(),
            ..Default::default()
        })
        .unwrap()
        .shared()
    }

    /// TestHerStatusSaysRemoved, and setHer's answers (TestHerDataFromBefore's
    /// first part; her home's erasing is erase.rs's, its $HER_HOME the
    /// login shell's).
    #[test]
    fn her_status_says_removed() {
        let d = tempfile::tempdir().unwrap();
        let n = open(d.path());
        let st = n.status().her.into_option().unwrap();
        assert_eq!(st.unsupported, HER_REMOVED);
        assert!(!st.enabled && !st.data, "{st:?}");
        assert_eq!(n.set_her(true, false).unwrap_err().code, ErrorCode::FailedPrecondition);
        assert_eq!(n.set_her(false, false).unwrap(), HER_OFF);
        n.close();
    }

    /// TestHerKeysForgotten: her keys and her grant go when the machine
    /// starts.
    #[test]
    fn her_keys_forgotten() {
        let d = tempfile::tempdir().unwrap();
        let keys = d.path().join("keys");
        std::fs::create_dir_all(&keys).unwrap();
        for name in ["her.key", "her-inbox.key"] {
            std::fs::write(keys.join(name), "k").unwrap();
        }
        let n = open(d.path());
        n.st.set(K_HER_GRANT, b"signed").unwrap();
        n.close();
        std::fs::write(keys.join("her.key"), "k").unwrap();
        let n = open(d.path());
        n.forget_her(); // as Open's load_state does
        for name in ["her.key", "her-inbox.key"] {
            assert!(!keys.join(name).exists(), "{name} is still there");
        }
        assert!(n.st.get(K_HER_GRANT).unwrap().unwrap_or_default().is_empty(), "her grant is still kept");
        n.close();
    }
}
