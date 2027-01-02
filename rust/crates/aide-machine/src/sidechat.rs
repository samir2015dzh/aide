//! Side chats: short questions beside a session, answered by an agent that
//! has read its conversation and can change nothing. A side chat is a
//! session of its own, its row naming the one it is beside (side_of): it
//! works in that one's folder, on a copy of its conversation, and is in no
//! list, watch, count or notice. The provider holds its agent to changing
//! nothing (StartSpec::side), which is why only some have one
//! (Capabilities::side_chat). It goes with the session it is beside.

use std::sync::Arc;

use aide_proto::aide::session::v1::{GetSideChatResponse, Session, StartSessionRequest, StartSideChatRequest};
use buffa::MessageField;
use connectrpc::ErrorCode;

use crate::Result;
use crate::sessions::{Live, Principal, Sessions, SideOf, StartOpts, reason};
use crate::store::{SessionRow, Store};

/// What the agent is told before the first question: its conversation is a
/// copy, and it must not go on with the work in it.
pub(crate) const SIDE_NOTICE: &str = "[Aide] This is a side chat. Everything above is a copy of another session's conversation, which goes on by itself: do not continue its task. The owner has a short question about it or about the files here. Only answer, briefly, in the language of the question. You can read files; you cannot change them or run commands, so do not try. If something is unclear, ask in your reply.\n\n";

/// Why a side chat can't start with nothing to copy.
pub(crate) const NOTHING_TO_READ: &str =
    "the session it is beside has no conversation yet: ask again once its agent has answered";

/// Refuses r when it is a side chat, for what would make it more than one.
pub(crate) fn not_side(r: &SessionRow) -> Result<()> {
    if r.side_of.is_empty() {
        return Ok(());
    }
    Err(reason(
        ErrorCode::FailedPrecondition,
        "side_chat",
        format!("{} is a side chat: it only answers", r.id),
        &[("session", &r.id)],
    ))
}

/// Answers a question of a side chat's agent: a side chat never waits.
pub(crate) async fn decline(ps: &Arc<dyn aide_provider::Session>, question: &str) {
    let reply = aide_provider::Reply {
        declined: true,
        message: "This is a side chat: ask in your reply instead.".into(),
        ..Default::default()
    };
    let _ = ps.answer(question, reply).await;
}

fn side_ref_key(agent: &str, r#ref: &str) -> String {
    format!("side_ref/{agent}/{}", r#ref)
}

impl Store {
    /// Notes that agent's conversation ref is a side chat's, kept after it is
    /// deleted: the agent's own files still have it, and it is none to list.
    pub(crate) fn note_side_ref(&self, agent: &str, r#ref: &str) -> Result<()> {
        self.set(&side_ref_key(agent, r#ref), b"1")
    }

    pub(crate) fn is_side_ref(&self, agent: &str, r#ref: &str) -> bool {
        matches!(self.get(&side_ref_key(agent, r#ref)), Ok(Some(_)))
    }
}

impl Sessions {
    /// The side chats beside session id, the newest first: one, but while
    /// another takes its place.
    fn side_chats(&self, id: &str) -> Vec<Arc<Live>> {
        let mut out: Vec<Arc<Live>> = self.all_live().into_iter().filter(|l| l.side_of == id).collect();
        out.sort_by(|a, b| b.id.cmp(&a.id)); // ids are ULIDs: by when they were made
        out
    }

    /// `StartSideChat`.
    pub(crate) async fn start_side_chat(&self, p: &Principal, req: &StartSideChatRequest) -> Result<Session> {
        let (l, r) = self.find(p, &req.session_id, false)?;
        not_side(&r)?;
        if l.is_none() {
            return Err(reason(
                ErrorCode::FailedPrecondition,
                "session_archived",
                format!("session {} is archived: unarchive it to ask beside it", r.id),
                &[("session", &r.id)],
            ));
        }
        if !crate::acpregistry::default_capabilities_for(&r.agent, true).side_chat {
            return Err(reason(
                ErrorCode::FailedPrecondition,
                "side_chat_unsupported",
                format!("{} can't be held to changing nothing, so it has no side chat", r.agent),
                &[("agent", &r.agent)],
            ));
        }
        if r.provider_ref.is_empty() {
            return Err(reason(
                ErrorCode::FailedPrecondition,
                "side_chat_too_early",
                NOTHING_TO_READ,
                &[("session", &r.id)],
            ));
        }
        let start = StartSessionRequest {
            idempotency_key: req.idempotency_key.clone(),
            project_id: r.project_id.clone(),
            agent: r.agent.clone(),
            prompt: req.text.clone(),
            // Named, so that no model is asked for a title.
            title: format!("Side chat: {}", r.title),
            model: r.model.clone(),
            effort: r.effort.clone(),
            ..Default::default()
        };
        let opts = StartOpts {
            side: Some(SideOf { id: r.id.clone(), account: r.account.clone() }),
            in_place_dir: r.worktree.clone(),
            ..Default::default()
        };
        let s = self.start_with(p, &start, opts).await?;
        self.delete_side_chats(&r.id, &s.session_id).await;
        Ok(s)
    }

    /// `GetSideChat`.
    pub(crate) fn get_side_chat(&self, p: &Principal, id: &str) -> Result<GetSideChatResponse> {
        self.find(p, id, false)?;
        let side = self.side_chats(id).first().map(|l| self.to_proto(&l.mu.lock().unwrap().row));
        Ok(GetSideChatResponse { session: side.map(MessageField::some).unwrap_or_default(), ..Default::default() })
    }

    /// Deletes the side chats beside session id but keep.
    pub(crate) async fn delete_side_chats(&self, id: &str, keep: &str) {
        for l in self.side_chats(id) {
            if l.id != keep
                && let Err(e) = self.delete(&Principal::owner(), &l.id).await
            {
                self.warn("deleting a side chat", &[("session", l.id.clone()), ("err", e.to_string())]);
            }
        }
    }

    /// The conversation l, a side chat, is beside, as its agent names it ("":
    /// it has none now); None: l is no side chat.
    pub(crate) fn conversation_beside(&self, l: &Live) -> Option<String> {
        if l.side_of.is_empty() {
            return None;
        }
        let main = self.live(&l.side_of);
        Some(main.map(|m| m.mu.lock().unwrap().row.provider_ref.clone()).unwrap_or_default())
    }

    /// Takes out of rows, the sessions not archived, and deletes the side
    /// chats whose session went as aided stopped.
    pub(crate) fn forget_lone_side_chats(&self, rows: &mut Vec<SessionRow>) -> Result<()> {
        let there: std::collections::HashSet<String> = rows.iter().map(|r| r.id.clone()).collect();
        let (keep, lone) = std::mem::take(rows)
            .into_iter()
            .partition(|r: &SessionRow| r.side_of.is_empty() || there.contains(&r.side_of));
        *rows = keep;
        for r in lone {
            self.st.delete_session(&r)?;
        }
        Ok(())
    }
}
