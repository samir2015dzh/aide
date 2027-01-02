//! A turn's life. Its start
//! (prepare: the worktree, the agent's process, the messages that came
//! meanwhile), its events (pump and on_event), how it ends (completed,
//! stopped, crashed, retried after a rate limit or a dropped connection, or
//! re-run in a fresh provider session), and what its end records
//! (finish_turn: the snapshot, usage, the next turn of the messages that
//! came too late).
//!
//! prepare is one tokio task per start, as Go's goroutine; pump one per
//! agent process. Neither holds a std mutex across an `.await`.

use aide_proto::aide::session::v1::{
    AgentMessage, DiffStat, ResetSource, StatusChanged, ToolCall, ToolResult, TurnCompleted, Usage as PbUsage,
};
use aide_provider::{Event, EventKind, ToolKind};
use buffa::Enumeration as _;

use super::*;
use crate::Project;
use crate::metrics::{M, count_failure, count_resume};

/// `retryFactors` scale Limits.retry_delay, one per automatic retry of a
/// turn.
const RETRY_FACTORS: [u32; 3] = [1, 4, 10];

/// `retryNote`: what the agent is told when its turn goes on by itself (the
/// fake provider knows it by "automatic retry").
pub(crate) const RETRY_NOTE: &str = "[Aide] Your last reply was stopped by a rate limit or capacity error from the model provider. This is an automatic retry: continue from where you stopped.";

/// `networkRetryNote`: RETRY_NOTE after a dropped connection (工单 #182).
pub(crate) const NETWORK_RETRY_NOTE: &str = "[Aide] Your last reply was stopped by a network error reaching the model provider. This is an automatic retry: continue from where you stopped.";

/// `networkRetryBase` caps the first wait after a network failure (工单
/// #182): a dropped connection is usually back at once, unlike a rate
/// limit; the waits then grow as RETRY_FACTORS say.
const NETWORK_RETRY_BASE: Duration = Duration::from_secs(5);

/// `networkLongAttempt`: a network failure after an attempt that ran this
/// long is retried once only.
const NETWORK_LONG_ATTEMPT: Duration = Duration::from_secs(120);

/// `combineInstructions`: the parts that are not empty, a
/// blank line between them.
pub(crate) fn combine_instructions(parts: &[&str]) -> String {
    parts.iter().filter(|p| !p.is_empty()).copied().collect::<Vec<_>>().join("\n\n")
}

/// A retry's wait as retryLater says it: Go's duration, "2m" for "2m0s".
fn wait_text(d: Duration) -> String {
    let g = super::janitor::go_duration(d);
    match g.strip_suffix("m0s") {
        Some(m) => format!("{m}m"),
        None => g,
    }
}

/// What a failed start does: why it failed, or nothing when the start was
/// cut short and nothing is said (an interrupt before anything ran).
type StartFailure = Option<Failure>;

/// What a turn cut short says of the calls its agent never got a result of
/// (工单 #323).
fn unknown_outcome(calls: impl Iterator<Item = String>) -> String {
    let calls: Vec<String> =
        calls.map(|c| aide_provider::truncate(c.trim_start_matches("other: ").trim(), 200).0).collect();
    let n = calls.len();
    format!("; {n} tool call(s) had not answered yet, so whether they took effect is unknown: {}", calls.join("; "))
}

impl Sessions {
    /// `sessionProject`: the project a session's start
    /// goes on in: its own, or the one it was merged into on the way
    /// (工单 #298, #299), or DSH's bridge project made again.
    pub(crate) fn session_project(&self, project_id: &str, worktree: &str) -> Result<Option<Project>> {
        let proj = self.st.project(project_id)?;
        if proj.is_none() && project_id != crate::projectname::AIDE_BRIDGE_PROJECT {
            let to = self.st.merged_into(project_id)?;
            if to.is_empty() {
                return Ok(None);
            }
            return self.st.project(&to);
        }
        if proj.is_some() || project_id != crate::projectname::AIDE_BRIDGE_PROJECT {
            return Ok(proj);
        }
        self.bridge_project_again(worktree)
    }

