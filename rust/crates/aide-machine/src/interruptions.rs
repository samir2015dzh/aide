//! `interruptions.go`: what a session's last turn left broken off, put
//! away by the owner (工单 #306). Which sessions are broken off, and why,
//! the apps work out from what the session already says (packages/core
//! interruptions.ts, the Android app's Interruptions.kt); the machine keeps
//! only that the owner put it away, so every device of theirs agrees, and
//! takes it back as the session works again: what breaks off later shows
//! again.

use aide_proto::aide::session::v1::{Session, SetInterruptionDismissedRequest};
use connectrpc::ErrorCode;

use crate::sessions::{LiveState, Principal, PrincipalKind, Sessions, turn_busy};
use crate::writer::clone_row;
use crate::{Result, cerr};

impl Sessions {
    /// `SetInterruptionDismissed`: puts away what session req.session_id's
    /// last turn left broken off, or brings it back. Not activity:
    /// updated_at stays. A session at work has nothing to put away, and an
    /// archived one is refused.
    pub(crate) fn set_interruption_dismissed(
        &self,
        p: &Principal,
        req: &SetInterruptionDismissedRequest,
    ) -> Result<Session> {
        if p.kind != PrincipalKind::Owner {
            return Err(cerr(ErrorCode::PermissionDenied, "only the owner puts away an unfinished session"));
        }
        let (l, _) = self.find(p, &req.session_id, false)?;
        let Some(l) = l else {
            return Err(cerr(
                ErrorCode::FailedPrecondition,
                format!("session {} is archived (read-only); unarchive it first", req.session_id),
            ));
        };
        let (changed, row) = {
            let mut st = l.mu.lock().unwrap();
            let on = req.dismissed && !turn_busy(st.row.status);
            let changed = self.set_dismissed_locked(&mut st, on);
            (changed, clone_row(&st.row))
        };
        if changed {
            crate::pending_m37::changed(self, &l.id);
        }
        Ok(self.to_proto(&row))
    }

    /// `setDismissedLocked`: keeps whether the owner put away what the
    /// session's last turn left broken off, and says whether that changed
    /// it; its mu is held.
    pub(crate) fn set_dismissed_locked(&self, st: &mut LiveState, on: bool) -> bool {
        if self.meta_of_row(&st.row).interruption_dismissed == on {
            return false;
        }
        if !st.row.meta_loaded {
            st.row.meta = self.load_session_meta(&st.row.id);
            st.row.meta_loaded = true;
        }
        st.row.meta.interruption_dismissed = on;
        self.save_session_meta(&st.row.id, &st.row.meta);
        true
    }
}
