//! A turn stopped (Interrupt and
//! what it does to a queued or starting turn), an idle agent process let
//! go, archiving and unarchiving, deleting, renaming, a session's mode and
//! model changed while it lives, and what the owner has seen of it.

use std::time::Instant;

use aide_proto::aide::session::v1::{MarkSessionSeenRequest, SessionSeen};

use super::*;
use crate::expand::phase_of;
use crate::workspace::Ctx;
use crate::writer::snapshot_row;

/// `deleteWait`: how long Delete waits for an interrupted turn to stop.
const DELETE_WAIT: Duration = Duration::from_secs(15);

/// `maxAutoWarmupsPerTurn`: the automatic warm-ups a turn
/// may make.
const MAX_AUTO_WARMUPS_PER_TURN: u32 = 3;

/// `cmp.Or` of two strings.
fn or<'a>(a: &'a str, b: &'a str) -> &'a str {
    if a.is_empty() { b } else { a }
}

/// What an archived session answers a change to it.
fn read_only(id: &str) -> Error {
    cerr(ErrorCode::FailedPrecondition, format!("session {id} is archived (read-only); unarchive it first"))
}

/// The refusal of a session at work.
fn busy(id: &str, what: &str) -> Error {
    reason(ErrorCode::FailedPrecondition, "turn_in_progress", format!("session {id} {what}"), &[])
}

impl Sessions {
    /// `Interrupt`: stops the turn in progress (or about to start). The
    /// session stays, idle, and the next message goes on in the same
    /// conversation.
    pub(crate) fn interrupt_session(&self, p: &Principal, id: &str) -> Result<Session> {
        let (l, r) = self.find_to_control(p, id)?;
        let Some(l) = l else {
            return Err(cerr(ErrorCode::FailedPrecondition, format!("session {id} is archived")));
        };
        self.interrupt(&l, &format!("interrupted by {}", p.id()));
        self.quota_resume_off(id, false);
        self.controlled_for(&l, p, &r, "interrupt");
        let detail = if self.release_idle(&l) { "idle agent process let go" } else { "" };
        self.burn_ack(id);
        self.audit_log(AuditRecord {
            kind: "session.interrupt".into(),
            subject: p.id(),
            session: id.into(),
            decision: "allow".into(),
            detail: detail.into(),
            ..Default::default()
        });
        let st = l.mu.lock().unwrap();
        Ok(self.to_proto(&st.row))
    }

    /// `releaseIdle`: stops what an idle session's agent does by itself
    /// (工单 #243's 立即停止): its process is let go, as the janitor lets an
    /// idle one go, with any background task of its; a warm-up in progress
    /// is interrupted, and no more are made before the next turn. The next
    /// message resumes the conversation. true: a process was let go.
    pub(crate) fn release_idle(&self, l: &Arc<Live>) -> bool {
        let mut st = l.mu.lock().unwrap();
        if st.row.status != IDLE && st.row.status != CRASHED {
            return false;
        }
        if !st.row.meta_loaded {
            st.row.meta = self.load_session_meta(&l.id);
            st.row.meta_loaded = true;
        }
        st.row.meta.auto_warmups_this_turn = MAX_AUTO_WARMUPS_PER_TURN;
        let ps = st.sess.clone();
        if st.warming {
            drop(st);
            if let Some(ps) = ps {
                go(async move {
                    let _ = ps.interrupt().await;
                });
            }
            return false;
        }
        let Some(ps) = ps else { return false };
        st.sess = None;
        st.row.pgid = 0;
        if st.bg_proc.as_ref().is_some_and(|b| same_sess(b, &ps)) {
            st.bg_stop = "released".into();
        }
        drop(st);
        self.info("idle agent process let go on request", &[("session", l.id.clone()), ("pid", ps.pgid().to_string())]);
        self.store_quietly(l);
        go(async move {
            let _ = ps.close().await;
        });
        true
    }

    /// `dropQueuedMessages`: what was queued and will never run: its files
    /// go, and its senders may send the same message ids again.
    pub(crate) fn drop_queued_messages(&self, id: &str, msgs: &[Message]) {
        for m in msgs {
            m.drop_files();
            if !m.by.is_empty() {
                for cid in m.client_ids.iter().filter(|c| !c.is_empty()) {
                    self.st.forget_sent_message(&m.by, id, cid);
                }
            }
        }
    }

