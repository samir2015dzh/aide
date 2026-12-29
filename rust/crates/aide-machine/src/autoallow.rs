//! `autoallow.go`'s call: a live session's ACP scoped read-only
//! auto-allow setting changes (工单 #210). The session metadata it keeps is
//! sessionmeta.rs's.

use aide_proto::aide::session::v1::Session;
use connectrpc::ErrorCode;

use crate::audit::AuditRecord;
use crate::sessionmeta::normalize_auto_allow_scope;
use crate::sessions::{Principal, PrincipalKind, Sessions};
use crate::writer::clone_row;
use crate::{Result, cerr};

fn or_off(s: &str) -> &str {
    if s.is_empty() { "off" } else { s }
}

impl Sessions {
    /// `SetAutoAllow`.
    pub(crate) fn set_auto_allow(&self, p: &Principal, id: &str, raw_scope: &str) -> Result<Session> {
        let (l, _) = self.find(p, id, p.kind != PrincipalKind::Owner)?;
        let Some(l) = l else {
            return Err(cerr(
                ErrorCode::FailedPrecondition,
                format!("session {id} is archived (read-only); unarchive it first"),
            ));
        };
        let scope = normalize_auto_allow_scope(raw_scope)?;
        let (from, ps, row) = {
            let mut st = l.mu.lock().unwrap();
            if !st.row.meta_loaded {
                st.row.meta = self.load_session_meta(id);
                st.row.meta_loaded = true;
            }
            let from = std::mem::replace(&mut st.row.meta.acp_auto_allow, scope.clone());
            self.save_session_meta(id, &st.row.meta);
            (from, st.sess.clone(), clone_row(&st.row))
        };
        if let Some(ps) = &ps
            && let Some(setter) = ps.as_auto_allow_setter()
        {
            setter.set_auto_allow(&scope);
        }
        self.audit_log(AuditRecord {
            kind: "session.auto_allow".into(),
            subject: p.id(),
            session: id.into(),
            decision: "allow".into(),
            detail: format!("from={} to={} live={}", or_off(&from), or_off(&scope), ps.is_some()),
            ..Default::default()
        });
        self.changed(id);
        Ok(self.to_proto(&row))
    }
}
