//! `sessions.go` 2237–2560: the entry points of a rollback (Rollback,
//! PreviewRollback) and what they read of a session's turns. The plan of
//! what a rollback does to the worktree, and the reset itself, are M3.3's
//! and M3.4's (rollbackplan.rs, workspace.rs).

use aide_proto::aide::session::v1::{
    PreviewRollbackRequest, RollbackPreview, RollbackSessionRequest, RolledBack, TurnCompleted,
};

use super::*;
use crate::checkpoints::{snapshot_of, snapshot_read_err};
use crate::expand::phase_of;
use crate::rollbackplan::{RollbackPlan, plan_rollback};
use crate::store::Project;
use crate::writer::TurnRec;

/// `rollbackTarget`: a session held (LiveState.rollback) for a rollback to
/// the end of turn.
pub(crate) struct RollbackTarget {
    pub(crate) l: Arc<Live>,
    pub(crate) proj: Project,
    pub(crate) id: String,
    pub(crate) base: String,
    pub(crate) turn: u32,
    pub(crate) last: u32,
    held: tokio::sync::watch::Sender<bool>,
}

impl RollbackTarget {
    /// `release`: the session is let go; what waits for it goes on.
    pub(crate) fn release(&self) {
        {
            let mut st = self.l.mu.lock().unwrap();
            if st.rollback.as_ref().is_some_and(|r| r.same_channel(&self.held.subscribe())) {
                st.rollback = None;
            }
        }
        let _ = self.held.send(true);
    }

    /// `readErr`: err of reading or restoring the target's snapshot,
    /// commit.
    pub(crate) async fn read_err(&self, commit: &str, err: Error) -> Error {
        let what = if self.turn == 0 { "the session's starting point".to_string() } else { snapshot_of(self.turn) };
        snapshot_read_err(&self.proj.path, &what, err, &[commit]).await
    }
}

/// Releases a target when it goes out of scope (Go's `defer t.release()`).
struct Released<'a>(&'a RollbackTarget);

impl Drop for Released<'_> {
    fn drop(&mut self) {
        self.0.release();
    }
}