    /// `interrupt`: the turn in progress stops, as by: a running one ends
    /// as interrupted, a queued one never runs, one starting is stopped by
    /// its prepare.
    pub(crate) fn interrupt(&self, l: &Arc<Live>, by: &str) {
        let f = Failure::new(FailureKind::FAILURE_KIND_INTERRUPTED, by);
        let mut st = l.mu.lock().unwrap();
        let status = st.row.status;
        if status == RUNNING || status == WAITING_INPUT {
            drop(st);
            self.stop_turn(l, None, f, IDLE);
        } else if status == QUEUED {
            // Not started: it never runs, nor if another session's dispatch
            // comes before that is recorded.
            st.never_runs = true;
            let restarted = st.restarting;
            let mut dropped = Vec::new();
            if !restarted {
                dropped.push(std::mem::take(&mut st.pending));
            }
            dropped.append(&mut st.follow_ups);
            st.resume = false;
            st.restarting = false;
            self.save_unsent(&mut st, &l.id);
            drop(st);
            self.drop_queued_messages(&l.id, &dropped);
            self.stopped(l, f, restarted);
        } else if status == PREPARING {
            // Its prepare stops it.
            if let Some(c) = &st.prep_cancel {
                c.cancel();
            }
            st.stop = Some(f);
        }
    }

    /// `Archive`: makes an idle session read-only and frees its worktree;
    /// the session's branch keeps every turn's work, and its events and
    /// diff stay readable. A worktree holding work the last turn's snapshot
    /// does not have (Workspace.Unsaved) is kept instead, and archived with
    /// it: the session says so, and Unarchive goes on in it.
    pub(crate) async fn archive(&self, p: &Principal, id: &str) -> Result<Session> {
        self.archive_why(p, id, &format!("archived by {}", p.id())).await
    }

    /// `archive`: Archive, with why the session's record says it was.
    pub(crate) async fn archive_why(&self, p: &Principal, id: &str, why: &str) -> Result<Session> {
        let (l, r) = self.find_to_control(p, id)?;
        let Some(l) = l else {
            return Ok(self.to_proto(&r)); // already archived
        };
        let (dropped, ps, in_place, changed, row) = {
            let mut st = l.mu.lock().unwrap();
            if st.warming {
                return Err(busy(id, "is warming its prompt cache; wait a moment"));
            }
            if st.rollback.is_some() {
                return Err(busy(id, "is being rolled back; wait a moment"));
            }
            let s = st.row.status;
            if s != IDLE && s != CRASHED {
                return Err(busy(id, &format!("has a turn in progress ({}); interrupt it first", phase_of(s))));
            }
            if !st.asked.is_empty() {
                return Err(cerr(
                    ErrorCode::FailedPrecondition,
                    format!("session {id} is starting the turn another agent's message waits for; interrupt it first"),
                ));
            }
            let mut dropped = Vec::new();
            if !st.restarting {
                dropped.push(std::mem::take(&mut st.pending));
            }
            dropped.append(&mut st.follow_ups);
            st.resume = false;
            st.restarting = false;
            self.save_unsent(&mut st, id);
            let ps = st.sess.take();
            st.row.pgid = 0;
            let in_place = st.row.workspace == Workspace::WORKSPACE_IN_PLACE;
            let changed = self.set_status_locked(&mut st, ARCHIVED);
            (dropped, ps, in_place, changed, snapshot_row(&mut st.row))
        };
        self.drop_queued_messages(id, &dropped);
        if let Some(ps) = ps {
            let _ = ps.close().await;
        }
        Box::pin(self.delete_side_chats(id, "")).await;
        // The agent's temporary files go with its process; its next start
        // makes the directory again. Attachments stay: they belong to the
        // record.
        let _ = std::fs::remove_dir_all(aide_base::paths::join(&[&self.data_dir, "sessions", id, "tmp"]));
        if let Err(e) = self.st.release_ports(id) {
            self.warn("archive: ports not released", &[("session", id.into()), ("err", go_text(&e))]);
        }
        let mut kept = String::new();
        if !in_place && self.ws_exists(id) {
            if self.worktree_shared(id) {
                kept = "shared with a branched session".into();
            } else {
                kept = self.unsaved_work(&row.project_id, id).await;
                if kept.is_empty() {
                    self.free_worktree(&row.project_id, id).await;
                }
            }
            if !kept.is_empty() {
                self.info("archive: worktree kept", &[("session", id.into()), ("why", kept.clone())]);
            }
        }
        self.archive_in_agent(&row, true).await;
        if changed {
            self.controlled_for(&l, p, &r, "archive");
            let mut why = why.to_string();
            if !kept.is_empty() {
                why = format!("{why}; worktree kept: {kept}");
            }
            self.status_changed(&l, ARCHIVED, &why);
        }
        // Retired now, and the archive stored before it returns, so an
        // unarchive that follows at once sees an archived session and
        // numbers its events after this one (delivery would retire it only
        // later).
        {
            let mut live = self.mu.lock().unwrap();
            if live.get(id).is_some_and(|c| Arc::ptr_eq(c, &l)) {
                live.remove(id);
            }
        }
        if let Some(n) = self.machine() {
            n.forget_session(id);
        }
        self.burn_ack(id);
        self.sync(WriteOp::default()).await?;
        self.audit_log(AuditRecord {
            kind: "session.archive".into(),
            subject: p.id(),
            session: id.into(),
            decision: "allow".into(),
            detail: kept,
            ..Default::default()
        });
        self.quota_resume_off(id, true);
        if row.side_of.is_empty() {
            // Its review, made now and kept (docs/session-insights.md), off
            // the archive's own path.
            self.insights_archived(&row);
        }
        Ok(self.to_proto(&row))
    }

