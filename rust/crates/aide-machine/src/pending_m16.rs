//! Stand-ins for what M1.6 (sessions III, the event loop) ports of
//! `sessions.go` 3337–5211 and its files, which M1.4's core calls: emit
//! (numbering an event and queueing it with the row it changed), the
//! status changes, storing a live row in order with its events, the
//! writer's delivery, the Session a row is, and the turn's own parts (a
//! failed send ending the turn, a retry after a rate limit, a plugin
//! command's audit, the owner's draft, a start's expected outputs).
//!
//! emit, the status changes, storing and the delivery (with M1.5's
//! streams) work as Go's, less what M1.6 brings with them: drafts, the
//! owner's notices and the cache status of the Session. M1.6 moves them
//! into sessions.rs and removes this file.

use std::sync::{Arc, MutexGuard};
use std::time::SystemTime;

use aide_proto::aide::session::v1::__buffa::oneof::session_event::Kind;
use aide_proto::aide::session::v1::{Session, SessionDraft, SessionEvent, SessionSeen, SessionStatus};
use buffa::MessageField;
use connectrpc::ErrorCode;

use crate::expand::phase_of;
use crate::message::Message;
use crate::sessions::{Live, LiveState, Principal, PrincipalKind, Sessions, go, is_terminal, status_event, turn_busy};
use crate::store::SessionRow;
use crate::workcount::WorkWho;
use crate::writer::{WriteOp, clone_row, snapshot_row};
use crate::{Result, cerr};

const RUNNING: SessionStatus = SessionStatus::SESSION_STATUS_RUNNING;
const IDLE: SessionStatus = SessionStatus::SESSION_STATUS_IDLE;
const CRASHED: SessionStatus = SessionStatus::SESSION_STATUS_CRASHED;

impl Sessions {
    /// `emit`: assigns the next sequence number, updates progress and
    /// queues the event for persistence; subscribers get it once it is
    /// committed.
    pub(crate) fn emit(&self, l: &Arc<Live>, e: SessionEvent) {
        self.emit_output(l, e, String::new());
    }

    /// `emitOutput`: emit for a tool result whose whole output, longer than
    /// its event holds, is kept beside it.
    pub(crate) fn emit_output(&self, l: &Arc<Live>, e: SessionEvent, output: String) {
        let _g = l.emit_mu.lock().unwrap();
        self.emit_held(l, e, output);
    }

    /// `emitHeld`: emit_output with emit_mu held.
    pub(crate) fn emit_held(&self, l: &Arc<Live>, mut e: SessionEvent, output: String) {
        let (row, who) = {
            let mut st = l.mu.lock().unwrap();
            st.seq += 1;
            e.seq = st.seq;
            e.ts = MessageField::some(SystemTime::now().into());
            let epoch = st.row.meta.turn_epoch;
            e.turn_id = if epoch > 0 { format!("{}.{epoch}", st.turn) } else { st.turn.to_string() };
            let p = &mut st.row.progress;
            p.last_event_seq = e.seq;
            p.last_event_at = e.ts.clone();
            let mut row = None;
            match &e.kind {
                Some(Kind::UserMessage(_)) => st.last_user_at = SystemTime::now(),
                Some(Kind::TurnStarted(_)) => st.row.progress.last_message_excerpt.clear(),
                Some(Kind::AgentMessage(m)) => {
                    st.row.progress.last_message_excerpt = aide_provider::truncate(&m.text, 280).0;
                }
                Some(Kind::ToolCall(t)) => {
                    st.row.progress.current_tool = format!("{}: {}", t.name, t.summary);
                    st.row.progress.phase = match t.kind.as_str() {
                        "edit" => "editing",
                        "shell" => "running_shell",
                        _ => "running",
                    }
                    .into();
                }
                Some(Kind::ToolResult(_)) => st.row.progress.current_tool.clear(),
                Some(Kind::TurnCompleted(_)) => {
                    st.row.progress.current_tool.clear();
                    row = Some(snapshot_row(&mut st.row));
                }
                Some(Kind::Status(_) | Kind::RolledBack(_) | Kind::SessionRescued(_) | Kind::CacheWarmup(_)) => {
                    row = Some(snapshot_row(&mut st.row));
                }
                _ => {}
            }
            let who = matches!(e.kind, Some(Kind::TurnStarted(_) | Kind::TurnCompleted(_))).then(|| WorkWho {
                client: st.row.created_by.clone(),
                agent: st.row.agent.clone(),
                project: st.row.project_id.clone(),
            });
            match &e.kind {
                Some(Kind::TurnCompleted(tc)) => st.turn_failed = tc.failure.is_set(),
                Some(Kind::Status(_)) => st.turn_failed = false,
                _ => {}
            }
            (row, who)
        };
        self.w.put(WriteOp {
            live: Some(l.clone()),
            session_id: l.id.clone(),
            ev: Some(e),
            row,
            output,
            who,
            ..Default::default()
        });
    }

