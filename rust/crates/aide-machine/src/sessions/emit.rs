//! The events of a turn, and the draft's part in it: a session's
//! events numbered and queued in order with the rows they change (emit),
//! its statuses, its row stored in order with them, the events handed on
//! once committed (deliver), the reply the agent is still writing (its
//! drafts), the notices a turn's end and a crash send, and the Session a
//! row is (to_proto).

use aide_proto::aide::session::v1::AgentDraft;

use super::*;
use crate::expand::phase_of;
use crate::metrics::M;
use crate::workcount::WorkWho;
use crate::writer::snapshot_row;

/// `draftEvery`: subscribers get new reply text at most this often.
pub(crate) const DRAFT_EVERY: Duration = Duration::from_millis(100);

/// `noticeSession`: what a notice of a session's event says of
/// it, taken as the event is.
#[derive(Clone, Debug, Default)]
pub(crate) struct NoticeSession {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) created_by: String,
    pub(crate) project: String,
    pub(crate) agent: String,
    /// Who asked for the turn the notice is about; asker_conv and
    /// creator_conv are where news goes for the asker and the creator.
    pub(crate) asker: String,
    pub(crate) asker_conv: String,
    pub(crate) creator_conv: String,
    /// Why the session crashed, for the status that says so.
    pub(crate) failure: Option<aide_proto::aide::session::v1::Failure>,
    /// The work its agent left running as the turn ended, or that stopped
    /// with its process (工单 #277).
    pub(crate) background: Vec<String>,
}

impl NoticeSession {
    pub(crate) fn of(id: &str, st: &LiveState) -> NoticeSession {
        NoticeSession {
            id: id.into(),
            title: st.row.title.clone(),
            created_by: st.row.created_by.clone(),
            project: st.row.project_id.clone(),
            agent: st.row.agent.clone(),
            asker: st.asker.clone(),
            asker_conv: st.asker_conv.clone(),
            creator_conv: st.row.conversation.clone(),
            failure: None,
            background: Vec::new(),
        }
    }
}