    /// `worktreeShared`: another session works in session id's worktree (a
    /// branched one).
    pub(crate) fn worktree_shared(&self, id: &str) -> bool {
        let wt = self.ws_path(id);
        self.all_live().iter().any(|ol| ol.id != id && ol.mu.lock().unwrap().row.worktree == wt)
    }

    /// `unsavedWork`: why the session's worktree must be kept, "" when it
    /// holds nothing the last turn's snapshot lacks and may go.
    pub(crate) async fn unsaved_work(&self, project_id: &str, id: &str) -> String {
        if self.ws_none() {
            return String::new(); // no git, no snapshots: nothing it could keep apart
        }
        // Its project gone: the worktree shares the refs.
        let repo = match self.st.project(project_id) {
            Ok(Some(p)) => p.path,
            _ => self.ws_path(id),
        };
        match self.ws().unsaved(&Ctx::none(), &repo, id).await {
            Err(e) => format!("its changes could not be checked: {}", go_text(&e)),
            Ok(paths) => match paths.len() {
                0 => String::new(),
                1 => format!("1 path not in the last turn's snapshot ({})", paths[0]),
                n => format!("{n} paths not in the last turn's snapshot ({}, …)", paths[0]),
            },
        }
    }

    /// `freeWorktree`: the session's worktree goes; its branch stays.
    pub(crate) async fn free_worktree(&self, project_id: &str, id: &str) {
        match self.st.project(project_id) {
            Ok(Some(proj)) => {
                if let Err(e) = self.ws().remove(&Ctx::none(), &proj.path, id).await {
                    self.warn("worktree not removed", &[("session", id.into()), ("err", go_text(&e))]);
                }
            }
            _ => {
                let _ = std::fs::remove_dir_all(self.ws_path(id));
            }
        }
    }

