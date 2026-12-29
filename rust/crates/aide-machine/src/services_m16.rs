//! M1.6's calls: the owner's draft of a session's next message
//! (SetSessionDraft, drafts.rs) and a file a session keeps
//! (ReadAttachment, shown.rs).

use std::sync::Arc;

use aide_proto::aide::session::v1 as sv1;

use crate::sessions::Principal;
use crate::{Machine, Result};

impl Machine {
    pub(crate) async fn rpc_set_session_draft(
        self: &Arc<Self>,
        p: Principal,
        req: sv1::SetSessionDraftRequest,
    ) -> Result<sv1::Session> {
        self.sessions.set_draft(&p, &req)
    }

    pub(crate) async fn rpc_read_attachment(
        self: &Arc<Self>,
        p: Principal,
        req: sv1::ReadAttachmentRequest,
    ) -> Result<sv1::ReadAttachmentResponse> {
        let s = self.sessions.clone();
        tokio::task::spawn_blocking(move || s.read_attachment(&p, &req)).await.unwrap_or_else(|e| Err(crate::plain(e)))
    }
}