/// `isReceipt`: an event a turn's receipt is sent for: its end,
/// or a crash.
pub(crate) fn is_receipt(e: &SessionEvent) -> bool {
    match &e.kind {
        Some(Kind::TurnCompleted(_)) => true,
        Some(Kind::Status(s)) => s.status == CRASHED,
        _ => false,
    }
}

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
        let (row, who, ns) = {
            let mut st = l.mu.lock().unwrap();
            st.seq += 1;
            e.seq = st.seq;
            e.ts = MessageField::some(SystemTime::now().into());
            if !st.reply.is_empty() {
                // The reply goes on after this event: send it whole again.
                st.reply_queued = 0;
                self.schedule_draft(l, &mut st);
            }
            let epoch = st.row.meta.turn_epoch;
            e.turn_id = if epoch > 0 { format!("{}.{epoch}", st.turn) } else { st.turn.to_string() };
            let p = &mut st.row.progress;
            p.last_event_seq = e.seq;
            p.last_event_at = e.ts.clone();
            let mut row = None;
            match &e.kind {
                Some(Kind::UserMessage(_)) => st.last_user_at = SystemTime::now(),
                // What the agent said last turn is not this turn's progress.
                Some(Kind::TurnStarted(_)) => st.row.progress.last_message_excerpt.clear(),
                Some(Kind::AgentMessage(m)) => {
                    st.row.progress.last_message_excerpt = aide_provider::truncate(&m.text, 280).0;
                    let pics = crate::shown::shown_pictures(&m.text);
                    st.shown.extend(pics);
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
                    // A cut-short turn has no result for its last tool.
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
            let mut ns = None;
            match &e.kind {
                // Nobody is told of a side chat: the owner is reading it.
                _ if !l.side_of.is_empty() => {}
                Some(Kind::QuestionAsked(_) | Kind::QuestionResolved(_)) => ns = Some(NoticeSession::of(&l.id, &st)),
                Some(Kind::TurnCompleted(tc)) => {
                    let mut n = NoticeSession::of(&l.id, &st);
                    st.turn_failed = tc.failure.is_set();
                    // Left running as it ended (工单 #277).
                    n.background = st.row.background.clone();
                    ns = Some(n);
                }
                Some(Kind::BackgroundStopped(b)) => {
                    // Its work stopped and will not wake it: whoever asked for
                    // its last turn is told (工单 #277).
                    let mut n = NoticeSession::of(&l.id, &st);
                    n.background = b.tasks.clone();
                    ns = Some(n);
                }
                Some(Kind::Status(s)) => {
                    // A crash that ends a failed turn was told with the turn.
                    // Any other is told here: an agent that could not start
                    // says why.
                    if s.status == CRASHED && !st.turn_failed {
                        let f = match st.row.progress.last_failure.as_option() {
                            Some(f) if f.message == s.reason => f.clone(),
                            // An earlier turn's.
                            _ => aide_proto::aide::session::v1::Failure {
                                kind: FailureKind::FAILURE_KIND_AGENT_CRASHED.into(),
                                message: s.reason.clone(),
                                ..Default::default()
                            },
                        };
                        let mut n = NoticeSession::of(&l.id, &st);
                        n.failure = Some(f);
                        ns = Some(n);
                    }
                    st.turn_failed = false;
                }
                _ => {}
            }
            (row, who, ns)
        };
        let notice = ns.map(|ns| (ns, e.clone()));
        M.events.inc();
        self.w.put(WriteOp {
            live: Some(l.clone()),
            session_id: l.id.clone(),
            ev: Some(e),
            row,
            output,
            who,
            side: !l.side_of.is_empty(),
            ..Default::default()
        });
        if let Some((ns, e)) = notice
            && let Some(s) = self.arc()
        {
            go(async move { s.notice(ns, e) });
        }
    }

    /// `n.sessions.notice`: what the machine does with a
    /// session's notice: a receipt's expected outputs are checked
    /// (工单 #274), then the notices, news, rooms and usage of later
    /// batches have it.
    pub(crate) fn notice(&self, ns: NoticeSession, e: SessionEvent) {
        let oc = if is_receipt(&e) {
            let turn = match &e.kind {
                Some(Kind::TurnCompleted(tc)) => tc.turn,
                _ => 0,
            };
            self.check_outputs(&ns.id, turn)
        } else {
            None
        };
        if let Some(n) = self.machine() {
            n.notice(&ns, &e, oc);
        }
    }

    /// `addDraft`: reply text the agent is still writing.
    pub(crate) fn add_draft(&self, l: &Arc<Live>, text: &str) {
        let mut st = l.mu.lock().unwrap();
        st.reply.push_str(text);
        self.schedule_draft(l, &mut st);
    }

    /// `scheduleDraft`: the draft's new text is sent soon (mu held).
    fn schedule_draft(&self, l: &Arc<Live>, st: &mut LiveState) {
        if st.draft_timer {
            return;
        }
        let Some(s) = self.arc() else { return };
        st.draft_timer = true;
        let l = l.clone();
        go(async move {
            tokio::time::sleep(DRAFT_EVERY).await;
            s.send_draft(&l);
        });
    }

    /// `sendDraft`: queues the draft's text not yet queued, behind the
    /// events before it, for the subscribers that take drafts. It is never
    /// stored.
    pub(crate) fn send_draft(&self, l: &Arc<Live>) {
        let _g = l.emit_mu.lock().unwrap();
        let d = {
            let mut st = l.mu.lock().unwrap();
            st.draft_timer = false;
            let from = st.reply_queued.min(st.reply.len());
            let d =
                AgentDraft { text: st.reply[from..].to_string(), whole: st.reply_queued == 0, ..Default::default() };
            st.reply_queued = st.reply.len();
            d
        };
        if !d.text.is_empty() {
            self.w.put(WriteOp {
                live: Some(l.clone()),
                session_id: l.id.clone(),
                draft: Some(event(Kind::AgentDraft(Box::new(d)))),
                ..Default::default()
            });
        }
    }

    /// `storeDraft`: a draft the agent never finished is stored as its
    /// message, so that what the owner saw stays (the turn ends, or the
    /// agent moved on).
    pub(crate) fn store_draft(&self, l: &Arc<Live>) {
        let text = {
            let mut st = l.mu.lock().unwrap();
            st.reply_queued = 0;
            std::mem::take(&mut st.reply)
        };
        if !text.trim().is_empty() {
            let m = aide_proto::aide::session::v1::AgentMessage { text, ..Default::default() };
            self.emit(l, event(Kind::AgentMessage(Box::new(m))));
        }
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
        st.never_runs = false; // the stop is recorded, or a new turn waits
        if st.row.status == s || is_terminal(st.row.status) {
            return false;
        }
        let rested = st.row.status == IDLE || st.row.status == CRASHED;
        let side = !st.row.side_of.is_empty();
        self.count(side, st.row.status, -1);
        if is_terminal(s.into()) {
            M.archived.inc();
        } else {
            self.count(side, s.into(), 1);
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
        if (rested && turn_busy(s.into())) || is_terminal(s.into()) {
            // What was put off goes on, or is over (later.rs).
            self.set_later_locked(st, None);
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
    /// meanwhile (工单 #239 S-L03): an interrupt stopped the turn, or
    /// dispatch started it, and reported its own status.
    pub(crate) fn queued_changed(&self, l: &Arc<Live>, reason: &str) {
        let still = l.mu.lock().unwrap().row.status == QUEUED;
        if still {
            self.status_changed(l, QUEUED, reason);
        }
    }

    /// `storeQuietly`: store_row, not activity (updated_at stays, and lists
    /// keep their order); not once the session is retired.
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
        self.changed(&l.id);
    }

    /// `toProto`: the Session a row is.
    pub(crate) fn to_proto(&self, r: &SessionRow) -> Session {
        let meta = self.meta_of_row(r);
        let model = if r.agent_model.is_empty() { r.model.clone() } else { r.agent_model.clone() };
        let effort = if r.effort.is_empty() { r.agent_effort.clone() } else { r.effort.clone() };
        let cache_status = if r.agent == "antigravity" {
            let ctx = r.progress.usage.as_option().map_or(0, |u| u.context_tokens);
            Some(crate::cachewarm::live_cache_status(ctx, &meta, SystemTime::now()))
        } else {
            None
        };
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
            seen: MessageField::some(r.seen.clone()),
            workspace_kept: self.workspace_kept(r),
            mode: r.mode.clone(),
            forked_from_session_id: meta.forked_from_session_id.clone(),
            forked_from_turn: meta.forked_from_turn,
            fork_native: meta.fork_native,
            rescued_from_session_id: meta.rescued_from_session_id.clone(),
            acp_auto_allow: meta.acp_auto_allow.clone(),
            cache_status: cache_status.into(),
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
            output_check: crate::outputs::output_check_proto(&meta.expected_outputs, meta.output_check.as_ref()).into(),
            background_tasks: r.background.clone(),
            expect_pull_request: meta.expect_pull_request,
            requested_model: meta.requested_model.clone(),
            requested_effort: meta.requested_effort.clone(),
            requested_mode: meta.requested_mode.clone(),
            pinned: meta.pinned,
            quota_resume_at: self.quota_resume_at_of(&r.id).into(),
            draft: meta.draft.as_ref().map(crate::drafts::draft_proto).into(),
            steer: r.steer,
            queued_messages: r.queued.clone(),
            interruption_dismissed: meta.interruption_dismissed,
            later: meta.put_off.as_ref().map(crate::later::later_proto).into(),
            unfinished: crate::receipts277::unfinished_proto(r.status, meta.unfinished.as_ref()).into(),
            receipt: crate::receipts277::receipt_proto(meta.receipt.as_ref()).into(),
            side_chat_of: r.side_of.clone(),
            ..Default::default()
        }
    }

    /// `quotaResumeAtOf`: when session id is resumed after its quota
    /// resets; none when no such resume is scheduled (工单 #293).
    pub(crate) fn quota_resume_at_of(&self, id: &str) -> Option<buffa_types::google::protobuf::Timestamp> {
        self.machine().and_then(|n| n.quota_resume_at(id)).map(Into::into)
    }

    /// `failureProto`: f for the API, with when it can be tried again, as
    /// far as the machine knows it now (工单 #293).
    pub(crate) fn failure_proto(&self, agent: &str, f: &Failure) -> aide_proto::aide::session::v1::Failure {
        let mut pf = f.proto();
        if let Some(n) = self.machine() {
            n.stamp_reset(agent, &mut pf, SystemTime::now());
        }
        pf
    }

    /// `workspaceKept`: an archived session whose worktree is still on
    /// disk, as Archive keeps one holding unsaved work. The directory
    /// itself says so; nothing else records it.
    pub(crate) fn workspace_kept(&self, r: &SessionRow) -> bool {
        r.status == ARCHIVED && r.workspace != Workspace::WORKSPACE_IN_PLACE && !self.ws_none() && self.ws_exists(&r.id)
    }
}

impl LiveState {
    /// `clearDraft`: the draft is forgotten: its final message is stored,
    /// or the turn is retried.
    pub(crate) fn clear_draft(&mut self) {
        self.reply.clear();
        self.reply_queued = 0;
    }
}

/// `shownAt`: a session's time as it is shown: in whole seconds, as the
/// store keeps it (工单 #285). Shown finer, every session read back after a
/// restart would be an earlier state than the one its owner's devices held,
/// and they would keep that one.
pub(crate) fn shown_at(t: SystemTime) -> buffa_types::google::protobuf::Timestamp {
    let s = t.duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    buffa_types::google::protobuf::Timestamp { seconds: s as i64, nanos: 0, ..Default::default() }
}