    /// `Unarchive`: checks the session's branch out again in its worktree
    /// and makes the session idle; the next message resumes its
    /// conversation. A worktree that archiving kept is still there, its
    /// changes too: the session goes on in it.
    pub(crate) async fn unarchive(&self, p: &Principal, id: &str) -> Result<Session> {
        let (l, mut r) = self.find(p, id, p.kind != PrincipalKind::Owner)?;
        if let Some(l) = l {
            // Not archived.
            let st = l.mu.lock().unwrap();
            return Ok(self.to_proto(&st.row));
        }
        if r.workspace != Workspace::WORKSPACE_IN_PLACE && !self.ws_exists(id) {
            let Some(proj) = self.st.project(&r.project_id).ok().flatten() else {
                return Err(project_gone(&r.project_id));
            };
            self.ws()
                .restore(&Ctx::none(), &proj.path, id)
                .await
                .map_err(|e| plain(format!("restore the worktree: {e}")))?;
            if let Err(e) = self.ws().copy_included(&Ctx::none(), &proj.path, id).await {
                self.warn("copying .worktreeinclude files", &[("session", id.into()), ("err", go_text(&e))]);
            }
            if let Err(e) = self.ws().copy_antigravity_ignore(&Ctx::none(), &proj.path, id).await {
                self.warn("copying .antigravityignore", &[("session", id.into()), ("err", go_text(&e))]);
            }
        }
        self.archive_in_agent(&r, false).await;
        r.meta = self.load_session_meta(id);
        r.meta_loaded = true;
        if let Some(rc) = r.meta.receipt.as_mut().filter(|rc| !rc.kept) {
            // Brought back: not put away again for the same turn.
            rc.kept = true;
            self.save_session_meta(id, &r.meta);
        }
        let seq = self.st.max_seq(id).unwrap_or(0);
        r.status = IDLE.into();
        r.progress.phase = phase_of(r.status);
        r.pgid = 0; // an archived row may keep the group of an agent long gone (工单 #239 S-01)
        let status = r.status;
        let mut st = LiveState::new(r);
        st.seq = seq;
        st.persisted_seq = seq;
        st.turn = st.row.progress.turn_count;
        let l = Arc::new(Live {
            id: id.into(),
            side_of: String::new(),
            steer_mu: tokio::sync::Mutex::new(()),
            emit_mu: Mutex::new(()),
            mu: Mutex::new(st),
        });
        {
            let mut live = self.mu.lock().unwrap();
            if live.contains_key(id) {
                // Unarchived meanwhile.
                drop(live);
                return self.get(p, id);
            }
            live.insert(id.into(), l.clone());
        }
        self.count(false, status, 1);
        self.status_changed(&l, IDLE, &format!("unarchived by {}", p.id()));
        self.audit_log(AuditRecord {
            kind: "session.unarchive".into(),
            subject: p.id(),
            session: id.into(),
            decision: "allow".into(),
            ..Default::default()
        });
        let st = l.mu.lock().unwrap();
        Ok(self.to_proto(&st.row))
    }