    /// `prepare`: the start of a session dispatch moved to PREPARING: its
    /// worktree, its agent's process, and the turn begun with what came
    /// while it started.
    pub(crate) async fn prepare(self: Arc<Self>, l: Arc<Live>) {
        // cancel ends the start early, for an interrupt or the watchdog
        // (start_timeout); nothing else limits it. Once the agent is up its
        // session keeps going.
        let cancel = tokio_util::sync::CancellationToken::new();
        let (stopped_early, id, project_id, prompt, resume, restarting, worktree, mut need_worktree, in_place) = {
            let mut st = l.mu.lock().unwrap();
            if self.closing.load(Ordering::SeqCst) {
                return;
            }
            st.prep_cancel = Some(cancel.clone());
            st.prep_cause = None;
            st.prep_started = SystemTime::now();
            // An interrupt since dispatch made it preparing found nothing
            // to cancel yet; one from now on cancels it.
            let need = st.row.worktree.is_empty() || !self.ws_exists(&st.row.id);
            (
                st.stop.is_some(),
                st.row.id.clone(),
                st.row.project_id.clone(),
                st.pending.clone(),
                st.resume,
                st.restarting,
                st.row.worktree.clone(),
                need,
                st.row.workspace == Workspace::WORKSPACE_IN_PLACE,
            )
        };
        if stopped_early {
            // Nothing is started for it.
            self.start_failed(&l, &cancel, None);
            return;
        }
        let proj = match self.session_project(&project_id, &worktree) {
            Ok(Some(p)) => p,
            _ => {
                let e = aide_provider::Error::new(format!("project {} no longer exists", q(&project_id)));
                self.start_fail(&l, &cancel, e);
                return;
            }
        };
        let dir = {
            let mut st = l.mu.lock().unwrap();
            st.repo = proj.path.clone();
            if in_place {
                // The project directory itself, as it was when the session
                // began.
                need_worktree = false;
                if st.row.worktree.is_empty() {
                    st.row.worktree = proj.path.clone();
                }
            }
            st.row.worktree.clone()
        };
        if !need_worktree && !std::fs::metadata(&dir).is_ok_and(|m| m.is_dir()) {
            let e = aide_provider::Error::new(format!("the session's directory {dir} no longer exists"));
            self.start_fail(&l, &cancel, e);
            return;
        }
        if need_worktree {
            let (base_ref, branch) = {
                let st = l.mu.lock().unwrap();
                (st.row.base_commit.clone(), st.row.branch.clone())
            };
            let base_ref = if base_ref.is_empty() { proj.default_base_ref.clone() } else { base_ref };
            let start = std::time::Instant::now();
            let made = self.ws_prepare(&cancel, &l, &proj, &base_ref, &branch, &id).await;
            M.worktree.since(start);
            let (base, branch) = match made {
                Ok(v) => v,
                Err(e) => {
                    self.start_fail(&l, &cancel, e);
                    return;
                }
            };
            let copy_from = {
                let mut st = l.mu.lock().unwrap();
                let from = std::mem::take(&mut st.copy_dirty_from);
                self.save_start_notes(&mut st, &id);
                st.row.base_commit = base;
                st.row.branch = branch;
                st.row.worktree = self.ws_path(&id);
                from
            };
            // Stored now: a start again after a restart (工单 #239 S-02) goes
            // on in this worktree instead of failing to make it again.
            self.store_quietly(&l);
            if !copy_from.is_empty()
                && let Err(e) = crate::fork::copy_working_tree_changes(
                    &crate::workspace::Ctx::none(),
                    &copy_from,
                    &self.ws_path(&id),
                )
                .await
            {
                self.warn("copying dirty workspace files", &[("session", id.clone()), ("err", go_text(&e))]);
            }
        }
        let tmp = aide_base::paths::join(&[&self.data_dir, "sessions", &id, "tmp"]);
        let _ = std::fs::create_dir_all(&tmp);
        let files = self.attachments_dir(&id); // also for files sent later
        let _ = std::fs::create_dir_all(&files);
        let mut env = aide_proc::shellenv::env(&tmp);
        env.extend(aide_base::brandenv::both("SESSION", &id));
        match self.st.session_ports(&id) {
            Ok(base) => {
                let p = aide_base::brandenv::PREFIX;
                env.push(format!("{p}PORT_BASE={base}"));
                env.push(format!("{p}PORT_COUNT={}", crate::store::PORT_BLOCK));
            }
            Err(e) => self.warn("no ports for the session", &[("session", id.clone()), ("err", go_text(&e))]),
        }
        // A side chat with no conversation of its own yet, or no more, begins
        // with a copy of the one it is beside, as that is now.
        let beside = self.conversation_beside(&l);
        let n = self.machine();
        let (mut spec, agent, account, worktree, cached_kickoff) = {
            let mut st = l.mu.lock().unwrap();
            if !st.row.meta_loaded {
                st.row.meta = self.load_session_meta(&id);
                st.row.meta_loaded = true;
            }
            env.push(format!("{}WORKTREE={}", aide_base::brandenv::PREFIX, st.row.worktree));
            let input = prompt.input();
            let mut spec = aide_provider::StartSpec {
                work_dir: st.row.worktree.clone(),
                temp_dir: tmp.clone(),
                prompt: prompt.text.clone(),
                images: input.images,
                files: input.files,
                read_dirs: vec![files.clone()],
                model: st.row.model.clone(),
                model_scope: format!("{}/{id}", st.row.project_id),
                acp_auto_allow: st.row.meta.acp_auto_allow.clone(),
                effort: st.row.effort.clone(),
                speed: st.row.speed,
                mode: st.row.mode.clone(),
                title: st.row.title.clone(),
                auto_title: st.row.meta.title_by.is_empty(),
                env,
                gate: Some(crate::gate::gate(
                    id.clone(),
                    st.row.created_by.clone(),
                    st.warm_flag.clone(),
                    self.machine().map(|n| n.audit.clone()),
                )),
                ..Default::default()
            };
            if let Some(n) = &n {
                spec.mcp_servers.extend(n.mcp_servers(&id));
            }
            spec.mcp_servers.extend(st.row.meta.mcp_servers.iter().map(|m| m.server()));
            spec.instructions =
                combine_instructions(&[&crate::workspacereq::workspace_prompt(&proj.path), &st.row.meta.system_prompt]);
            if beside.is_some() {
                spec.side = true;
                // What was attached to the session it is beside.
                spec.read_dirs.push(self.attachments_dir(&l.side_of));
            }
            spec.project = proj.id.clone();
            // Held to its project's preset as it is now (工单 #200), resumed
            // too.
            spec.ceiling = crate::defaults::claude_ceiling(&st.row.agent, Some(&proj));
            if let Some(n) = &n {
                spec.requester = n.known_clients().get(&st.row.created_by).map(|c| c.label.clone()).unwrap_or_default();
            }
            if resume && !st.row.provider_ref.is_empty() {
                spec.resume_ref = st.row.provider_ref.clone();
            } else if let Some(beside) = &beside {
                spec.fork_ref = beside.clone();
                spec.prompt = crate::sidechat::SIDE_NOTICE.to_string() + &prompt.text;
            } else if !resume && !st.fork_ref.is_empty() {
                spec.fork_ref = std::mem::take(&mut st.fork_ref);
                self.save_start_notes(&mut st, &id);
            } else {
                spec.new_ref = new_uuid();
                if st.turn > 0 || !st.rollback_notice.is_empty() {
                    // An existing session (or a fork's first turn) in a
                    // fresh provider session.
                    let notice = if st.rollback_notice.is_empty() {
                        continuity_notice(&st.lost_context, in_place)
                    } else {
                        st.rollback_notice.clone()
                    };
                    spec.prompt = notice + &prompt.text;
                }
            }
            (spec, st.row.agent.clone(), st.row.account.clone(), st.row.worktree.clone(), st.kickoff_snapshot.clone())
        };
        let kickoff_on = agent == "antigravity" && n.as_ref().is_none_or(|n| n.kickoff_enabled("antigravity"));
        let mut cached = cached_kickoff;
        let mut ensure_kickoff = || -> String {
            if !kickoff_on {
                return String::new();
            }
            if !cached.is_empty() {
                return cached.clone();
            }
            let snap = crate::kickoff::build_antigravity_kickoff_pack(&proj.path, &worktree);
            let mut st = l.mu.lock().unwrap();
            if st.kickoff_snapshot.is_empty() {
                st.kickoff_snapshot = snap.clone();
            }
            cached = st.kickoff_snapshot.clone();
            cached.clone()
        };
        if spec.resume_ref.is_empty() && spec.fork_ref.is_empty() {
            let pack = ensure_kickoff();
            if !pack.is_empty() {
                spec.prompt = format!("{pack}\n\n{}", spec.prompt);
            }
        }
        let Some(n) = n else {
            self.start_fail(&l, &cancel, aide_provider::Error::new("the machine is closing"));
            return;
        };
        if spec.side && spec.resume_ref.is_empty() && spec.fork_ref.is_empty() {
            self.start_fail(&l, &cancel, aide_provider::Error::new(crate::sidechat::NOTHING_TO_READ));
            return;
        }
        if n.provider(&agent).is_none() {
            // A custom agent removed since.
            let e = aide_provider::fail(
                FailureKind::FAILURE_KIND_START_FAILED,
                format!("the agent {} is no longer on this machine", q(&agent)),
            );
            self.start_fail(&l, &cancel, e);
            return;
        }
        // The account it started with, resumed or not (工单 #191).
        // Held while the agent starts with it, to the end here, when its
        // process is the session's or did not start: never removed under
        // it.
        let _hold = match self.account_env(&agent, &account) {
            Ok(a) => {
                spec.env.extend(a.env);
                a.hold
            }
            Err(e) => {
                self.start_fail(&l, &cancel, e);
                return;
            }
        };
        self.note_dsh_shell(&agent, &crate::dshbridge::session_id(&spec.new_ref), !spec.new_ref.is_empty());
        let resuming = !spec.resume_ref.is_empty();
        let start = std::time::Instant::now();
        let mut started = self.start_agent(&n, &agent, &cancel, spec.clone()).await;
        M.provider_start.since(start);
        if resuming && started.is_ok() {
            count_resume(&agent, "resumed");
        }
        if resuming
            && !cancel.is_cancelled()
            && let Err(e) = &started
        {
            let f = aide_provider::failure_of(e, FailureKind::FAILURE_KIND_START_FAILED);
            if f.kind != FailureKind::FAILURE_KIND_RESUME_REJECTED {
                // Not evidence that the conversation is gone (login,
                // network, ...): kept for a later retry.
                self.warn("resume failed; session kept", &[("session", id.clone()), ("err", e.to_string())]);
                count_resume(&agent, "failed_kept");
                self.start_failed(&l, &cancel, Some(f));
                return;
            }
            self.warn(
                "resume refused, continuing in a fresh provider session",
                &[("session", id.clone()), ("err", e.to_string())],
            );
            count_resume(&agent, "rejected_fresh");
            self.drop_context(
                &l,
                None,
                &f,
                "the agent's session could not be resumed; continuing in a fresh one (the agent is told the earlier conversation is lost)",
            );
            spec.resume_ref.clear();
            if let Some(beside) = beside {
                spec.fork_ref = beside;
                spec.prompt = crate::sidechat::SIDE_NOTICE.to_string() + &prompt.text;
            } else {
                spec.new_ref = new_uuid();
                spec.prompt = continuity_notice(&f.message, in_place) + &prompt.text;
            }
            let pack = ensure_kickoff();
            if !pack.is_empty() {
                spec.prompt = format!("{pack}\n\n{}", spec.prompt);
            }
            self.note_dsh_shell(&agent, &crate::dshbridge::session_id(&spec.new_ref), true);
            started = self.start_agent(&n, &agent, &cancel, spec.clone()).await;
        }
        let started = match started {
            Ok(s) => s,
            Err(e) => {
                // The session is kept; a later message retries.
                self.start_fail(&l, &cancel, e);
                return;
            }
        };
        let ps = started.session.clone();
        let pg_start = aide_provider::proc_start(ps.pgid());
        enum Up {
            Closing,
            Stopped(Failure, bool, Vec<Message>),
            Cancelled(Option<Failure>),
            Started(u32, u128),
        }
        let up = 'up: {
            let mut st = l.mu.lock().unwrap();
            st.prep_cancel = None;
            if self.closing.load(Ordering::SeqCst) {
                break 'up Up::Closing;
            }
            if let Some(f) = st.stop.take() {
                // Interrupted while preparing.
                let restarted = st.restarting;
                let dropped = Self::take_unstarted(&mut st);
                self.save_unsent(&mut st, &id);
                break 'up Up::Stopped(f, restarted, dropped);
            }
            if cancel.is_cancelled() {
                // The watchdog stopped it as it came up.
                break 'up Up::Cancelled(st.prep_cause.take());
            }
            st.sess = Some(ps.clone());
            st.rollback_notice.clear();
            self.save_start_notes(&mut st, &id);
            st.row.pgid = ps.pgid() as i64;
            st.row.pgid_start = pg_start;
            st.proc_started = Some(SystemTime::now());
            if !restarting {
                st.turn += 1;
                st.retries = 0;
            }
            let now = SystemTime::now();
            st.turn_started = now;
            st.last_event = now;
            st.awaiting_first = true;
            if !restarting || st.row.progress.turn_started_at.is_unset() {
                // A restarted turn is the same turn.
                st.row.progress.turn_started_at = MessageField::some(now.into());
            }
            st.last_progress = now;
            st.last_err = None;
            st.turn_msg = prompt.clone();
            st.turn_tools = 0;
            st.resumed_start = !spec.resume_ref.is_empty();
            st.finishing = false;
            st.restarting = false;
            if !prompt.by.is_empty() {
                st.asker = prompt.by.clone();
                st.asker_conv = prompt.conv.clone();
            }
            st.pending = Message::default();
            st.resume = false;
            self.save_unsent(&mut st, &id);
            let took = SystemTime::now().duration_since(st.prep_started).unwrap_or_default().as_millis();
            Up::Started(st.turn, took)
        };
        let (turn, took) = match up {
            Up::Started(turn, took) => (turn, took),
            Up::Closing => {
                let _ = ps.close().await;
                return;
            }
            Up::Stopped(f, restarted, dropped) => {
                let _ = ps.close().await;
                self.drop_queued_messages(&id, &dropped);
                self.stopped(&l, f, restarted);
                return;
            }
            Up::Cancelled(cause) => {
                let _ = ps.close().await;
                self.start_failed_err(&l, &cancel, aide_provider::Error::new("context canceled"), cause);
                return;
            }
        };
        self.info(
            "agent started",
            &[
                ("session", id.clone()),
                ("agent", agent.clone()),
                ("pid", ps.pgid().to_string()),
                ("resumed", (!spec.resume_ref.is_empty()).to_string()),
                ("took", format!("{took}ms")),
            ],
        );
        // No later message goes into the turn before those that came while
        // the agent was starting (工单 #302).
        let steering = l.steer_mu.lock().await;
        self.set_status(&l, RUNNING, "");
        if !restarting {
            // A restarted turn was already announced.
            let ts = TurnStarted { turn, asker: prompt.by.clone(), ..Default::default() };
            self.emit(&l, event(Kind::TurnStarted(Box::new(ts))));
            self.emit_user(&l, &prompt);
        }
        // Messages sent while the agent was starting: into this turn if it
        // takes them (before pumping, so the turn cannot have finished).
        let pending = std::mem::take(&mut l.mu.lock().unwrap().follow_ups);
        let mut left = Vec::new(); // the next turn's, before any that came for it meanwhile
        for m in pending {
            if m.mode == SendMode::SEND_MODE_QUEUE || !self.steer(&l, &ps, &m).await {
                left.push(m.queued());
            }
        }
        drop(steering);
        let any_left = !left.is_empty();
        // An interrupt that came after the check above, while the session
        // was still preparing, had nothing to cancel: it stops the turn
        // now, and leaves nothing to stop the next start (工单 #239 S-05).
        // Taken before the agent is heard: a resume it refuses starts the
        // turn again, and an interrupt from then on is that start's.
        let stop = {
            let mut st = l.mu.lock().unwrap();
            left.append(&mut st.follow_ups);
            st.follow_ups = left;
            self.save_unsent(&mut st, &id);
            st.stop.take()
        };
        if any_left {
            self.store_quietly(&l); // its queued messages changed
        }
        go(self.clone().pump(l.clone(), ps.clone(), started.events));
        if let Some(f) = stop {
            self.stop_turn(&l, Some(ps), f, IDLE);
        }
    }

    /// The agent's start, cut short by cancel.
    async fn start_agent(
        &self,
        n: &Arc<Machine>,
        agent: &str,
        cancel: &tokio_util::sync::CancellationToken,
        spec: aide_provider::StartSpec,
    ) -> std::result::Result<aide_provider::Started, aide_provider::Error> {
        let Some(prov) = n.provider(agent) else {
            return Err(aide_provider::Error::new(format!("the agent {} is no longer on this machine", q(agent))));
        };
        tokio::select! {
            _ = cancel.cancelled() => Err(aide_provider::Error::new("context canceled")),
            r = prov.start(spec) => r,
        }
    }

    /// What a start that was stopped leaves of the turn it was to run: its
    /// prompt (not a restarted turn's, which ran) and what came meanwhile,
    /// to be dropped (mu held).
    fn take_unstarted(st: &mut LiveState) -> Vec<Message> {
        let mut dropped = Vec::new();
        let pending = std::mem::take(&mut st.pending);
        if !st.restarting {
            dropped.push(pending);
        }
        dropped.append(&mut st.follow_ups);
        st.resume = false;
        st.restarting = false;
        dropped
    }

    /// prepare's `fail`: the start failed with e, or with why it was cut
    /// short.
    fn start_fail(&self, l: &Arc<Live>, cancel: &tokio_util::sync::CancellationToken, e: aide_provider::Error) {
        let cause = l.mu.lock().unwrap().prep_cause.take();
        self.start_failed_err(l, cancel, e, cause);
    }

    fn start_failed_err(
        &self,
        l: &Arc<Live>,
        cancel: &tokio_util::sync::CancellationToken,
        e: aide_provider::Error,
        cause: Option<Failure>,
    ) {
        if self.closing.load(Ordering::SeqCst) {
            cancel.cancel();
            l.mu.lock().unwrap().prep_cancel = None;
            return;
        }
        // Why it was stopped.
        let f = cause.unwrap_or_else(|| aide_provider::failure_of(&e, FailureKind::FAILURE_KIND_START_FAILED));
        self.warn("session failed to start", &[("session", l.id.clone()), ("err", f.message.clone())]);
        self.start_failed(l, cancel, Some(f));
    }

    /// prepare's `failed`: ends a start that did not get the agent up. The
    /// session is kept, crashed (idle when interrupted), and a later
    /// message retries.
    fn start_failed(&self, l: &Arc<Live>, cancel: &tokio_util::sync::CancellationToken, f: StartFailure) {
        cancel.cancel();
        let (stop, dropped, restarted) = {
            let mut st = l.mu.lock().unwrap();
            st.prep_cancel = None;
            if self.closing.load(Ordering::SeqCst) {
                return;
            }
            let stop = st.stop.take();
            let restarted = st.restarting;
            let mut dropped = Vec::new();
            if stop.is_some() {
                // Interrupted: what it was to run never runs.
                dropped = Self::take_unstarted(&mut st);
                self.save_unsent(&mut st, &l.id);
            }
            (stop, dropped, restarted)
        };
        if let Some(stop) = stop {
            self.drop_queued_messages(&l.id, &dropped);
            self.stopped(l, stop, restarted);
            return;
        }
        let Some(s) = self.arc() else { return };
        let l = l.clone();
        let f = f.unwrap_or_else(|| Failure::new(FailureKind::FAILURE_KIND_START_FAILED, "the session did not start"));
        go(async move { s.interrupt_start(&l, f).await });
    }

    /// `pump`: the agent process's events, then its end.
    pub(crate) async fn pump(
        self: Arc<Self>,
        l: Arc<Live>,
        ps: Arc<dyn aide_provider::Session>,
        mut events: aide_provider::Events,
    ) {
        let running = crate::metrics::up(&M.procs);
        while let Some(e) = events.recv().await {
            self.w.room().await;
            self.on_event(&l, &ps, e).await;
        }
        ps.done().wait().await;
        drop(running);
        self.background_stopped(&l, &ps);
        let (mine, status, told) = {
            let mut st = l.mu.lock().unwrap();
            let mine = st.sess.as_ref().is_some_and(|s| same_sess(s, &ps));
            if mine {
                st.sess = None;
                st.row.pgid = 0;
            }
            let told = st
                .row
                .progress
                .last_failure
                .as_option()
                .is_some_and(|f| f.kind == FailureKind::FAILURE_KIND_MEMORY_LIMIT);
            (mine, st.row.status, told)
        };
        let err = ps.err();
        let guarded =
            err.as_ref().is_some_and(|e| aide_provider::classify(e.text()) == FailureKind::FAILURE_KIND_MEMORY_LIMIT);
        if mine && let Some(wc) = self.warm_turn(&l.id) {
            // Its process ended during a prompt cache warm-up (M4.1).
            let mut msg = "agent process exited during cache warmup".to_string();
            if let Some(e) = &err {
                msg += &format!(": {e}");
            }
            wc.set_err_if_empty(&msg);
            wc.finish();
            self.dispatch();
            return;
        }
        if mine && turn_active(status) {
            let mut msg = "agent process exited unexpectedly".to_string();
            if let Some(e) = &err {
                msg += &format!(": {e}");
            }
            self.warn(
                "agent process exited during a turn",
                &[
                    ("session", l.id.clone()),
                    ("pid", ps.pgid().to_string()),
                    ("err", err.as_ref().map(|e| e.to_string()).unwrap_or_default()),
                ],
            );
            let kind =
                if guarded { FailureKind::FAILURE_KIND_MEMORY_LIMIT } else { FailureKind::FAILURE_KIND_AGENT_CRASHED };
            self.interrupt_turn(&l, &ps, Failure::new(kind, msg));
        } else if mine {
            // Ended on its own between turns: the next message resumes it,
            // said here so the log tells why (工单 #201).
            self.info(
                "agent process ended while idle",
                &[
                    ("session", l.id.clone()),
                    ("pid", ps.pgid().to_string()),
                    ("err", err.as_ref().map(|e| e.to_string()).unwrap_or_default()),
                ],
            );
            if guarded && !told {
                // Stopped by the memory guard between turns: said in the
                // session too, as the guard stops no agent unseen (工单 #249).
                let f = Failure::new(
                    FailureKind::FAILURE_KIND_MEMORY_LIMIT,
                    err.as_ref().map(|e| e.to_string()).unwrap_or_default(),
                );
                let ev = ErrorEvent {
                    message: f.message.clone(),
                    failure: MessageField::some(f.proto()),
                    ..Default::default()
                };
                self.emit(&l, event(Kind::Error(Box::new(ev))));
            }
            self.store_quietly(&l); // its group forgotten (工单 #239 S-01)
        }
        self.dispatch();
    }

    /// `onEvent`: one of the agent's events.
    pub(crate) async fn on_event(&self, l: &Arc<Live>, ps: &Arc<dyn aide_provider::Session>, mut e: Event) {
        // A prompt cache warm-up's turn (M4.1): its events are its own.
        let wc = self.warm_turn(&l.id);
        let stale = {
            let mut st = l.mu.lock().unwrap();
            st.last_event = SystemTime::now();
            if e.kind != EventKind::Error && e.kind != EventKind::Title {
                // An error (a retry), or a name, is not progress.
                st.last_progress = st.last_event;
            }
            if wc.is_none() && st.awaiting_first && e.kind != EventKind::Ref && e.kind != EventKind::Title {
                st.awaiting_first = false;
                M.first_event.since_time(st.turn_started);
            }
            !st.sess.as_ref().is_some_and(|s| same_sess(s, ps))
        };
        // What became of a call left running in the background is so even
        // from a process the session has let go.
        if stale && !(e.kind == EventKind::ToolResult && e.background) {
            return;
        }
        match e.kind {
            EventKind::Background => {
                self.set_background(l, ps, &e.tasks);
                return;
            }
            EventKind::Title => {
                if wc.is_none() {
                    self.agent_title(l, &e).await;
                }
                return;
            }
            EventKind::RunsIn => {
                self.dsh_runs_in(l, &e.text);
                return;
            }
            EventKind::Compacted => {
                // Said in the conversation where it happened (工单 #292): a
                // StatusChanged with no status, which changes none.
                if wc.is_none() {
                    let sc = StatusChanged { reason: "compacted".into(), ..Default::default() };
                    self.emit(l, event(Kind::Status(Box::new(sc))));
                }
                return;
            }
            EventKind::Wake => {
                if wc.is_none() {
                    self.wake(l, ps, &e.text);
                }
                return;
            }
            _ => {}
        }
        if let Some(wc) = &wc
            && e.kind != EventKind::Ref
        {
            let fmsg = e.failure.as_ref().map(|f| f.message.clone()).unwrap_or_default();
            let or = |a: &str, b: &str| if a.is_empty() { b.to_string() } else { a.to_string() };
            match e.kind {
                EventKind::Error => wc.set_err(&or(&e.text, &fmsg)),
                EventKind::TurnCompleted => {
                    let msg = or(&or(&e.text, &fmsg), "warmup turn failed");
                    wc.complete(e.usage.clone(), e.is_error, &msg);
                }
                _ => {}
            }
            return;
        }
        if wc.is_none() && crate::burnmonitor::off_turn_output(&e) {
            let st = l.mu.lock().unwrap();
            let s = st.row.status;
            if !turn_active(s) && s != QUEUED && s != PREPARING {
                self.note_off_turn(&l.id, SystemTime::now(), &aide_provider::Usage::default());
            }
        }
        match e.kind {
            EventKind::Ref => {
                let (row, from, fork_native) = {
                    let mut st = l.mu.lock().unwrap();
                    let made = e.r#ref != st.row.provider_ref;
                    self.note_dsh_shell(&st.row.agent.clone(), &e.r#ref, made);
                    st.row.provider_ref = e.r#ref.clone();
                    if !e.model.is_empty() {
                        st.row.agent_model = e.model.clone();
                        st.row.agent_effort = e.effort.clone();
                    }
                    // The mode the agent says it runs in is the session's
                    // (工单 #200).
                    let from = st.row.mode.clone();
                    if !e.mode.is_empty() {
                        st.row.mode = e.mode.clone();
                    }
                    if e.fork_native {
                        if !st.row.meta_loaded {
                            st.row.meta = self.load_session_meta(&st.row.id);
                            st.row.meta_loaded = true;
                        }
                        st.row.meta.fork_native = true;
                        self.save_session_meta(&st.row.id, &st.row.meta);
                    }
                    (clone_row(&st.row), from, e.fork_native)
                };
                self.store_row(l, false);
                if !l.side_of.is_empty()
                    && let Err(e) = self.st.note_side_ref(&row.agent, &row.provider_ref)
                {
                    self.warn("noting a side chat's conversation", &[("session", l.id.clone()), ("err", go_text(&e))]);
                }
                if fork_native {
                    self.changed(&row.id);
                }
                if !e.mode.is_empty() && e.mode != from {
                    let was = if from.is_empty() { "default" } else { &from };
                    self.audit_log(AuditRecord {
                        kind: "session.mode".into(),
                        subject: row.agent.clone(),
                        session: row.id.clone(),
                        decision: "allow".into(),
                        detail: format!("from={was} to={} reported=true", e.mode),
                        ..Default::default()
                    });
                    self.info(
                        "the agent runs in another mode",
                        &[("session", row.id.clone()), ("from", from), ("to", e.mode.clone())],
                    );
                }
                if let (Some(o), Some(n)) = (e.offers.take(), self.machine()) {
                    n.offered(&row.agent, o);
                }
            }
            EventKind::AgentDraft => self.add_draft(l, &e.text),
            EventKind::AgentMessage => {
                l.mu.lock().unwrap().clear_draft();
                let m = AgentMessage { text: e.text, ..Default::default() };
                self.emit(l, event(Kind::AgentMessage(Box::new(m))));
            }
            EventKind::Question => {
                if let Some(q) = e.question.take() {
                    self.store_draft(l);
                    if l.side_of.is_empty() {
                        self.ask(l, ps, q).await;
                    } else {
                        crate::sidechat::decline(ps, &q.id).await;
                    }
                }
            }
            EventKind::ToolCall => {
                self.store_draft(l);
                let mut tc = ToolCall {
                    call_id: e.call_id.clone(),
                    kind: e.tool_kind.as_str().into(),
                    name: e.tool_name.clone(),
                    summary: e.summary.clone(),
                    decision: "allow".into(),
                    ..Default::default()
                };
                if let Some(d) = &e.decision {
                    if !d.allow {
                        tc.decision = "deny".into();
                    }
                    tc.reason = d.reason.clone();
                }
                {
                    let mut st = l.mu.lock().unwrap();
                    st.turn_tools += 1;
                    st.tools.insert(e.call_id.clone(), format!("{}: {}", e.tool_name, e.summary));
                    if !matches!(e.tool_kind, ToolKind::Read | ToolKind::Search | ToolKind::Network) {
                        st.may_have_edits = true;
                    }
                }
                self.emit(l, event(Kind::ToolCall(Box::new(tc))));
            }
            EventKind::ToolResult => {
                l.mu.lock().unwrap().tools.remove(&e.call_id);
                let mut r = ToolResult {
                    call_id: e.call_id.clone(),
                    summary: e.summary.clone(),
                    is_error: e.is_error,
                    truncated: e.truncated,
                    ..Default::default()
                };
                let mut whole = String::new();
                if e.summary.len() > crate::views::INLINE_OUTPUT {
                    // Kept whole beside its event, which holds its start.
                    r.summary = aide_provider::truncate(&e.summary, crate::views::INLINE_OUTPUT).0;
                    r.size = e.summary.len() as u64;
                    r.truncated = true;
                    whole = e.summary;
                }
                self.emit_output(l, event(Kind::ToolResult(Box::new(r))), whole);
            }
            EventKind::Error => {
                let f =
                    e.failure.clone().unwrap_or_else(|| Failure::new(aide_provider::classify(&e.text), e.text.clone()));
                {
                    let mut st = l.mu.lock().unwrap();
                    st.last_err = Some(f.clone());
                    st.last_err_at = SystemTime::now();
                }
                let ev = ErrorEvent {
                    message: e.text.clone(),
                    failure: MessageField::some(f.proto()),
                    ..Default::default()
                };
                self.emit(l, event(Kind::Error(Box::new(ev))));
            }
            EventKind::TurnCompleted => {
                if e.is_error && e.failure.is_none() {
                    // As the turn reports it (finish_turn).
                    e.failure = Some(Failure::new(aide_provider::classify(&e.text), e.text.clone()));
                }
                let kind = Failure::kind_of(e.failure.as_ref());
                match kind {
                    FailureKind::FAILURE_KIND_RATE_LIMIT | FailureKind::FAILURE_KIND_NETWORK => {
                        if self.retry_later(l, ps, e.failure.as_ref().expect("a failure")) {
                            return;
                        }
                        // Out of retries: the process goes, the conversation
                        // stays (工单 #182).
                        self.recycle_process(l, Some(ps));
                    }
                    FailureKind::FAILURE_KIND_AGENT_CRASHED | FailureKind::FAILURE_KIND_MEMORY_LIMIT => {
                        self.recycle_process(l, Some(ps));
                    }
                    FailureKind::FAILURE_KIND_PROVIDER_ERROR => {
                        let agy = l.mu.lock().unwrap().row.agent == "antigravity";
                        if agy {
                            self.recycle_process(l, Some(ps));
                        }
                    }
                    FailureKind::FAILURE_KIND_RESUME_REJECTED => {
                        let (retry, agent) = {
                            let st = l.mu.lock().unwrap();
                            (st.resumed_start && st.turn_tools == 0, st.row.agent.clone())
                        };
                        let f = e.failure.clone().expect("a failure");
                        if retry {
                            count_resume(&agent, "rejected_fresh");
                            self.restart_fresh(l, Some(ps), &f);
                            return;
                        }
                        self.drop_context(l, Some(ps), &f, "");
                    }
                    FailureKind::FAILURE_KIND_CONTEXT_OVERFLOW => {
                        let f = e.failure.clone().expect("a failure");
                        self.drop_context(l, Some(ps), &f, "");
                    }
                    _ => {}
                }
                self.complete_turn(l, e, IDLE).await;
            }
            _ => {}
        }
    }

    /// `agentTitle`: the name the agent gave its conversation
    /// is the session's title, as titles.rs decides; not activity.
    pub(crate) async fn agent_title(&self, l: &Arc<Live>, e: &Event) {
        let mut took = None;
        let (row, live, res) = self
            .change_row(l, true, |r| {
                if !r.meta_loaded {
                    r.meta = self.load_session_meta(&r.id);
                    r.meta_loaded = true;
                }
                let Some(t) = crate::titles::take_agent_title(&mut r.title, &mut r.meta, e) else { return false };
                if t.meta_changed {
                    self.save_session_meta(&r.id, &r.meta);
                }
                let changed = t.from != r.title;
                took = Some(t);
                changed
            })
            .await;
        if let Err(err) = res {
            self.warn("taking the agent's title", &[("session", l.id.clone()), ("err", go_text(&err))]);
            return;
        }
        let (Some(row), Some(t)) = (row, took) else { return };
        if !live || t.from == row.title {
            return;
        }
        self.audit_log(AuditRecord {
            kind: "session.rename".into(),
            subject: row.agent.clone(),
            session: row.id.clone(),
            decision: "allow".into(),
            detail: format!("by=agent generated={}", e.generated),
            ..Default::default()
        });
    }

    /// `interruptTurn`: a turn that went wrong (stalled, crashed) stops: the
    /// session is crashed, and the next message retries.
    pub(crate) fn interrupt_turn(&self, l: &Arc<Live>, ps: &Arc<dyn aide_provider::Session>, f: Failure) {
        self.stop_turn(l, Some(ps.clone()), f, CRASHED);
    }

    /// `stopTurn`: the turn in progress ends with failure f and the session
    /// moves to status; the agent process goes, its conversation is resumed
    /// next time.
    pub(crate) fn stop_turn(
        &self,
        l: &Arc<Live>,
        ps: Option<Arc<dyn aide_provider::Session>>,
        f: Failure,
        status: SessionStatus,
    ) {
        let ps = {
            let mut st = l.mu.lock().unwrap();
            if !turn_active(st.row.status) || st.finishing {
                return;
            }
            st.finishing = true;
            let ps = ps.or_else(|| st.sess.clone());
            if let (Some(cur), Some(p)) = (&st.sess, &ps)
                && same_sess(cur, p)
            {
                st.sess = None;
                st.row.pgid = 0;
            }
            ps
        };
        let Some(s) = self.arc() else { return };
        let l = l.clone();
        go(async move {
            if let Some(ps) = ps {
                let _ = ps.close().await;
            }
            let e = Event {
                kind: EventKind::TurnCompleted,
                is_error: true,
                text: f.message.clone(),
                failure: Some(f),
                ..Default::default()
            };
            s.finish_turn(&l, e, status).await;
        });
    }

    /// `interruptStart`: a turn whose agent could not be started is
    /// reported, keeping the session (and its provider session) and the
    /// turn's prompt for a later message.
    pub(crate) async fn interrupt_start(&self, l: &Arc<Live>, f: Failure) {
        let agent = l.mu.lock().unwrap().row.agent.clone();
        let pf = self.failure_proto(&agent, &f);
        let (account, restarted) = {
            let mut st = l.mu.lock().unwrap();
            let restarted = st.restarting;
            if restarted {
                // A restarted turn had started, its prompt recorded in it: it
                // ends, failed, with its TurnCompleted, as when its agent
                // crashes; what came meanwhile goes with it (工单 #239 S-04).
                st.pending = Message::default();
                st.finishing = true;
            } else {
                st.row.error = pf.message.clone();
                st.row.progress.last_failure = MessageField::some(pf.clone());
                // The agent never got the prompt, nor what came while it was
                // starting: kept for the next turn, which the next message
                // starts.
                for m in std::mem::take(&mut st.follow_ups) {
                    st.pending = st.pending.join(&m);
                }
                st.idle_since = SystemTime::now();
            }
            st.resume = false;
            st.restarting = false;
            self.save_unsent(&mut st, &l.id);
            (st.row.account.clone(), restarted)
        };
        if restarted {
            self.saw_sign_in(&agent, &account, Some(&pf));
            let e = Event {
                kind: EventKind::TurnCompleted,
                is_error: true,
                text: f.message.clone(),
                failure: Some(f),
                ..Default::default()
            };
            self.finish_turn(l, e, CRASHED).await;
            return;
        }
        count_failure(&agent, &pf);
        self.saw_sign_in(&agent, &account, Some(&pf));
        let ev =
            ErrorEvent { message: pf.message.clone(), failure: MessageField::some(pf.clone()), ..Default::default() };
        self.emit(l, event(Kind::Error(Box::new(ev))));
        self.set_status(l, CRASHED, &pf.message);
        self.dispatch();
    }

    /// `dropContext`: a provider conversation that cannot continue is
    /// forgotten; the next turn starts a fresh provider session and is told
    /// why.
    pub(crate) fn drop_context(
        &self,
        l: &Arc<Live>,
        ps: Option<&Arc<dyn aide_provider::Session>>,
        f: &Failure,
        note: &str,
    ) {
        {
            let mut st = l.mu.lock().unwrap();
            st.row.provider_ref.clear();
            st.lost_context = f.message.clone();
            if let (Some(p), Some(cur)) = (ps, &st.sess)
                && same_sess(cur, p)
            {
                st.sess = None;
                st.row.pgid = 0;
            }
        }
        self.store_row(l, false);
        if let Some(ps) = ps.cloned() {
            go(async move {
                let _ = ps.close().await;
            });
        }
        if !note.is_empty() {
            let ev = ErrorEvent { message: note.into(), failure: MessageField::some(f.proto()), ..Default::default() };
            self.emit(l, event(Kind::Error(Box::new(ev))));
        }
    }

    /// `restartFresh`: the current turn re-runs in a fresh provider session
    /// after the resume was refused before the turn did anything.
    pub(crate) fn restart_fresh(&self, l: &Arc<Live>, ps: Option<&Arc<dyn aide_provider::Session>>, f: &Failure) {
        self.drop_context(
            l,
            ps,
            f,
            "the agent's session could not be resumed; retrying this turn in a fresh one (the agent is told the earlier conversation is lost)",
        );
        let changed = {
            let mut st = l.mu.lock().unwrap();
            st.clear_draft();
            st.pending = st.turn_msg.clone();
            st.resume = false;
            st.restarting = true;
            st.queued_at = SystemTime::now();
            st.restart_joined.clear();
            // Queued under the same lock: an interrupt in between would
            // stop the turn, and the re-run start over it (工单 #239 S-L03).
            self.set_status_locked(&mut st, QUEUED)
        };
        Self::hook(&self.queued_hook);
        if changed {
            self.queued_changed(l, "restarting in a fresh agent session");
        }
        self.dispatch();
    }

    /// `retryPlan`: the wait before retry n (from 0) after f, and how many
    /// retries a turn has for it; started is when the failed attempt's
    /// process started.
    pub(crate) fn retry_plan(&self, f: &Failure, n: u32, started: Option<SystemTime>) -> (Duration, u32) {
        let mut base = self.limits.retry_delay;
        let mut budget = RETRY_FACTORS.len() as u32;
        if f.kind == FailureKind::FAILURE_KIND_NETWORK {
            base = base.min(NETWORK_RETRY_BASE);
            if started.is_some_and(|t| SystemTime::now().duration_since(t).unwrap_or_default() >= NETWORK_LONG_ATTEMPT)
            {
                budget = 1;
            }
        }
        let wait = RETRY_FACTORS.get(n as usize).map_or(Duration::ZERO, |k| base * *k);
        (wait, budget)
    }

    /// `recycleProcess`: the agent's process goes after a turn failed in a
    /// way that may have left it broken (a lost connection, a crash): the
    /// next turn starts a fresh one that resumes the same conversation.
    pub(crate) fn recycle_process(&self, l: &Arc<Live>, ps: Option<&Arc<dyn aide_provider::Session>>) {
        let Some(ps) = ps else { return };
        let mine = {
            let mut st = l.mu.lock().unwrap();
            let mine = st.sess.as_ref().is_some_and(|s| same_sess(s, ps));
            if mine {
                st.sess = None;
                st.row.pgid = 0;
            }
            mine
        };
        if mine {
            let ps = ps.clone();
            go(async move {
                let _ = ps.close().await;
            });
        }
    }

    /// `retryLater`: a turn that failed on a rate limit (or a dropped
    /// connection) goes on: the agent process goes; after a wait the
    /// conversation is resumed and told to continue, still in this turn,
    /// so nobody hears of the failure unless the retries run out. false:
    /// the turn fails now.
    pub(crate) fn retry_later(&self, l: &Arc<Live>, ps: &Arc<dyn aide_provider::Session>, f: &Failure) -> bool {
        self.store_draft(l); // a reply cut short stays as far as it got
        let Some(s) = self.arc() else { return false };
        let Ok(rt) = tokio::runtime::Handle::try_current() else { return false };
        // The retry starts once its error is recorded, however short the wait.
        let (told, was_told) = tokio::sync::oneshot::channel();
        let (n, wait, budget, retry_at) = {
            let mut st = l.mu.lock().unwrap();
            let n = st.retries;
            let (wait, budget) = self.retry_plan(f, n, st.proc_started);
            let mine = st.sess.as_ref().is_some_and(|x| same_sess(x, ps));
            if self.limits.retry_delay.is_zero()
                || n >= budget
                || st.finishing
                || !mine
                || st.row.provider_ref.is_empty()
            {
                return false;
            }
            st.retries += 1;
            // What the retry's note and status say.
            st.last_err = Some(f.clone());
            st.last_err_at = SystemTime::now();
            let retry_at = st.last_err_at + wait;
            st.sess = None;
            st.row.pgid = 0;
            st.tools.clear();
            let epoch = st.retry_epoch + 1;
            st.retry_epoch = epoch;
            let l2 = l.clone();
            let task = rt.spawn(async move {
                tokio::time::sleep(wait).await;
                let _ = was_told.await;
                let st = l2.mu.lock().unwrap();
                // Nor while it is being finished (工单 #239 S-L01): the turn
                // ended, or a message started the retry.
                if st.retry_timer.is_none() || st.retry_epoch != epoch || st.finishing {
                    return;
                }
                s.start_retry(&l2, st, Message::default(), None);
            });
            st.retry_timer = Some(task.abort_handle());
            (n, wait, budget, retry_at)
        };
        let ps = ps.clone();
        go(async move {
            let _ = ps.close().await;
        });
        let msg = format!("{} (retrying in {}, {} of {budget})", f.message.trim(), wait_text(wait), n + 1);
        // Its process goes and the retry resumes it: said here, so the log
        // tells why it started again (工单 #201).
        self.warn(
            "turn retries by itself",
            &[
                ("session", l.id.clone()),
                ("kind", f.kind.proto_name().into()),
                ("wait", wait_text(wait)),
                ("retry", (n + 1).to_string()),
                ("of", budget.to_string()),
                ("err", f.message.trim().into()),
            ],
        );
        let mut pf = f.proto();
        pf.hint =
            "the machine retries the turn by itself; wait for the turn to end instead of sending the message again"
                .into();
        pf.resets_at = MessageField::some(retry_at.into());
        pf.reset_source = ResetSource::RESET_SOURCE_RETRY.into(); // 工单 #293
        let ev = ErrorEvent { message: msg, failure: MessageField::some(pf), ..Default::default() };
        self.emit(l, event(Kind::Error(Box::new(ev))));
        let _ = told.send(());
        true
    }

    /// `startRetry`: the turn waiting to retry is resumed, with m when a
    /// message came meanwhile. It is called with mu held, and emit_mu
    /// before it when ordered (take), and lets them go.
    pub(crate) fn start_retry(
        &self,
        l: &Arc<Live>,
        mut st: MutexGuard<'_, LiveState>,
        m: Message,
        ordered: Option<MutexGuard<'_, ()>>,
    ) {
        if let Some(t) = st.retry_timer.take() {
            t.abort();
        }
        // The note records no message of its own, even if a failed start
        // keeps it for the next turn.
        let (note, why) = if Failure::kind_of(st.last_err.as_ref()) == FailureKind::FAILURE_KIND_NETWORK {
            (NETWORK_RETRY_NOTE, "retrying after a network error")
        } else {
            (RETRY_NOTE, "retrying after a rate limit")
        };
        let mut p = Message { text: note.into(), quiet: true, ..Default::default() };
        let with_m = !m.text.is_empty() || !m.files.is_empty();
        st.restart_joined.clear();
        if with_m {
            p = p.join(&m);
            st.restart_joined = vec![m.clone()];
        }
        st.pending = p;
        st.resume = true;
        st.restarting = true;
        st.queued_at = SystemTime::now();
        self.save_unsent(&mut st, &l.id);
        // Queued under the same lock: an interrupt in between would stop
        // the turn, and the retry start over it (工单 #239 S-L03).
        let changed = self.set_status_locked(&mut st, QUEUED);
        drop(st);
        if with_m {
            // A restarted turn records no prompt of its own; in order: an
            // interrupt now records the turn's end after m (工单 #239 7.1).
            if ordered.is_some() {
                self.emit_user_ordered(l, &m);
            } else {
                let _g = l.emit_mu.lock().unwrap();
                self.emit_user_ordered(l, &m);
            }
        }
        drop(ordered);
        Self::hook(&self.queued_hook);
        if changed {
            self.queued_changed(l, why);
        }
        self.dispatch();
    }

    /// `completeTurn`: the turn finishes with the agent's result.
    pub(crate) async fn complete_turn(&self, l: &Arc<Live>, e: Event, status: SessionStatus) {
        {
            let mut st = l.mu.lock().unwrap();
            if st.finishing {
                return;
            }
            st.finishing = true;
        }
        self.finish_turn(l, e, status).await;
    }

    /// `finishTurn`: the worktree's snapshot, the turn recorded, and the
    /// session moved to status (IDLE, or CRASHED when the turn was cut
    /// short).
    pub(crate) async fn finish_turn(&self, l: &Arc<Live>, mut e: Event, status: SessionStatus) {
        self.store_draft(l); // a reply cut short stays as far as it got
        self.drop_questions(l);
        let (id, turn, repo, agent, account, model, agent_model, shown, work_dir, in_place, edits, turn_started) = {
            let mut st = l.mu.lock().unwrap();
            st.resumed_start = false;
            if let Some(t) = st.retry_timer.take() {
                // Ended (interrupted) while waiting to retry.
                t.abort();
            }
            let in_place = st.row.workspace == Workspace::WORKSPACE_IN_PLACE;
            // In place: no snapshots, the directory and its git are the
            // owner's.
            let edits = st.may_have_edits && !self.ws_none() && !in_place;
            st.may_have_edits = false;
            let open = std::mem::take(&mut st.tools);
            if let Some(f) = &mut e.failure
                && f.kind == FailureKind::FAILURE_KIND_AGENT_CRASHED
                && !open.is_empty()
            {
                f.message += &unknown_outcome(open.into_values());
                e.text = f.message.clone();
            }
            (
                st.row.id.clone(),
                st.turn,
                st.repo.clone(),
                st.row.agent.clone(),
                st.row.account.clone(),
                st.row.model.clone(),
                st.row.agent_model.clone(),
                std::mem::take(&mut st.shown),
                st.row.worktree.clone(),
                in_place,
                edits,
                st.turn_started,
            )
        };
        M.turn.since_time(turn_started);
        let u = &e.usage;
        let mut cost_usd = u.cost_usd;
        let mut cost_estimated = false;
        let eff_model = if agent_model.is_empty() { model.clone() } else { agent_model.clone() };
        if cost_usd == 0.0 && (u.input_tokens > 0 || u.output_tokens > 0) {
            let est = if agent == "antigravity" {
                let cached = u.cache_read_tokens + u.cache_write_tokens;
                let uncached = u.input_tokens.saturating_sub(cached);
                aide_agy::agyapp::estimate_reference_cost(
                    &eff_model,
                    uncached,
                    u.cache_read_tokens,
                    u.cache_write_tokens,
                    u.output_tokens,
                )
            } else {
                None
            };
            let est = est.or_else(|| {
                self.machine().and_then(|n| n.estimate_turn_cost(&agent, &eff_model, u.input_tokens, u.output_tokens))
            });
            if let Some(est) = est {
                cost_usd = est;
                cost_estimated = true;
            }
        }
        let mut tc = TurnCompleted {
            turn,
            result: e.text.clone(),
            is_error: e.is_error,
            usage: MessageField::some(PbUsage {
                input_tokens: u.input_tokens,
                output_tokens: u.output_tokens,
                cost_usd,
                cost_estimated,
                context_tokens: u.context_tokens,
                context_window: u.context_window,
                cache_read_tokens: u.cache_read_tokens,
                cache_write_tokens: u.cache_write_tokens,
                thinking_tokens: u.thinking_tokens,
                ttft_ms: u.ttft_ms,
                streaming_ms: u.streaming_ms,
                ..Default::default()
            }),
            shown: self.keep_shown(&id, &work_dir, &shown),
            ..Default::default()
        };
        if e.is_error {
            let f = e.failure.clone().unwrap_or_else(|| Failure::new(aide_provider::classify(&e.text), e.text.clone()));
            let pf = self.failure_proto(&agent, &f);
            count_failure(&agent, &pf);
            if pf.kind != FailureKind::FAILURE_KIND_INTERRUPTED {
                self.warn(
                    "turn failed",
                    &[
                        ("session", id.clone()),
                        ("turn", turn.to_string()),
                        ("kind", pf.kind.as_known().map(|k| k.proto_name()).unwrap_or_default().into()),
                        ("message", pf.message.clone()),
                    ],
                );
            }
            tc.failure = MessageField::some(pf);
        }
        self.saw_sign_in(&agent, &account, tc.failure.as_option());
        let (commit, turn_stat, err) = if edits {
            let start = std::time::Instant::now();
            let made = self.ws().snapshot(&crate::workspace::Ctx::none(), &repo, &id, turn).await;
            M.snapshot.since(start);
            match made {
                Ok((c, st)) => (c, st, None),
                Err(e) => (String::new(), DiffStat::default(), Some(e)),
            }
        } else {
            // Nothing could have changed files: the previous commit stays.
            M.snapshot_skipped.inc();
            let (mut commit, base) = {
                let st = l.mu.lock().unwrap();
                (st.last_commit.clone(), st.row.base_commit.clone())
            };
            let mut err = None;
            // After a restart or unarchive, the last commit in memory is
            // empty: a reply without edits keeps the earlier turns' snapshot.
            if commit.is_empty() && !in_place && !self.ws_none() {
                let mut prev = turn.saturating_sub(1);
                while prev > 0 {
                    match self.st.turn_commit(&id, prev) {
                        Ok(c) if !c.is_empty() => {
                            commit = c;
                            break;
                        }
                        Ok(_) => {}
                        Err(e) => {
                            err = Some(e);
                            break;
                        }
                    }
                    prev -= 1;
                }
            }
            if commit.is_empty() && err.is_none() {
                commit = base;
            }
            (commit, DiffStat::default(), err)
        };
        if in_place {
        } else if let Some(err) = &err {
            self.warn("snapshot failed", &[("session", id.clone()), ("err", go_text(err))]);
        } else {
            tc.commit = commit.clone();
            tc.diff_stat = MessageField::some(turn_stat);
            // Committed with (or before) the TurnCompleted event that follows.
            self.w.put(WriteOp {
                turn: Some(crate::writer::TurnRec { session_id: id.clone(), turn, commit: commit.clone() }),
                ..Default::default()
            });
            let created = l.mu.lock().unwrap().row.created_at;
            self.write_checkpoint(&repo, &id, turn, &commit, edits, created).await;
        }
        let owner_following = self.following(&id, "owner");
        let now = SystemTime::now();
        {
            let mut st = l.mu.lock().unwrap();
            if !commit.is_empty() {
                st.last_commit = commit.clone();
            }
            let tu = tc.usage.as_option().cloned().unwrap_or_default();
            let p = &mut st.row.progress;
            p.turn_count = turn;
            p.turn_started_at = MessageField::none();
            let pu = p.usage.get_or_insert_default();
            pu.input_tokens += tu.input_tokens;
            pu.output_tokens += tu.output_tokens;
            pu.cache_read_tokens += tu.cache_read_tokens;
            pu.cache_write_tokens += tu.cache_write_tokens;
            pu.thinking_tokens += tu.thinking_tokens;
            pu.streaming_ms += tu.streaming_ms;
            if tu.ttft_ms > 0 {
                pu.ttft_ms = tu.ttft_ms;
            }
            pu.cost_usd += tu.cost_usd;
            if tu.cost_estimated {
                pu.cost_estimated = true;
            }
            if tu.context_tokens > 0 {
                // The latest, not a sum: a turn that says none leaves it.
                pu.context_tokens = tu.context_tokens;
            }
            if tu.context_window > 0 {
                // Likewise the latest the agent said (工单 #287).
                pu.context_window = tu.context_window;
            }
            p.last_failure = tc.failure.clone();
            st.row.result = e.text.clone();
            if !e.text.is_empty() {
                st.row.progress.last_message_excerpt = aide_provider::truncate(&e.text, 280).0;
            }
            if st.row.agent == "antigravity" {
                self.antigravity_turn(&mut st, &tc, now, owner_following, turn_started);
            }
            st.idle_since = now;
        }
        self.emit(l, event(Kind::TurnCompleted(Box::new(tc.clone()))));
        let reason = if status != IDLE {
            tc.failure.as_option().map(|f| f.message.clone()).unwrap_or_default()
        } else {
            String::new()
        };
        // Messages that arrived too late for this turn: the next one,
        // without an idle in between (callers waiting for idle wait for
        // them too). A failed turn takes them with it, like the messages
        // steered into it.
        enum Next {
            Send(Arc<dyn aide_provider::Session>, Box<Message>),
            Queued,
            Settled(bool, Vec<Message>),
        }
        let next = {
            let mut st = l.mu.lock().unwrap();
            let mut next = std::mem::take(&mut st.follow_ups);
            self.save_unsent(&mut st, &l.id); // next is the next turn's prompt, or dropped
            let mut dropped = Vec::new();
            if is_terminal(st.row.status) || status != IDLE || tc.is_error {
                dropped = std::mem::take(&mut next);
            }
            if !next.is_empty() {
                let m = next[1..].iter().fold(next[0].clone(), |m, o| m.join(o));
                match self.next_turn_locked(l, st, m) {
                    Some((ps, m)) => Next::Send(ps, Box::new(m)),
                    None => Next::Queued,
                }
            } else {
                Next::Settled(self.set_status_locked(&mut st, status), dropped)
            }
        };
        match next {
            // send_turn stops the turn when the agent does not take it.
            Next::Send(ps, m) => {
                let _ = self.send_turn(l, ps, *m).await;
            }
            Next::Queued => {}
            Next::Settled(changed, dropped) => {
                if !dropped.is_empty() {
                    self.drop_queued_messages(&l.id, &dropped);
                    if !is_terminal(status.into()) {
                        let msg = format!(
                            "{} message(s) sent during the turn were not delivered because it failed; send them again",
                            dropped.len()
                        );
                        let ev = ErrorEvent { message: msg, ..Default::default() };
                        self.emit(l, event(Kind::Error(Box::new(ev))));
                    }
                }
                if changed {
                    self.status_changed(l, status, &reason);
                }
            }
        }
        self.dispatch();
        if tc.is_error && tc.failure.as_option().is_some_and(|f| f.kind == FailureKind::FAILURE_KIND_QUOTA) {
            let ag = l.mu.lock().unwrap().row.agent.clone();
            if let Some(n) = self.machine() {
                n.on_quota_failure(&l.id, &ag);
            }
        } else if !tc.is_error {
            // It went through: auto-resumes count again from none.
            self.quota_resume_off(&l.id, true);
        }
        match tc.diff_stat.as_option() {
            None => {}
            Some(d) if d.files_changed == 0 => {}
            Some(d) if turn == 1 => {
                // The cumulative stat of a one-turn session is the turn's.
                l.mu.lock().unwrap().row.progress.diff_stat = MessageField::some(d.clone());
                self.store_row(l, false);
            }
            Some(_) => self.refresh_diff_stat(l),
        }
    }

    /// `refreshDiffStat`: the cumulative diff stat is computed again off
    /// the turn's critical path, requests that arrive while one runs
    /// coalesced.
    pub(crate) fn refresh_diff_stat(&self, l: &Arc<Live>) {
        {
            let mut st = l.mu.lock().unwrap();
            if st.stat_running {
                st.stat_pending = true;
                return;
            }
            st.stat_running = true;
        }
        let Some(s) = self.arc() else { return };
        let l = l.clone();
        go(async move {
            loop {
                let (repo, base, head) = {
                    let mut st = l.mu.lock().unwrap();
                    st.stat_pending = false;
                    (st.repo.clone(), st.row.base_commit.clone(), st.last_commit.clone())
                };
                let res = crate::workspace::diff_stat(&repo, &base, &head).await;
                let again = {
                    let mut st = l.mu.lock().unwrap();
                    if let Ok(d) = res
                        && head == st.last_commit
                    {
                        // A rollback meanwhile set its own.
                        st.row.progress.diff_stat = MessageField::some(d);
                    }
                    let again = st.stat_pending;
                    if !again {
                        st.stat_running = false;
                    }
                    again
                };
                s.store_row(&l, false);
                if !again {
                    return;
                }
            }
        });
    }

    /// `stopped`: a start an interrupt stopped ends: a turn that never ran
    /// is settled; a restarted one (after a rate limit, or in a fresh agent
    /// session), which had started, ends as an interrupted turn does, with
    /// its TurnCompleted (工单 #239 S-04).
    pub(crate) fn stopped(&self, l: &Arc<Live>, f: Failure, restarted: bool) {
        if !restarted {
            self.settle(l, &f, IDLE);
            return;
        }
        l.mu.lock().unwrap().finishing = true;
        let Some(s) = self.arc() else { return };
        let l = l.clone();
        go(async move {
            let e = Event {
                kind: EventKind::TurnCompleted,
                is_error: true,
                text: f.message.clone(),
                failure: Some(f),
                ..Default::default()
            };
            s.finish_turn(&l, e, IDLE).await;
        });
    }

    /// `settle`: f is recorded for a turn that never ran, and the session
    /// moves to status.
    pub(crate) fn settle(&self, l: &Arc<Live>, f: &Failure, status: SessionStatus) {
        let agent = l.mu.lock().unwrap().row.agent.clone();
        let pf = self.failure_proto(&agent, f);
        l.mu.lock().unwrap().row.progress.last_failure = MessageField::some(pf.clone());
        let msg = pf.message.clone();
        let ev = ErrorEvent { message: msg.clone(), failure: MessageField::some(pf), ..Default::default() };
        self.emit(l, event(Kind::Error(Box::new(ev))));
        self.set_status(l, status, &msg);
        self.dispatch();
    }

    /// `sawSignIn`: the machine hears what a turn that ended (f: its
    /// failure, or none when it did not fail) showed of the agent's
    /// sign-in.
    pub(crate) fn saw_sign_in(&self, agent: &str, account: &str, f: Option<&aide_proto::aide::session::v1::Failure>) {
        let Some(n) = self.machine() else { return };
        match f.map(|f| f.kind.as_known()) {
            Some(Some(FailureKind::FAILURE_KIND_AUTH)) => {
                n.session_signed_in(agent, account, false, &f.unwrap().message)
            }
            None | Some(Some(FailureKind::FAILURE_KIND_UNSPECIFIED)) => n.session_signed_in(agent, account, true, ""),
            _ => {}
        }
    }

    /// `auditPluginCommand`: a message that is a plugin command is audited
    /// (工单 #182: claude-agent-acp ≥ 0.113 runs `/plugin`, `/plugins` and
    /// `/marketplace` itself, installing plugins outside Aide's gate). The
    /// owner's ruling (2026-11-30): anyone may send one; each is audited,
    /// with who sent it and the command line.
    pub(crate) fn audit_plugin_command(&self, p: &Principal, id: &str, text: &str) {
        let Some(cmd) = plugin_command(text) else { return };
        self.audit_log(AuditRecord {
            kind: "agent.plugin".into(),
            subject: p.id(),
            session: id.into(),
            action: cmd,
            decision: "allow".into(),
            ..Default::default()
        });
    }
}