    /// `setStatus`.
    pub(crate) fn set_status(&self, l: &Arc<Live>, s: SessionStatus, reason: &str) {
        let changed = {
            let mut st = l.mu.lock().unwrap();
            self.set_status_locked(&mut st, s)
        };
        if changed {
            self.status_changed(l, s, reason);
        }
    }

    /// `setStatusLocked`: changes the status (mu held); the caller then
    /// calls status_changed when it reports a change.
    pub(crate) fn set_status_locked(&self, st: &mut LiveState, s: SessionStatus) -> bool {
        if st.row.status == s || is_terminal(st.row.status) {
            return false;
        }
        self.count(st.row.status, -1);
        if !is_terminal(s.into()) {
            self.count(s.into(), 1);
        }
        st.row.status = s.into();
        st.row.progress.phase = phase_of(s.into());
        st.row.steer = Default::default();
        if s == RUNNING {
            st.row.steer = st.steer_support().into();
        }
        if turn_busy(s.into()) {
            // It works again: what the owner put away is over (工单 #306).
            self.set_dismissed_locked(st, false);
        }
        if s == IDLE || s == CRASHED {
            st.idle_since = SystemTime::now();
        }
        true
    }

    /// `statusChanged`.
    pub(crate) fn status_changed(&self, l: &Arc<Live>, s: SessionStatus, reason: &str) {
        self.emit(l, status_event(s, reason));
        if (s == IDLE || s == CRASHED)
            && let Some(me) = self.arc()
        {
            let l = l.clone();
            go(async move { me.start_asked(&l).await });
        }
    }

    /// `queuedChanged`: reports the QUEUED status a caller set under the
    /// session's lock, after letting it go, unless the session moved on
    /// meanwhile (工单 #239 S-L03).
    pub(crate) fn queued_changed(&self, l: &Arc<Live>, reason: &str) {
        let still = l.mu.lock().unwrap().row.status == SessionStatus::SESSION_STATUS_QUEUED;
        if still {
            self.status_changed(l, SessionStatus::SESSION_STATUS_QUEUED, reason);
        }
    }

    /// `storeQuietly`: store_row, not activity.
    pub(crate) fn store_quietly(&self, l: &Live) {
        self.store_row(l, true);
    }

    /// `storeRow`: stores the session's row as it is now, in order with its
    /// events: a copy taken before an event changed the row is never stored
    /// after it, nor one of a session retired meanwhile (工单 #239 S-L06).
    pub(crate) fn store_row(&self, l: &Live, quiet: bool) {
        let _g = l.emit_mu.lock().unwrap();
        if !self.is_current(l) {
            return;
        }
        let mut row = {
            let mut st = l.mu.lock().unwrap();
            if quiet { clone_row(&st.row) } else { snapshot_row(&mut st.row) }
        };
        row.seen_only = quiet;
        self.w.put(WriteOp { session_id: l.id.clone(), row: Some(row), ..Default::default() });
    }

    /// `changeRow`: applies change to a live session's row and stores the
    /// row if change reports a change, in order with its events, waiting
    /// until it is stored (工单 #239 S-L06). The bool is false when the
    /// session was retired meanwhile: nothing is changed then.
    pub(crate) async fn change_row(
        &self,
        l: &Live,
        quiet: bool,
        change: impl FnOnce(&mut SessionRow) -> bool,
    ) -> (Option<SessionRow>, bool, Result<()>) {
        let h = self.storing_hook.lock().unwrap().clone();
        if let Some(h) = h {
            h();
        }
        let rx = {
            let _g = l.emit_mu.lock().unwrap();
            if !self.is_current(l) {
                return (None, false, Ok(()));
            }
            let (store, mut row) = {
                let mut st = l.mu.lock().unwrap();
                let store = change(&mut st.row);
                let row = if store && !quiet { snapshot_row(&mut st.row) } else { clone_row(&st.row) };
                (store, row)
            };
            if !store {
                return (Some(row), true, Ok(()));
            }
            row.seen_only = quiet;
            let (tx, rx) = tokio::sync::oneshot::channel();
            self.w.put(WriteOp {
                session_id: l.id.clone(),
                row: Some(row.clone()),
                done: Some(tx),
                ..Default::default()
            });
            (row, rx)
        };
        let res = rx.1.await.unwrap_or_else(|_| Err(crate::plain(crate::writer::ERR_WRITER_CLOSED)));
        (Some(rx.0), true, res)
    }

