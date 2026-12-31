//! What DSH did in a session after DSH Desktop went away under its turn
//! (工单 #323). Aide has the turn as cut short, and hears of the session
//! again only with its next message; but DSH Desktop, open again, may go on
//! with it by itself (its session-auto-resume) or because the owner did
//! there. Those turns, once over, are taken from DSH's own log into the
//! session: it is done then, with what it said, and whoever asked is told.

use std::path::Path;
use std::sync::Arc;
use std::time::SystemTime;

use aide_proto::aide::session::v1::__buffa::oneof::session_event::Kind;
use aide_proto::aide::session::v1::{FailureKind, SessionEvent, SessionStatus, TurnCompleted};
use aide_provider::acp::dshnative;
use aide_provider::{Event, EventKind, Failure};

use crate::defaults::DSH_AGENT;
use crate::dshattach::DshAttacher;
use crate::sessions::{Live, LiveState, Sessions, event};

/// A turn DSH ran by itself, or the owner in DSH Desktop.
struct Turn {
    /// What the owner wrote there; "": nothing.
    by: String,
    said: Vec<Kind>,
    end: TurnCompleted,
}

/// The session's last turn was cut short as its agent went, and nothing
/// goes on in it here.
fn cut_short(st: &LiveState) -> bool {
    st.row.agent == DSH_AGENT
        && !st.row.provider_ref.is_empty()
        && at_rest(st)
        && st.row.progress.last_failure.as_option().is_some_and(|f| f.kind == FailureKind::FAILURE_KIND_AGENT_CRASHED)
}

fn at_rest(st: &LiveState) -> bool {
    let status = st.row.status;
    st.sess.is_none()
        && (status == SessionStatus::SESSION_STATUS_CRASHED || status == SessionStatus::SESSION_STATUS_IDLE)
}

fn cut(end: &TurnCompleted) -> bool {
    end.failure.as_option().is_some_and(|f| f.kind == FailureKind::FAILURE_KIND_AGENT_CRASHED)
}

/// The turns in DSH's log after the one of Aide's last message, once the
/// last of them is over; and what that one said at last, if DSH did end it
/// though Aide never heard.
fn turns_since(events: Vec<SessionEvent>) -> Vec<Turn> {
    let ours = |k: &Option<Kind>| matches!(k, Some(Kind::UserMessage(m)) if !m.client_message_ids.is_empty());
    let Some(at) = events.iter().rposition(|e| ours(&e.kind)) else { return Vec::new() };
    let mut turns = Vec::new();
    let mut now: Option<(String, Vec<Kind>)> = None;
    let mut unheard = None;
    for k in events.into_iter().skip(at).filter_map(|e| e.kind) {
        match (k, &mut now) {
            (Kind::AgentMessage(m), None) if turns.is_empty() => unheard = Some(Kind::AgentMessage(m)),
            (Kind::TurnCompleted(end), None) if turns.is_empty() && !end.is_error => {
                turns.push(Turn { by: String::new(), said: unheard.take().into_iter().collect(), end: *end });
            }
            (Kind::TurnStarted(_), _) => now = Some(Default::default()),
            (Kind::TurnCompleted(end), Some(_)) => {
                let (by, said) = now.take().unwrap_or_default();
                turns.push(Turn { by, said, end: *end });
            }
            (Kind::UserMessage(m), Some((by, _))) if by.is_empty() => *by = m.text,
            (
                k @ (Kind::AgentMessage(_) | Kind::ToolCall(_) | Kind::ToolResult(_) | Kind::Status(_)),
                Some((_, said)),
            ) => said.push(k),
            _ => {}
        }
    }
    // At work still, or cut short again: once it is over.
    if now.is_some() || turns.last().is_some_and(|t| cut(&t.end)) {
        return Vec::new();
    }
    turns
}

/// When a session's log was last written.
fn written(dir: &Path) -> Option<SystemTime> {
    std::fs::read_dir(dir).ok()?.flatten().filter_map(|f| f.metadata().ok()?.modified().ok()).max()
}

impl Sessions {
    /// Looks in DSH's log of each session cut short, when it was written to
    /// since the last look.
    pub(crate) async fn catch_up_dsh(&self, home: &str, a: &mut DshAttacher) {
        let refs: Vec<(Arc<Live>, String)> = self
            .all_live()
            .into_iter()
            .filter_map(|l| {
                let id = {
                    let st = l.mu.lock().unwrap();
                    cut_short(&st).then(|| st.row.provider_ref.clone())?
                };
                Some((l, id))
            })
            .collect();
        a.logs_read.retain(|id, _| refs.iter().any(|(_, r)| r == id));
        for (l, id) in refs {
            let Some(at) = dshnative::session_dir(home, &id).ok().and_then(|d| written(&d)) else { continue };
            if a.logs_read.insert(id.clone(), at) == Some(at) {
                continue;
            }
            let home = home.to_string();
            let read = tokio::task::spawn_blocking(move || dshnative::read(&home, &id)).await;
            let Ok(Ok((_, Some(events)))) = read else { continue };
            for t in turns_since(events) {
                if !self.take_dsh_turn(&l, t).await {
                    break;
                }
            }
        }
    }

    /// Records t as a turn of the session: false when something goes on in
    /// it here by now.
    async fn take_dsh_turn(&self, l: &Arc<Live>, t: Turn) -> bool {
        let by = format!("DSH Desktop: {}", t.by);
        let Some(turn) = self.begin_woken(l, by.strip_suffix(": ").unwrap_or(&by), at_rest) else { return false };
        self.info("DSH went on with a session by itself", &[("session", l.id.clone()), ("turn", turn.to_string())]);
        let mut text = String::new();
        for k in t.said {
            match &k {
                Kind::AgentMessage(m) => text = m.text.clone(),
                Kind::ToolCall(_) => l.mu.lock().unwrap().may_have_edits = true,
                _ => {}
            }
            self.emit(l, event(k));
        }
        let failure =
            t.end.failure.into_option().map(|f| Failure::new(f.kind.as_known().unwrap_or_default(), f.message));
        if let Some(f) = &failure {
            text = f.message.clone();
        }
        let e =
            Event { kind: EventKind::TurnCompleted, is_error: failure.is_some(), text, failure, ..Default::default() };
        self.complete_turn(l, e, SessionStatus::SESSION_STATUS_IDLE).await;
        true
    }
}