impl Sessions {
    /// `Rollback`: puts the session back at the end of a turn: its worktree
    /// as that turn left it, the later turns discarded (their conversation
    /// too: the next message starts a fresh one, told where the session
    /// stands).
    pub(crate) async fn rollback(&self, p: &Principal, req: &RollbackSessionRequest) -> Result<Session> {
        let id = &req.session_id;
        if req.delete_new_files && p.kind != PrincipalKind::Owner {
            return Err(cerr(
                ErrorCode::PermissionDenied,
                "only the owner may have files deleted that no snapshot holds",
            ));
        }
        if req.delete_new_files && req.preview_token.is_empty() {
            return Err(cerr(
                ErrorCode::InvalidArgument,
                "deleting files that no snapshot holds needs the preview that listed them",
            ));
        }
        let t = self.hold_for_rollback(p, id, req.turn, req.message_seq).await?;
        let _released = Released(&t);
        let (l, turn, last) = (t.l.clone(), t.turn, t.last);
        // What the session shows of its last turn becomes the kept turn's.
        let kept = self.turn_end(id, turn);
        let plan = self.rollback_plan(&t).await?;
        if !req.preview_token.is_empty() && req.preview_token != plan.token {
            return Err(reason(
                ErrorCode::FailedPrecondition,
                "rollback_preview_stale",
                format!(
                    "the files of session {id} changed since the preview: nothing was rolled back; look at a new preview first"
                ),
                &[],
            ));
        }
        let files = plan.in_the_way();
        if !files.is_empty() && !req.delete_new_files {
            let more = if files.len() > 1 { format!(" and {} more", files.len() - 1) } else { String::new() };
            return Err(reason(
                ErrorCode::FailedPrecondition,
                "rollback_files_in_the_way",
                format!(
                    "{}{more} would be overwritten, and no snapshot of session {id} holds it as it is: nothing was rolled back; move it out of the worktree first",
                    q(&files[0])
                ),
                &[("path", &files[0])],
            ));
        }
        let (commit, was) = (plan.commit.clone(), plan.was.clone());
        if let Err(e) =
            self.ws().reset(&crate::workspace::Ctx::none(), &t.proj.path, id, &plan, req.delete_new_files).await
        {
            return Err(t.read_err(&commit, plain(format!("roll back the worktree: {}", go_text(&e)))).await);
        }
        if let Err(e) = self.ws().drop_checkpoints_after(&crate::workspace::Ctx::none(), &t.proj.path, id, turn).await {
            self.warn(
                "drop checkpoints after rollback failed",
                &[("session", id.clone()), ("turn", turn.to_string()), ("err", go_text(&e))],
            );
        }
        let stat = crate::workspace::diff_stat(&t.proj.path, &t.base, &commit).await;
        let (ps, changed) = {
            let mut st = l.mu.lock().unwrap();
            st.rollback = None;
            if let Ok(d) = stat {
                st.row.progress.diff_stat = MessageField::some(d);
            }
            let ps = st.sess.take();
            st.row.pgid = 0;
            st.turn = turn;
            st.last_commit = commit.clone();
            st.repo = t.proj.path.clone();
            st.row.progress.turn_count = turn;
            if st.row.seen.turns > turn {
                // turn+1 on are new again, unseen once they finish.
                st.row.seen = aide_proto::aide::session::v1::SessionSeen { turns: turn, ..Default::default() };
            }
            let (result, failure) = match &kept {
                Some(tc) => (tc.result.clone(), tc.failure.clone()),
                None => (String::new(), MessageField::none()),
            };
            st.row.progress.last_message_excerpt = aide_provider::truncate(&result, 280).0;
            st.row.result = result;
            st.row.progress.last_failure = failure;
            st.row.provider_ref.clear();
            if !st.row.meta_loaded {
                st.row.meta = self.load_session_meta(id);
                st.row.meta_loaded = true;
            }
            st.row.meta.turn_epoch += 1;
            self.save_session_meta(id, &st.row.meta);
            st.rollback_notice = rollback_notice(turn, last, !req.delete_new_files && !plan.fresh.is_empty());
            self.save_start_notes(&mut st, id);
            let changed = self.set_status_locked(&mut st, IDLE);
            (ps, changed)
        };
        if let Some(ps) = ps {
            let _ = ps.close().await;
        }
        self.w.put(WriteOp {
            drop_turns: Some(TurnRec { session_id: id.clone(), turn, commit: String::new() }),
            ..Default::default()
        });
        self.emit(
            &l,
            event(Kind::RolledBack(Box::new(RolledBack {
                turn,
                last_turn: last,
                commit,
                discarded_commit: was,
                by: p.id(),
                ..Default::default()
            }))),
        );
        if changed {
            self.status_changed(&l, IDLE, &format!("rolled back by {}", p.id()));
        }
        self.sync(WriteOp::default()).await?;
        self.audit_log(AuditRecord {
            kind: "session.rollback".into(),
            subject: p.id(),
            session: id.clone(),
            decision: "allow".into(),
            ..Default::default()
        });
        let st = l.mu.lock().unwrap();
        Ok(self.to_proto(&st.row))
    }