    /// `archiveInAgent`: archives (or unarchives) the session's
    /// conversation in the agent's own apps, where it has one (Codex), so
    /// their lists keep to the sessions in use. A failure only leaves those
    /// lists as they were. A DSH session is archived in DSH Desktop's
    /// sidebar by the Aide plugin there, when it next answers: it is noted
    /// for it.
    pub(crate) async fn archive_in_agent(&self, r: &SessionRow, archived: bool) {
        let warn = |e: String| {
            self.warn(
                "archiving in the agent's apps",
                &[("session", r.id.clone()), ("archived", archived.to_string()), ("err", e)],
            );
        };
        if r.agent == crate::defaults::DSH_AGENT {
            if !r.provider_ref.is_empty()
                && let Err(e) = self.st.set(
                    &crate::dsharchive::dsh_archive_key(&r.provider_ref),
                    crate::dsharchive::dsh_archive_value(archived),
                )
            {
                self.warn(
                    "archiving in DSH Desktop's sidebar",
                    &[("session", r.id.clone()), ("archived", archived.to_string()), ("err", go_text(&e))],
                );
            }
            return;
        }
        let Some(n) = self.machine() else { return };
        let Some(prov) = n.provider(&r.agent) else { return };
        let Some(a) = prov.as_archiver() else { return };
        if r.provider_ref.is_empty() {
            return;
        }
        // In the account the session started with (工单 #191), as it
        // resumes.
        let acct = match self.account_env(&r.agent, &r.account) {
            Ok(a) => a,
            Err(e) => return warn(e.to_string()),
        };
        // Its folder in use until the agent answered.
        let env = (!acct.env.is_empty()).then(|| acct.env.clone());
        match tokio::time::timeout(Duration::from_secs(15), a.archive(&r.provider_ref, archived, env)).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => warn(e.to_string()),
            Err(_) => warn("context deadline exceeded".into()),
        }
    }

    /// `storedRow`: session id's row as stored, once what is queued is.
    pub(crate) async fn stored_row(&self, id: &str) -> Result<SessionRow> {
        self.sync(WriteOp::default()).await?;
        self.st.session(id)?.ok_or_else(|| cerr(ErrorCode::NotFound, format!("session {id} not found")))
    }

    /// `Delete`: deletes a session for good (the owner only). A turn in
    /// progress is interrupted; the session is then archived, which frees
    /// its worktree (its branch keeps every turn's work), and its record,
    /// events, turns and attachments go. Its tokens stay in Usage.
    pub(crate) async fn delete(&self, p: &Principal, id: &str) -> Result<()> {
        if p.kind != PrincipalKind::Owner {
            return Err(cerr(ErrorCode::PermissionDenied, "only the owner may delete a session"));
        }
        self.find(p, id, false)?;
        // Archiving needs the session settled: interrupt it until it is (a
        // stopped turn may hand over to a queued follow-up).
        let deadline = Instant::now() + DELETE_WAIT;
        loop {
            match self.archive(p, id).await {
                Ok(_) => break,
                Err(e) if e.code != ErrorCode::FailedPrecondition || Instant::now() > deadline => return Err(e),
                Err(_) => {}
            }
            if let Some(l) = self.live(id) {
                self.interrupt(&l, &format!("deleted by {}", p.id()));
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let Some(r) = self.st.session(id)? else { return Ok(()) };
        // Deleting is for good: a worktree that archiving kept goes too,
        // unless a forked session shares that directory.
        let in_place = r.workspace == Workspace::WORKSPACE_IN_PLACE;
        if !in_place && self.ws_exists(id) && !self.worktree_shared(id) {
            self.free_worktree(&r.project_id, id).await;
        }
        if !in_place
            && !self.ws_none()
            && let Ok(Some(proj)) = self.st.project(&r.project_id)
        {
            let _ = self.ws().clear_checkpoints(&crate::workspace::Ctx::none(), &proj.path, id, 0).await;
        }
        self.st.delete_session(&r)?;
        let _ = std::fs::remove_dir_all(aide_base::paths::join(&[&self.data_dir, "sessions", id]));
        if let Some(n) = self.machine() {
            n.forget_session(id);
        }
        self.audit_log(AuditRecord {
            kind: "session.delete".into(),
            subject: p.id(),
            session: id.into(),
            decision: "allow".into(),
            ..Default::default()
        });
        if r.side_of.is_empty() {
            self.changed(id);
        }
        Ok(())
    }

    /// `Rename`: changes a session's title (the owner only). It is not
    /// activity: the session keeps its place in lists.
    pub(crate) async fn rename(&self, p: &Principal, id: &str, title: &str) -> Result<Session> {
        if p.kind != PrincipalKind::Owner {
            return Err(cerr(ErrorCode::PermissionDenied, "only the owner may rename a session"));
        }
        let title = aide_provider::clean_title(title);
        if title.is_empty() {
            return Err(cerr(ErrorCode::InvalidArgument, "a session's title can't be empty"));
        }
        let (l, mut r) = self.find(p, id, false)?;
        let mut row = None;
        let mut ps = None;
        if let Some(l) = &l {
            let (changed, live, res) = self
                .change_row(l, true, |r| {
                    r.title = title.clone();
                    true
                })
                .await;
            res?;
            if live {
                row = changed;
                ps = l.mu.lock().unwrap().sess.clone();
            } else {
                // Archived meanwhile: its stored row is renamed.
                r = self.stored_row(id).await?;
            }
        }
        let row = match row {
            Some(row) => row,
            None => {
                r.title = title.clone();
                r.seen_only = true;
                self.sync(WriteOp { session_id: id.into(), row: Some(clone_row(&r)), ..Default::default() }).await?;
                r
            }
        };
        self.edit_meta(id, |m| {
            let changed = m.title_by != crate::titles::TITLE_SET;
            m.title_by = crate::titles::TITLE_SET.into();
            changed
        });
        // A running agent takes the new name now; one started later, at
        // its start.
        if let Some(t) = ps.as_ref().and_then(|ps| ps.as_titler())
            && let Err(e) = t.set_title(&title).await
        {
            self.warn("renaming in the agent's apps", &[("session", id.into()), ("err", e.to_string())]);
        }
        self.audit_log(AuditRecord {
            kind: "session.rename".into(),
            subject: p.id(),
            session: id.into(),
            decision: "allow".into(),
            ..Default::default()
        });
        Ok(self.to_proto(&row))
    }

    /// `SetMode`: changes a session's mode while it lives (工单 #170): one
    /// running takes it now (where Aide's own gate enforces it, its next
    /// tool call is decided by it), one not running starts with it. An
    /// agent whose mode is set as its process starts refuses it. The owner
    /// may change it, or the client that started the session; it is
    /// audited, from what to what.
    pub(crate) async fn set_mode(&self, p: &Principal, id: &str, mode: &str) -> Result<Session> {
        let (l, r) = self.find(p, id, p.kind != PrincipalKind::Owner)?;
        crate::sidechat::not_side(&r)?;
        let Some(l) = l else { return Err(read_only(id)) };
        if mode.is_empty() {
            return Err(cerr(ErrorCode::InvalidArgument, "name the mode to change to"));
        }
        let Some(n) = self.machine() else { return Err(plain(crate::writer::ERR_WRITER_CLOSED)) };
        if n.provider(&r.agent).is_some_and(|p| p.modes_fixed()) {
            return Err(reason(
                ErrorCode::FailedPrecondition,
                "mode_fixed",
                format!(
                    "{} chooses a session's mode as its session starts, and keeps it: start a new session in the mode you want",
                    r.agent
                ),
                &[],
            ));
        }
        crate::defaults::check_mode(&r.agent, &n.provider_info(&r.agent).await, mode)?;
        if let Ok(proj) = self.st.project(&r.project_id) {
            crate::defaults::check_ceiling(&r.agent, proj.as_ref(), mode)?;
        }
        let (ps, from) = {
            let st = l.mu.lock().unwrap();
            (st.sess.clone(), st.row.mode.clone())
        };
        if let Some(ps) = &ps {
            let Some(m) = ps.as_mode_setter() else {
                return Err(reason(
                    ErrorCode::FailedPrecondition,
                    "mode_fixed",
                    format!("{} can't change its mode while it runs", r.agent),
                    &[],
                ));
            };
            if let Err(e) = m.set_mode(mode).await {
                let e = e.to_string();
                if e == aide_provider::ERR_MODE_FIXED {
                    return Err(reason(ErrorCode::FailedPrecondition, "mode_fixed", e, &[]));
                }
                return Err(cerr(
                    ErrorCode::FailedPrecondition,
                    format!("{} did not take mode {}: {e}", r.agent, q(mode)),
                ));
            }
        }
        let (row, live, res) = self
            .change_row(&l, false, |r| {
                r.mode = mode.into();
                true
            })
            .await;
        res?;
        let Some(row) = row.filter(|_| live) else { return Err(read_only(id)) };
        self.audit_log(AuditRecord {
            kind: "session.mode".into(),
            subject: p.id(),
            session: id.into(),
            decision: "allow".into(),
            detail: format!("from={} to={mode} live={}", or(&from, "default"), ps.is_some()),
            ..Default::default()
        });
        Ok(self.to_proto(&row))
    }

    /// `SetModel`: changes a session's model and reasoning effort while it
    /// lives, in the same conversation (工单 #296): an ACP agent's running
    /// session takes them now, its next turn running with them; one not
    /// running starts or resumes with them. Claude Code and Codex take them
    /// as their process starts: they refuse it (model_fixed), and the next
    /// message with others starts a follow-on session. The owner may change
    /// them, or the client that started the session; it is audited, from
    /// what to what.
    pub(crate) async fn set_model(&self, p: &Principal, id: &str, model: &str, effort: &str) -> Result<Session> {
        let (l, r) = self.find(p, id, p.kind != PrincipalKind::Owner)?;
        let Some(l) = l else { return Err(read_only(id)) };
        if model.is_empty() && effort.is_empty() {
            return Err(cerr(ErrorCode::InvalidArgument, "name the model or the reasoning effort to change to"));
        }
        let fixed = || {
            reason(
                ErrorCode::FailedPrecondition,
                "model_fixed",
                format!(
                    "{} takes its model and reasoning effort as its session starts: send the next message with the new ones to go on in a follow-on session",
                    r.agent
                ),
                &[],
            )
        };
        let Some(n) = self.machine() else { return Err(plain(crate::writer::ERR_WRITER_CLOSED)) };
        if !n.provider(&r.agent).is_some_and(|p| crate::defaults::is_acp(&*p)) {
            return Err(fixed());
        }
        if n.provider_info(&r.agent).await.capabilities.is_some_and(|c| !c.switch_model_in_session) {
            return Err(fixed());
        }
        let (ps, from_model, from_effort) = {
            let st = l.mu.lock().unwrap();
            (
                st.sess.clone(),
                or(&st.row.agent_model, &st.row.model).to_string(),
                or(&st.row.effort, &st.row.agent_effort).to_string(),
            )
        };
        let new_model = !model.is_empty() && model != from_model;
        let new_effort = !effort.is_empty() && (effort != from_effort || new_model);
        if !new_model && !new_effort {
            return Ok(self.to_proto(&r));
        }
        if let Some(ps) = &ps {
            let Some(m) = ps.as_model_setter() else { return Err(fixed()) };
            if new_model {
                let efforts = m.set_model(model).await.map_err(|e| {
                    cerr(ErrorCode::FailedPrecondition, format!("{} did not take model {}: {e}", r.agent, q(model)))
                })?;
                n.offered_efforts(&r.agent, model, efforts); // the owner's apps offer them next
            }
            if new_effort {
                m.set_effort(effort).await.map_err(|e| {
                    cerr(
                        ErrorCode::FailedPrecondition,
                        format!("{} did not take reasoning effort {}: {e}", r.agent, q(effort)),
                    )
                })?;
            }
        }
        let (row, live, res) = self
            .change_row(&l, false, |r| {
                if new_model {
                    // The agent's own effort for another model is not known
                    // until it says it.
                    r.model = model.into();
                    r.agent_model = model.into();
                    r.effort.clear();
                    r.agent_effort.clear();
                }
                if new_effort {
                    r.effort = effort.into();
                }
                true
            })
            .await;
        res?;
        let Some(row) = row.filter(|_| live) else { return Err(read_only(id)) };
        self.audit_log(AuditRecord {
            kind: "session.model".into(),
            subject: p.id(),
            session: id.into(),
            decision: "allow".into(),
            detail: format!(
                "from={}/{} to={}/{} live={}",
                or(&from_model, "default"),
                or(&from_effort, "default"),
                or(&row.model, "default"),
                or(&row.effort, "default"),
                ps.is_some()
            ),
            ..Default::default()
        });
        Ok(self.to_proto(&row))
    }

    /// `MarkSeen`: records what the owner has seen of a session
    /// (Session.seen): its finished turns once a device opened it, and its
    /// pending question once a desktop told of it, and whether the owner
    /// was there meanwhile. One put off and due is so no more once opened.
    /// Nothing is written when nothing new is seen, nor of an archived
    /// session; what the owner saw is not activity, so updated_at stays.
    pub(crate) async fn mark_seen(&self, p: &Principal, req: &MarkSessionSeenRequest) -> Result<Session> {
        if p.kind != PrincipalKind::Owner {
            return Err(cerr(ErrorCode::PermissionDenied, "only the owner marks what the owner has seen"));
        }
        let id = &req.session_id;
        let (l, mut r) = self.find(p, id, false)?;
        if req.opened {
            self.burn_ack(id);
        }
        if let Some(l) = l {
            if req.opened {
                self.opened_later(&l);
            }
            let (row, live, res) = self
                .change_row(&l, true, |r| {
                    let (seen, changed) = seen_now(r, req);
                    let changed = changed && r.status != ARCHIVED;
                    if changed {
                        r.seen = seen;
                    }
                    changed
                })
                .await;
            res?;
            if let Some(row) = row.filter(|_| live) {
                return Ok(self.to_proto(&row));
            }
            // Archived meanwhile: nothing is written of it.
            r = self.stored_row(id).await?;
        }
        let (seen, changed) = seen_now(&r, req);
        if changed && r.status != ARCHIVED {
            r.seen = seen;
            let mut row = clone_row(&r);
            row.seen_only = true;
            self.sync(WriteOp { session_id: id.clone(), row: Some(clone_row(&row)), ..Default::default() }).await?;
            return Ok(self.to_proto(&row));
        }
        Ok(self.to_proto(&r))
    }

    /// `SetPinned`: pins a session to the top of the owner's lists, or
    /// unpins it (工单 #295): kept with its metadata, apart from what the
    /// owner has seen; not activity, so updated_at stays. Only the owner
    /// pins; an archived session is refused.
    pub(crate) fn set_pinned(&self, p: &Principal, id: &str, pinned: bool) -> Result<Session> {
        if p.kind != PrincipalKind::Owner {
            return Err(cerr(ErrorCode::PermissionDenied, "only the owner pins sessions"));
        }
        let (l, _) = self.find(p, id, false)?;
        let Some(l) = l else { return Err(read_only(id)) };
        self.edit_meta(id, |m| {
            let changed = m.pinned != pinned;
            m.pinned = pinned;
            changed
        });
        let row = clone_row(&l.mu.lock().unwrap().row);
        Ok(self.to_proto(&row))
    }

    /// `questionSeen`: the question a session waits on ("" when none) and
    /// what the owner has seen of it.
    pub(crate) fn question_seen(&self, id: &str) -> (String, SessionSeen) {
        let r = match self.live(id) {
            Some(l) => clone_row(&l.mu.lock().unwrap().row),
            None => match self.st.session(id) {
                Ok(Some(r)) => r,
                _ => return (String::new(), SessionSeen::default()),
            },
        };
        if r.status != WAITING_INPUT {
            return (String::new(), r.seen);
        }
        (pending_question(&r), r.seen)
    }

    /// `following`: who (a Principal's id) follows the session's events at
    /// this moment: it has the news already.
    pub(crate) fn following(&self, id: &str, who: &str) -> bool {
        let Some(l) = self.live(id) else { return false };
        let st = l.mu.lock().unwrap();
        st.subs.values().any(|s| s.who == who)
    }
}

/// The id of the question r waits on ("" none).
fn pending_question(r: &SessionRow) -> String {
    r.progress.pending_question.as_option().map(|q| q.question_id.clone()).unwrap_or_default()
}

/// `seenNow`: what r's owner has seen once req is taken in, and whether
/// that is more than before.
pub(crate) fn seen_now(r: &SessionRow, req: &MarkSessionSeenRequest) -> (SessionSeen, bool) {
    let mut seen = r.seen.clone();
    let q = if r.status == WAITING_INPUT { pending_question(r) } else { String::new() };
    let turns = r.progress.turn_count;
    if req.opened {
        seen.turns = seen.turns.max(turns);
        if !q.is_empty() {
            seen.question_id = q.clone();
            seen.question_present = true;
        }
    } else if req.read && r.status == IDLE && !r.progress.last_failure.is_set() {
        // Read from a list (工单 #242): what finished well, and that alone.
        seen.turns = seen.turns.max(turns);
    }
    if !q.is_empty() && req.question_id == q {
        if seen.question_id != q {
            seen.question_id = q;
            seen.question_present = false;
        }
        seen.question_present = seen.question_present || req.present;
    }
    let changed = seen != r.seen;
    (seen, changed)
}

/// The refusal of a session whose project is gone.
pub(crate) fn project_gone(project: &str) -> Error {
    reason(
        ErrorCode::FailedPrecondition,
        "project_gone",
        format!("project {} no longer exists", q(project)),
        &[("project", project)],
    )
}
