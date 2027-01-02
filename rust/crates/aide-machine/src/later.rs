//! Sessions the owner put off until a time ("稍后再看", Session.later). The
//! machine keeps it with the session, so every device of theirs agrees, and
//! says when the time came: no device needs a clock for it. Put off, a
//! session needs the owner for nothing; it stays so as its turn ends, and
//! is so no more once its agent asks something, it works again after being
//! at rest, the owner opens it when it is due, or it is archived.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use aide_proto::aide::session::v1::{Session, SessionLater, SetSessionLaterRequest};
use connectrpc::ErrorCode;
use tokio::task::AbortHandle;

use crate::rooms::time_of;
use crate::sessionmeta::{GoTime, PutOffMeta};
use crate::sessions::{Live, LiveState, Principal, PrincipalKind, Sessions};
use crate::store::SessionRow;
use crate::writer::clone_row;
use crate::{Result, cerr};

/// The longest the timer waits before it looks at the wall clock again: a
/// timer stands still while the computer sleeps (as a quota's resume).
const LOOK: Duration = Duration::from_secs(60);

/// The sessions put off and not due yet, and the one timer for the next.
#[derive(Default)]
pub(crate) struct Laters {
    until: HashMap<String, SystemTime>,
    timer: Option<AbortHandle>,
}

pub(crate) fn later_proto(m: &PutOffMeta) -> SessionLater {
    SessionLater { until: m.until.0.map(Into::into).into(), due: m.due, ..Default::default() }
}

impl Sessions {
    /// `SetSessionLater`: puts session req.session_id off until req.until,
    /// or, without one, takes that back. Not activity: updated_at stays.
    pub(crate) fn set_later(&self, p: &Principal, req: &SetSessionLaterRequest) -> Result<Session> {
        if p.kind != PrincipalKind::Owner {
            return Err(cerr(ErrorCode::PermissionDenied, "only the owner puts sessions off"));
        }
        let (l, _) = self.find(p, &req.session_id, false)?;
        let Some(l) = l else {
            return Err(cerr(
                ErrorCode::FailedPrecondition,
                format!("session {} is archived (read-only); unarchive it first", req.session_id),
            ));
        };
        let until = req.until.is_set().then(|| time_of(&req.until));
        // One too far off to be written down is refused with one gone by.
        if until.is_some_and(|t| t <= SystemTime::now() || crate::go_time_json(t).is_empty()) {
            return Err(cerr(ErrorCode::InvalidArgument, "until must be a time to come"));
        }
        let (changed, row) = {
            let mut st = l.mu.lock().unwrap();
            let to = until.map(|t| PutOffMeta { until: GoTime(Some(t)), due: false });
            (self.set_later_locked(&mut st, to), clone_row(&st.row))
        };
        if changed {
            self.changed(&l.id);
        }
        Ok(self.to_proto(&row))
    }

    /// Keeps until when a session is put off (None: it is not), and says
    /// whether that changed it; its mu is held.
    pub(crate) fn set_later_locked(&self, st: &mut LiveState, to: Option<PutOffMeta>) -> bool {
        if self.meta_of_row(&st.row).put_off == to {
            return false;
        }
        if !st.row.meta_loaded {
            st.row.meta = self.load_session_meta(&st.row.id);
            st.row.meta_loaded = true;
        }
        let wait = to.as_ref().filter(|m| !m.due).and_then(|m| m.until.0);
        st.row.meta.put_off = to;
        self.save_session_meta(&st.row.id, &st.row.meta);
        let mut ls = self.laters.lock().unwrap();
        match wait {
            Some(t) => ls.until.insert(st.row.id.clone(), t),
            None => ls.until.remove(&st.row.id),
        };
        self.arm_laters(&mut ls);
        true
    }

    /// The owner opened a session: if it was due, they have come back to it.
    pub(crate) fn opened_later(&self, l: &Live) {
        let changed = {
            let mut st = l.mu.lock().unwrap();
            self.meta_of_row(&st.row).put_off.is_some_and(|m| m.due) && self.set_later_locked(&mut st, None)
        };
        if changed {
            self.changed(&l.id);
        }
    }

    /// Whether the owner put session id off and its time has not come.
    pub(crate) fn put_off(&self, id: &str) -> bool {
        self.laters.lock().unwrap().until.contains_key(id)
    }

    /// A session read back as aided starts: put off still, or due now if
    /// its time passed meanwhile.
    pub(crate) fn load_later(&self, r: &mut SessionRow) {
        let Some(m) = r.meta.put_off.as_mut().filter(|m| !m.due) else { return };
        let at = m.until.0.unwrap_or(SystemTime::UNIX_EPOCH);
        if at <= SystemTime::now() {
            m.due = true;
            self.save_session_meta(&r.id, &r.meta);
            return;
        }
        let mut ls = self.laters.lock().unwrap();
        ls.until.insert(r.id.clone(), at);
        self.arm_laters(&mut ls);
    }

    /// The timer set for the next session due; none while none is put off.
    fn arm_laters(&self, ls: &mut Laters) {
        if let Some(t) = ls.timer.take() {
            t.abort();
        }
        let Some(next) = ls.until.values().min() else { return };
        let Ok(rt) = tokio::runtime::Handle::try_current() else { return };
        let left = next.duration_since(SystemTime::now()).unwrap_or_default().min(LOOK);
        let me = self.arc().as_ref().map(Arc::downgrade).unwrap_or_default();
        let t = rt.spawn(async move {
            tokio::time::sleep(left).await;
            if let Some(s) = me.upgrade() {
                s.laters_due();
            }
        });
        ls.timer = Some(t.abort_handle());
    }

    /// The sessions whose time came are due, and every device hears of it.
    fn laters_due(&self) {
        let now = SystemTime::now();
        let due: Vec<String> = {
            let mut ls = self.laters.lock().unwrap();
            ls.timer = None; // the one running this
            let due = ls.until.iter().filter(|(_, t)| **t <= now).map(|(id, _)| id.clone()).collect();
            ls.until.retain(|_, t| *t > now);
            self.arm_laters(&mut ls);
            due
        };
        for id in due {
            let Some(l) = self.live(&id) else { continue };
            let changed = {
                let mut st = l.mu.lock().unwrap();
                // Taken back, or put off again, meanwhile: not due.
                match self.meta_of_row(&st.row).put_off {
                    Some(m) if !m.due && m.until.0.is_some_and(|t| t <= now) => {
                        self.set_later_locked(&mut st, Some(PutOffMeta { due: true, ..m }))
                    }
                    _ => false,
                }
            };
            if changed {
                self.changed(&id);
            }
        }
    }

    /// The timer stopped (the machine closes); what is put off stays kept.
    pub(crate) fn stop_laters(&self) {
        if let Some(t) = self.laters.lock().unwrap().timer.take() {
            t.abort();
        }
    }
}