    /// `holdForRollback`: a rollback's gate: the session p may roll back,
    /// idle and with snapshots, and the turn it goes back to. It holds the
    /// session so, its worktree there (made again if it is gone), until
    /// released.
    pub(crate) async fn hold_for_rollback(
        &self,
        p: &Principal,
        id: &str,
        turn: u32,
        message_seq: u64,
    ) -> Result<RollbackTarget> {
        if message_seq != 0 && turn != 0 {
            return Err(cerr(ErrorCode::InvalidArgument, "give a turn or a message to roll back to, not both"));
        }
        let (l, r) = self.find(p, id, p.kind != PrincipalKind::Owner)?;
        let Some(l) = l else {
            return Err(cerr(
                ErrorCode::FailedPrecondition,
                format!("session {id} is archived (read-only); unarchive it first"),
            ));
        };
        if r.workspace == Workspace::WORKSPACE_IN_PLACE || self.ws_none() {
            return Err(cerr(
                ErrorCode::FailedPrecondition,
                format!(
                    "session {id} works in place, in the project's own directory: Aide takes no per-turn snapshots there (the directory and its git are the owner's), so it cannot be rolled back"
                ),
            ));
        }
        let (ok, refused) = crate::checkpoints::can_rollback_conversation(self, &r);
        if !ok {
            return Err(reason(ErrorCode::FailedPrecondition, "conversation_rollback_unsupported", refused, &[]));
        }
        let Some(proj) = self.st.project(&r.project_id).ok().flatten() else {
            return Err(super::control::project_gone(&r.project_id));
        };
        self.sync(WriteOp::default()).await?; // turn_begun_by reads the events
        let (t, tx) = {
            let mut st = l.mu.lock().unwrap();
            if st.rollback.is_some() {
                return Err(cerr(ErrorCode::FailedPrecondition, format!("session {id} is being rolled back already")));
            }
            if st.warming {
                // Its agent process runs a warm-up in the worktree (工单
                // #239 S-L12).
                return Err(reason(
                    ErrorCode::FailedPrecondition,
                    "turn_in_progress",
                    format!("session {id} is warming its prompt cache; wait a moment"),
                    &[],
                ));
            }
            let s = st.row.status;
            if s != IDLE && s != CRASHED {
                return Err(reason(
                    ErrorCode::FailedPrecondition,
                    "turn_in_progress",
                    format!("session {id} has a turn in progress ({}); interrupt it first", phase_of(s)),
                    &[],
                ));
            }
            if !st.asked.is_empty() {
                return Err(cerr(
                    ErrorCode::FailedPrecondition,
                    format!("session {id} is starting the turn another agent's message waits for; interrupt it first"),
                ));
            }
            let last = st.turn;
            let mut turn = turn;
            if message_seq != 0 {
                // Read while the session is idle and no other rollback
                // runs: its turns stay as they are.
                turn = self.turn_begun_by(id, message_seq)? - 1;
            }
            if turn >= last {
                if last == 0 {
                    return Err(cerr(ErrorCode::FailedPrecondition, format!("session {id} has no turns to roll back")));
                }
                return Err(cerr(
                    ErrorCode::InvalidArgument,
                    format!("session {id} has {last} turns: roll back to a turn from 0 to {}", last - 1),
                ));
            }
            // No turn starts while the worktree is reset (take waits for
            // it), and the session's lock is not held over git (工单 #239
            // S-07).
            let (tx, rx) = tokio::sync::watch::channel(false);
            st.rollback = Some(rx);
            ((l.clone(), proj, id.to_string(), st.row.base_commit.clone(), turn, last), tx)
        };
        let (l, proj, id, base, turn, last) = t;
        let t = RollbackTarget { l, proj, id, base, turn, last, held: tx };
        if !self.ws_exists(&t.id)
            && let Err(e) = self.ws().restore(&crate::workspace::Ctx::none(), &t.proj.path, &t.id).await
        {
            t.release();
            return Err(plain(format!("restore the worktree: {e}")));
        }
        Ok(t)
    }

    /// `rollbackPlan`: what rolling the session back does to its files, as
    /// they are now.
    pub(crate) async fn rollback_plan(&self, t: &RollbackTarget) -> Result<RollbackPlan> {
        let commit = self.turn_snapshot(&t.id, &t.base, t.turn)?;
        let mut snapshots = vec![t.base.clone()];
        snapshots.extend(self.st.turn_commits(&t.id)?);
        let (ws, ctx) = (self.ws(), crate::workspace::Ctx::none());
        match plan_rollback(&ws, &ctx, &t.proj.path, &t.id, &commit, &snapshots).await {
            Err(e) if aide_peer::reason::of(&e).is_empty() => {
                Err(t.read_err(&commit, plain(format!("read the worktree: {}", go_text(&e)))).await)
            }
            other => other,
        }
    }