    /// `deliver`: runs after an event is committed: the streams following
    /// the session get it (a draft, those that take drafts), and for a
    /// terminal status the session is retired.
    pub(crate) fn deliver(&self, l: &Arc<Live>, e: SessionEvent) {
        if let Some(Kind::AgentDraft(d)) = &e.kind {
            let mut st = l.mu.lock().unwrap();
            if d.whole {
                st.draft = d.text.clone();
            } else {
                st.draft.push_str(&d.text);
            }
            // Too slow: the stream is let go, and the client resumes by seq.
            st.subs.retain(|_, sub| !sub.partial || sub.tx.try_send(e.clone()).is_ok());
            return;
        }
        let terminal = matches!(&e.kind, Some(Kind::Status(s)) if is_terminal(s.status));
        {
            let mut st = l.mu.lock().unwrap();
            st.persisted_seq = e.seq;
            st.draft.clear(); // a stored event ends the draft on every screen
            st.subs.retain(|_, sub| sub.tx.try_send(e.clone()).is_ok());
            if terminal {
                st.subs.clear();
                st.ended = true;
            }
        }
        if terminal {
            let mut live = self.mu.lock().unwrap();
            if live.get(&l.id).is_some_and(|c| Arc::ptr_eq(c, l)) {
                live.remove(&l.id);
            }
        }
        crate::pending_m37::changed(self, &l.id);
    }

    /// `toProto`: the Session a row is. The cache status (M4.1), output
    /// check (M1.6), unfinished turn and receipt (M3.6) and quota resume
    /// (M4.1) come with their batches.
    pub(crate) fn to_proto(&self, r: &SessionRow) -> Session {
        let meta = self.meta_of_row(r);
        let model = if r.agent_model.is_empty() { r.model.clone() } else { r.agent_model.clone() };
        let effort = if r.effort.is_empty() { r.agent_effort.clone() } else { r.effort.clone() };
        Session {
            session_id: r.id.clone(),
            machine_id: self.machine_id.clone(),
            project_id: r.project_id.clone(),
            agent: r.agent.clone(),
            status: r.status,
            created_by: r.created_by.clone(),
            progress: MessageField::some(r.progress.clone()),
            provider_session_ref: r.provider_ref.clone(),
            created_at: MessageField::some(shown_at(r.created_at)),
            updated_at: MessageField::some(shown_at(r.updated_at)),
            error: r.error.clone(),
            branch: r.branch.clone(),
            workspace: r.workspace,
            result: r.result.clone(),
            title: r.title.clone(),
            created_as: r.conversation.clone(),
            model,
            effort,
            repo: r.repo.clone(),
            repo_branch: r.repo_branch.clone(),
            seen: MessageField::some(SessionSeen { ..r.seen.clone() }),
            workspace_kept: false,
            mode: r.mode.clone(),
            forked_from_session_id: meta.forked_from_session_id.clone(),
            forked_from_turn: meta.forked_from_turn,
            fork_native: meta.fork_native,
            rescued_from_session_id: meta.rescued_from_session_id.clone(),
            acp_auto_allow: meta.acp_auto_allow.clone(),
            continued_from_session_id: meta.continued_from_session_id.clone(),
            continued_from_machine_id: meta.continued_from_machine_id.clone(),
            continued_to_session_id: meta.continued_to_session_id.clone(),
            continued_to_machine_id: meta.continued_to_machine_id.clone(),
            handed_off_from_session_id: meta.handed_off_from_session_id.clone(),
            handed_off_from_agent: meta.handed_off_from_agent.clone(),
            handed_off_to_session_id: meta.handed_off_to_session_id.clone(),
            handed_off_to_agent: meta.handed_off_to_agent.clone(),
            saved_agent_id: meta.saved_agent_id.clone(),
            expected_outputs: meta.expected_outputs.clone(),
            background_tasks: r.background.clone(),
            expect_pull_request: meta.expect_pull_request,
            requested_model: meta.requested_model.clone(),
            requested_effort: meta.requested_effort.clone(),
            requested_mode: meta.requested_mode.clone(),
            pinned: meta.pinned,
            draft: meta
                .draft
                .as_ref()
                .map(|d| {
                    MessageField::some(SessionDraft {
                        text: d.text.clone(),
                        updated_at: d.at.0.map(|t| MessageField::some(t.into())).unwrap_or_default(),
                        ..Default::default()
                    })
                })
                .unwrap_or_default(),
            steer: r.steer,
            queued_messages: r.queued.clone(),
            interruption_dismissed: meta.interruption_dismissed,
            ..Default::default()
        }
    }
}