/// `pluginCommand`: a message's plugin command line, when it is one: its
/// first word /plugin, /plugins or /marketplace (at most 200 bytes of its
/// line).
pub(crate) fn plugin_command(text: &str) -> Option<String> {
    let t = text.trim();
    let first = t.split('\n').next().unwrap_or_default();
    let word = first.split(' ').next().unwrap_or_default();
    if !matches!(word, "/plugin" | "/plugins" | "/marketplace") {
        return None;
    }
    let mut end = first.len().min(200);
    // Go cuts bytes; a cut inside a character keeps its start, which Rust
    // cannot hold in a str: the line is cut before that character.
    while !first.is_char_boundary(end) {
        end -= 1;
    }
    Some(first[..end].trim().to_string())
}

impl Machine {
    /// `estimateTurnCost`: a turn's cost in USD by open
    /// reference pricing, when the agent does not say it.
    pub(crate) fn estimate_turn_cost(&self, agent: &str, model: &str, input: u64, output: u64) -> Option<f64> {
        if input == 0 && output == 0 {
            return None;
        }
        let (model, resolved) = {
            let c = self.mu.lock().unwrap();
            let info = c.infos.get(agent).cloned().unwrap_or_default();
            let mut model = model.to_string();
            if model.is_empty() {
                if let Some(d) = c.defaults.get(agent).filter(|d| !d.model.is_empty()) {
                    model = d.model.clone();
                } else if !info.own.model.is_empty() {
                    model = info.own.model.clone();
                }
            }
            let resolved = info
                .models
                .iter()
                .find(|m| m.id.eq_ignore_ascii_case(&model) && !m.resolved.is_empty())
                .map(|m| m.resolved.clone())
                .unwrap_or_default();
            (model, resolved)
        };
        if let Some(usd) = self.catalog.estimate_cost_usd(&model, &resolved, input, output) {
            return Some(usd);
        }
        if agent == "antigravity" {
            let m = if resolved.is_empty() { &model } else { &resolved };
            return aide_agy::agyapp::estimate_reference_cost(m, input, 0, 0, output);
        }
        None
    }
}

