//! `drafts.go`: the owner's draft of a session's next message, kept with
//! the session so every device of the owner's goes on with it (工单 #296):
//! text only (files stay on the device they were added on), of the owner's
//! own sessions. Devices write it a moment after the typing stops; each
//! keeps what it wrote or took last, and takes a later one only while it
//! has nothing unwritten of its own: the last write wins, never over words
//! being typed.

use std::time::{Duration, SystemTime};

use aide_proto::aide::session::v1::{Session, SessionDraft, SessionStatus, SetSessionDraftRequest};
use buffa::MessageField;
use connectrpc::ErrorCode;

use crate::sessionmeta::{DraftMeta, GoTime};
use crate::sessions::{Principal, PrincipalKind, Sessions};
use crate::{Result, cerr};

/// `maxDraft`: the most a kept draft holds, in bytes.
pub(crate) const MAX_DRAFT: usize = 64 << 10;

/// `draftMeta.proto`.
pub(crate) fn draft_proto(d: &DraftMeta) -> SessionDraft {
    let at = match d.at.0 {
        Some(t) => t.into(),
        // Go's zero time, 0001-01-01T00:00:00Z.
        None => buffa_types::google::protobuf::Timestamp { seconds: -62135596800, ..Default::default() },
    };
    SessionDraft { text: d.text.clone(), updated_at: MessageField::some(at), ..Default::default() }
}

/// `time.Now().UTC().Truncate(time.Millisecond)`.
fn now_ms() -> SystemTime {
    let d = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default();
    SystemTime::UNIX_EPOCH + Duration::from_millis(d.as_millis() as u64)
}

impl Sessions {
    /// `SetDraft` (SessionService.SetSessionDraft): the words the owner is
    /// writing to a session are kept.
    pub(crate) fn set_draft(&self, p: &Principal, req: &SetSessionDraftRequest) -> Result<Session> {
        if p.kind != PrincipalKind::Owner {
            return Err(cerr(ErrorCode::PermissionDenied, "only the owner's devices keep the owner's drafts"));
        }
        if req.text.len() > MAX_DRAFT {
            return Err(cerr(ErrorCode::InvalidArgument, format!("a draft is kept up to {MAX_DRAFT} bytes")));
        }
        let (l, r) = self.find(p, &req.session_id, true)?;
        if l.is_none() || r.status == SessionStatus::SESSION_STATUS_ARCHIVED {
            return Err(cerr(
                ErrorCode::FailedPrecondition,
                format!("session {} is archived (read-only); unarchive it first", req.session_id),
            ));
        }
        self.edit_meta(&req.session_id, |m| {
            match &m.draft {
                Some(d) if d.text == req.text => return false,
                None if req.text.is_empty() => return false,
                _ => {}
            }
            let mut at = now_ms();
            if let Some(prev) = m.draft.as_ref().and_then(|d| d.at.0)
                && at <= prev
            {
                // A later write reads later, whatever the clock did.
                at = prev + Duration::from_millis(1);
            }
            m.draft = Some(DraftMeta { text: req.text.clone(), at: GoTime(Some(at)) });
            true
        });
        self.get(p, &req.session_id)
    }
}

/// `ownersOnly`: sess as p reads it: the owner's draft is the owner's
/// alone.
pub(crate) fn owners_only(p: &Principal, mut sess: Session) -> Session {
    if p.kind != PrincipalKind::Owner {
        sess.draft = MessageField::none();
    }
    sess
}