/// `shownAt`: a time as sessions show it, to the second.
pub(crate) fn shown_at(t: SystemTime) -> buffa_types::google::protobuf::Timestamp {
    let s = t.duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    buffa_types::google::protobuf::Timestamp { seconds: s as i64, nanos: 0, ..Default::default() }
}

/// `ownersOnly` (drafts.go): sess as p reads it: the owner's draft is the
/// owner's alone.
pub(crate) fn owners_only(p: &Principal, mut sess: Session) -> Session {
    if p.kind != PrincipalKind::Owner {
        sess.draft = MessageField::none();
    }
    sess
}

/// `auditPluginCommand`: a plugin command sent to an agent is audited
/// (M1.6, with the audit log of M1.7).
pub(crate) fn audit_plugin_command(_p: &Principal, _id: &str, _text: &str) {}

/// `interruptTurn`: the turn ps runs ends as failed f (M1.6). Before M1.6
/// no turn runs: nothing to end.
pub(crate) fn interrupt_turn(
    _s: &Sessions,
    _l: &Arc<Live>,
    _ps: &Arc<dyn aide_provider::Session>,
    _f: aide_provider::Failure,
) {
}

/// `startRetry`: the turn waiting to retry after a rate limit starts now,
/// with m (M1.6). Before M1.6 no turn waits to retry; m waits for the next
/// turn meanwhile, so that it is not lost.
pub(crate) fn start_retry(
    s: &Sessions,
    l: &Arc<Live>,
    mut st: MutexGuard<'_, LiveState>,
    m: Message,
    _ordered: Option<MutexGuard<'_, ()>>,
) {
    st.follow_ups.push(m);
    s.save_unsent(&mut st, &l.id);
}

/// Whether dispatch starts the sessions it claims (M1.6's prepare). Before
/// M1.6 nothing starts an agent: dispatch leaves a session queued, unless
/// a test watches it claim one (Sessions.preparing_hook).
pub(crate) const PREPARES: bool = false;

/// `prepare` (M1.6): the start of a session dispatch moved to PREPARING.
pub(crate) async fn prepare(_s: Arc<Sessions>, _l: Arc<Live>) {}

/// `stopTurn` (M1.6): the turn in progress ends as failed f, the session
/// going to status. Before M1.6 no turn runs (none is RUNNING but a
/// test's): its agent process goes, and the session takes status.
pub(crate) fn stop_turn(
    s: &Sessions,
    l: &Arc<Live>,
    ps: Option<Arc<dyn aide_provider::Session>>,
    f: aide_provider::Failure,
    status: SessionStatus,
) {
    let ps = {
        let mut st = l.mu.lock().unwrap();
        if !crate::sessions::turn_active(st.row.status) || st.finishing {
            return;
        }
        st.finishing = true;
        let ps = ps.or_else(|| st.sess.clone());
        if let (Some(cur), Some(p)) = (&st.sess, &ps)
            && crate::sessions::same_sess(cur, p)
        {
            st.sess = None;
            st.row.pgid = 0;
        }
        ps
    };
    if let Some(ps) = ps {
        go(async move {
            let _ = ps.close().await;
        });
    }
    {
        let mut st = l.mu.lock().unwrap();
        st.finishing = false;
    }
    s.set_status(l, status, &f.message);
}