#[cfg(test)]
mod unit {
    use super::*;

    #[test]
    fn wait_texts() {
        assert_eq!(wait_text(Duration::from_secs(30)), "30s");
        assert_eq!(wait_text(Duration::from_secs(120)), "2m");
        assert_eq!(wait_text(Duration::from_secs(90)), "1m30s");
        assert_eq!(wait_text(Duration::from_millis(40)), "40ms");
        assert_eq!(wait_text(Duration::from_secs(300)), "5m");
    }

    /// TestPluginCommand.
    #[test]
    fn plugin_commands() {
        for (text, want) in [
            ("/plugin install x@y", Some("/plugin install x@y")),
            ("  /plugins  ", Some("/plugins")),
            ("/marketplace add foo\nmore", Some("/marketplace add foo")),
            ("/pluginx", None),
            ("please run /plugin", None),
            ("", None),
        ] {
            assert_eq!(plugin_command(text).as_deref(), want, "{text:?}");
        }
        let long = format!("/plugin {}", "a".repeat(300));
        assert_eq!(plugin_command(&long).unwrap().len(), 200);
    }

    #[test]
    fn instructions_combine() {
        assert_eq!(combine_instructions(&["", "a", "", "b"]), "a\n\nb");
        assert_eq!(combine_instructions(&["", ""]), "");
    }
}