    /// `PreviewRollback`: what Rollback to the same target would do to the
    /// session's files now (工单 #310). It does not hold the session while
    /// it reads them: what changes meanwhile, a turn's files too, makes its
    /// token stale.
    pub(crate) async fn preview_rollback(
        &self,
        p: &Principal,
        req: &PreviewRollbackRequest,
    ) -> Result<RollbackPreview> {
        let t = self.hold_for_rollback(p, &req.session_id, req.turn, req.message_seq).await?;
        t.release();
        let plan = self.rollback_plan(&t).await?;
        Ok(plan.proto(t.turn))
    }

    /// `turnBegunBy`: the turn the message at seq began, while that turn
    /// still stands: a message that began none (one that joined a turn
    /// already running, or no message at all), or whose turn a rollback
    /// discarded, is no target.
    pub(crate) fn turn_begun_by(&self, id: &str, seq: u64) -> Result<u32> {
        let missing = |why: String| {
            reason(ErrorCode::FailedPrecondition, "target_missing", format!("event {seq} of session {id} {why}"), &[])
        };
        let (evs, _, _) = self.st.event_page(id, 0, seq + 1, 500)?;
        let is_msg = |e: &SessionEvent| matches!(e.kind, Some(Kind::UserMessage(_)));
        match evs.last() {
            Some(e) if e.seq == seq && is_msg(e) => {}
            _ => return Err(missing("is not a message to it".into())),
        }
        let mut turn = 0;
        for e in evs[..evs.len() - 1].iter().rev() {
            if turn != 0 || is_msg(e) {
                break;
            }
            if let Some(Kind::TurnStarted(ts)) = &e.kind {
                turn = ts.turn;
            }
        }
        if turn == 0 {
            return Err(missing("did not begin a turn".into()));
        }
        let mut after = seq;
        loop {
            let evs = self.st.events(id, after, 500)?;
            let Some(e) = evs.last() else { return Ok(turn) };
            after = e.seq;
            for e in &evs {
                if let Some(Kind::RolledBack(rb)) = &e.kind
                    && rb.turn < turn
                {
                    return Err(missing(format!("began turn {turn}, which a rollback discarded")));
                }
            }
        }
    }

    /// `turnSnapshot`: the commit the session's files were at when turn
    /// ended: that turn's snapshot, else the latest earlier turn's (a turn
    /// without one left its files as the one before), else base (turn 0:
    /// the session's base).
    pub(crate) fn turn_snapshot(&self, id: &str, base: &str, turn: u32) -> Result<String> {
        for t in (1..=turn).rev() {
            let c = self.st.turn_commit(id, t)?;
            if !c.is_empty() {
                return Ok(c);
            }
        }
        Ok(base.into())
    }

    /// `turnEnd`: the TurnCompleted of turn: the latest one, as a rollback
    /// discards the turns after it and the next turn takes the number
    /// again.
    pub(crate) fn turn_end(&self, id: &str, turn: u32) -> Option<TurnCompleted> {
        if turn == 0 {
            return None;
        }
        let mut before = 0;
        loop {
            let (evs, more, _) = self.st.event_page(id, 0, before, 500).ok()?;
            let first = evs.first()?.seq;
            for e in evs.into_iter().rev() {
                if let Some(Kind::TurnCompleted(tc)) = e.kind
                    && tc.turn == turn
                {
                    return Some(*tc);
                }
            }
            if !more {
                return None;
            }
            before = first;
        }
    }
}

/// `rollbackNotice`: tells the fresh agent conversation after a rollback
/// where the session stands; kept: files no snapshot holds were left (工单
/// #310).
pub(crate) fn rollback_notice(turn: u32, last: u32, kept: bool) -> String {
    let discarded =
        if turn + 1 == last { format!("turn {last} was") } else { format!("turns {} to {last} were", turn + 1) };
    let left =
        if kept { ", but for untracked files made since, which were kept (`git status` lists them)" } else { "" };
    format!(
        "[Aide] This session was rolled back to the end of turn {turn}: {discarded} discarded, their conversation and their changes. \
The earlier conversation could not be carried over. The worktree is as turn {turn} left it, committed once per turn{left}; check `git log` and `git diff` to see what was done, \
then continue with the request below.\n\n"
    )
}