/// `stopped`: ends a start an interrupt stopped: a turn that never ran is
/// settled. (A restarted one, which had started, ends as an interrupted
/// turn does, with its TurnCompleted: M1.6's finishTurn; settled before.)
pub(crate) fn stopped(s: &Sessions, l: &Arc<Live>, f: aide_provider::Failure, _restarted: bool) {
    settle(s, l, &f, IDLE);
}

/// `settle`: records f for a turn that never ran and moves the session to
/// status.
pub(crate) fn settle(s: &Sessions, l: &Arc<Live>, f: &aide_provider::Failure, status: SessionStatus) {
    let pf = f.proto();
    l.mu.lock().unwrap().row.progress.last_failure = MessageField::some(pf.clone());
    let msg = pf.message.clone();
    let ev = aide_proto::aide::session::v1::ErrorEvent {
        message: msg.clone(),
        failure: MessageField::some(pf),
        ..Default::default()
    };
    s.emit(l, crate::sessions::event(Kind::Error(Box::new(ev))));
    s.set_status(l, status, &msg);
    s.dispatch();
}

/// `maxExpectedOutputs`, `maxExpectedOutputLen` (outputs.go).
const MAX_EXPECTED_OUTPUTS: usize = 50;
const MAX_EXPECTED_OUTPUT_LEN: usize = 1024;

/// `expectedOutputs` (outputs.go): the paths a start declares, relative to
/// the workspace, within it, at most 50; cleaned (slash-separated), in
/// order, without repeats.
pub(crate) fn expected_outputs(raw: &[String]) -> Result<Vec<String>> {
    let q = aide_base::goquote::quote;
    let mut out: Vec<String> = Vec::new();
    for p in raw {
        let p = p.trim();
        if p.is_empty() {
            continue;
        }
        if p.len() > MAX_EXPECTED_OUTPUT_LEN {
            let head: String = p.chars().take(40).collect();
            return Err(cerr(
                ErrorCode::InvalidArgument,
                format!("expected output {}… is longer than {MAX_EXPECTED_OUTPUT_LEN} bytes", q(&head)),
            ));
        }
        if p.starts_with('/') {
            return Err(cerr(
                ErrorCode::InvalidArgument,
                format!("expected output {} must be a path relative to the session's workspace", q(p)),
            ));
        }
        let s = clean_path(p);
        if s == "." || s == ".." || s.starts_with("../") {
            return Err(cerr(
                ErrorCode::InvalidArgument,
                format!("expected output {} must be a file inside the session's workspace", q(p)),
            ));
        }
        if !out.contains(&s) {
            out.push(s);
        }
    }
    if out.len() > MAX_EXPECTED_OUTPUTS {
        return Err(cerr(
            ErrorCode::InvalidArgument,
            format!("at most {MAX_EXPECTED_OUTPUTS} expected outputs (got {})", out.len()),
        ));
    }
    Ok(out)
}

/// Go's `path.Clean` of a relative path.
fn clean_path(p: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    for part in p.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if out.last().is_some_and(|l| *l != "..") {
                    out.pop();
                } else {
                    out.push("..");
                }
            }
            _ => out.push(part),
        }
    }
    if out.is_empty() { ".".into() } else { out.join("/") }
}

#[allow(unused_imports)]
use aide_proto::aide::{machine::v1 as mv1, session::v1 as sv1};

// The calls of M1.6's, until it ports them (M1.5's dispatch calls them).
crate::services_m15::unported_rpcs! { "M1.6";
    unary rpc_set_session_draft(sv1::SetSessionDraftRequest) -> sv1::Session;
    unary rpc_read_attachment(sv1::ReadAttachmentRequest) -> sv1::ReadAttachmentResponse;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expected_outputs_are_checked() {
        let v = |s: &[&str]| s.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(expected_outputs(&v(&[" a/./b.md ", "a/b.md", "c/../d"])).unwrap(), ["a/b.md", "d"]);
        let e = expected_outputs(&v(&["/etc/x"])).unwrap_err();
        assert_eq!(crate::text(&e), r#"expected output "/etc/x" must be a path relative to the session's workspace"#);
        let e = expected_outputs(&v(&["a/../../x"])).unwrap_err();
        assert_eq!(crate::text(&e), r#"expected output "a/../../x" must be a file inside the session's workspace"#);
    }
}
