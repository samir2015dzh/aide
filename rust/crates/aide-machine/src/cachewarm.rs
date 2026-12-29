//! An Antigravity session's prompt cache (cachewarm.go, 工单 #214): what a
//! turn's end says of it, how warm it is now, and the silent keepalive
//! turn that warms it, asked for or by the janitor.

use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use aide_proto::aide::session::v1::__buffa::oneof::session_event::Kind;
use aide_proto::aide::session::v1::{CacheWarmupEvent, Session, SessionCacheStatus, SessionStatus, TurnCompleted};
use buffa::MessageField;
use connectrpc::ErrorCode;
use tokio_util::sync::CancellationToken;

use crate::audit::AuditRecord;
use crate::sessionmeta::{GoTime, SessionMeta};
use crate::sessions::{Live, LiveState, Principal, PrincipalKind, Sessions, event, reason};
use crate::writer::{WriteOp, snapshot_row};
use crate::{Result, cerr};

pub(crate) const CACHE_TTL_SECONDS: u32 = 300;
pub(crate) const CACHE_TTL: Duration = Duration::from_secs(300);
pub(crate) const MIN_CACHE_CONTEXT_TOKENS: u64 = 4096;
const CACHE_RETAINED_FLOOR: f64 = 0.70;
const GEMINI4_SMALL_DELTA_EXEMPTION: u64 = 2050;
const MAX_AUTO_WARMUPS_PER_TURN: u32 = 3;
const AUTO_WARM_TIMEOUT: Duration = Duration::from_secs(45);

pub(crate) const CACHE_WARMUP_PROMPT: &str =
    "Reply OK only to keep the prompt cache warm. Do not call any tools or modify any files.";

const IDLE: SessionStatus = SessionStatus::SESSION_STATUS_IDLE;
const CRASHED: SessionStatus = SessionStatus::SESSION_STATUS_CRASHED;

/// `warmupCapture`: what the warm-up turn's events say, its end and why it
/// failed, kept from the session's own events (the pump hands them here).
#[derive(Default)]
pub(crate) struct WarmupCapture {
    st: Mutex<(aide_provider::Usage, String)>,
    done: CancellationToken,
}

impl WarmupCapture {
    pub(crate) fn set_err(&self, msg: &str) {
        self.st.lock().unwrap().1 = msg.to_string();
    }

    pub(crate) fn set_err_if_empty(&self, msg: &str) {
        let mut st = self.st.lock().unwrap();
        if st.1.is_empty() {
            st.1 = msg.to_string();
        }
    }

    pub(crate) fn complete(&self, u: aide_provider::Usage, is_err: bool, err: &str) {
        {
            let mut st = self.st.lock().unwrap();
            st.0 = u;
            if is_err && st.1.is_empty() {
                st.1 = err.to_string();
            }
        }
        self.finish();
    }

    fn snapshot(&self) -> (aide_provider::Usage, String) {
        self.st.lock().unwrap().clone()
    }

    pub(crate) fn finish(&self) {
        self.done.cancel();
    }
}

fn is_gemini4_model(model: &str) -> bool {
    let m = model.trim().to_lowercase();
    m.contains("gemini-4") || m.contains("gemini 4")
}

fn or<'a>(a: &'a str, b: &'a str) -> &'a str {
    if a.is_empty() { b } else { a }
}

fn since(now: SystemTime, t: SystemTime) -> Duration {
    now.duration_since(t).unwrap_or_default()
}

/// `buildLiveCacheStatus`: the session's prompt cache as it stands at now.
pub(crate) fn live_cache_status(context_tokens: u64, meta: &SessionMeta, now: SystemTime) -> SessionCacheStatus {
    let context_tokens = if context_tokens == 0 { meta.prev_context_tokens } else { context_tokens };
    let mut cs = SessionCacheStatus {
        ttl_seconds: CACHE_TTL_SECONDS,
        context_tokens,
        warmup_count: meta.warmup_count,
        warmup_input_tokens: meta.warmup_input_tokens,
        warmup_output_tokens: meta.warmup_output_tokens,
        auto_warmup: meta.auto_warmup,
        last_drop_cause: meta.last_drop_cause.clone(),
        last_drop_wasted_tokens: meta.last_drop_wasted_tokens,
        ..Default::default()
    };
    let last = meta.last_cache_at.0;
    if let Some(t) = last {
        cs.last_request_at = MessageField::some(crate::checks::timestamp(t));
    }
    if context_tokens == 0 && last.is_none() {
        cs.warmth = "unknown".into();
        cs.unavailable_reason = "no token usage or request timestamp recorded yet".into();
        return cs;
    }
    if context_tokens > 0 && context_tokens < MIN_CACHE_CONTEXT_TOKENS {
        cs.warmth = "under_threshold".into();
        return cs;
    }
    let Some(last) = last else {
        cs.warmth = "unknown".into();
        cs.unavailable_reason = "last request timestamp unavailable".into();
        return cs;
    };
    cs.expires_at = MessageField::some(crate::checks::timestamp(last + CACHE_TTL));
    let idle = since(now, last);
    cs.warmth = if idle < Duration::from_secs(60) {
        "hot"
    } else if idle < CACHE_TTL {
        "warm"
    } else {
        "cold"
    }
    .into();
    cs
}

impl Sessions {
    /// The warm-up turn of session id under way, if one is (`l.warmTurn`).
    pub(crate) fn warm_turn(&self, id: &str) -> Option<Arc<WarmupCapture>> {
        self.machine()?.m4_1.warm_turns.lock().unwrap().get(id).cloned()
    }

    /// `noteAntigravityTurnCacheLocked`: what a turn's end says of the
    /// prompt cache, and why it dropped when it did (st held).
    pub(crate) fn note_antigravity_turn_cache_locked(&self, st: &mut LiveState, tc: &TurnCompleted, now: SystemTime) {
        let Some(u) = tc.usage.as_option() else { return };
        if st.row.agent != "antigravity" {
            return;
        }
        if !st.row.meta_loaded {
            st.row.meta = self.load_session_meta(&st.row.id);
            st.row.meta_loaded = true;
        }
        let cur_ctx = if u.context_tokens == 0 { u.input_tokens } else { u.context_tokens };
        if u.input_tokens == 0 && u.cache_read_tokens == 0 && cur_ctx == 0 {
            return;
        }
        let cur_model = or(&st.row.agent_model, &st.row.model).to_string();
        let m = &mut st.row.meta;
        let (prev_ctx, prev_at) = (m.prev_context_tokens, m.last_cache_at.0);
        if prev_ctx >= MIN_CACHE_CONTEXT_TOKENS {
            let retained = u.cache_read_tokens as f64 / prev_ctx as f64;
            let small_gemini4_delta = is_gemini4_model(&cur_model)
                && u.cache_read_tokens > 0
                && prev_ctx >= u.cache_read_tokens
                && prev_ctx - u.cache_read_tokens < GEMINI4_SMALL_DELTA_EXEMPTION;
            if retained < CACHE_RETAINED_FLOOR && !small_gemini4_delta {
                let wasted = prev_ctx.saturating_sub(u.cache_read_tokens);
                m.last_drop_cause = if !m.prev_model.is_empty()
                    && !cur_model.is_empty()
                    && !m.prev_model.eq_ignore_ascii_case(&cur_model)
                {
                    "model_switch"
                } else if cur_ctx > 0 && (cur_ctx as f64) < prev_ctx as f64 * 0.75 {
                    "compaction_or_truncation"
                } else if prev_at.is_some_and(|t| since(now, t) >= CACHE_TTL) {
                    "ttl_idle_expiry"
                } else {
                    "prefix_drift"
                }
                .into();
                m.last_drop_wasted_tokens = wasted;
            }
        }
        m.last_cache_at = GoTime(Some(now));
        if cur_ctx > 0 {
            m.prev_context_tokens = cur_ctx;
        }
        if !cur_model.is_empty() {
            m.prev_model = cur_model;
        }
        m.auto_warmups_this_turn = 0;
        m.cold_miss_tripped = false;
    }

    /// `antigravityTurn`: what an Antigravity turn's end records of its
    /// cache and of a turn nobody watched (st held).
    pub(crate) fn antigravity_turn(
        &self,
        st: &mut LiveState,
        tc: &TurnCompleted,
        now: SystemTime,
        owner_following: bool,
        turn_started: SystemTime,
    ) {
        self.note_antigravity_turn_cache_locked(st, tc, now);
        let id = st.row.id.clone();
        let u = tc.usage.as_option().cloned().unwrap_or_default();
        self.with_burn(&id, |b| {
            if owner_following {
                b.unattended_since = None;
                b.unattended_turns = 0;
                b.unattended_in_tokens = 0;
                b.unattended_out_tokens = 0;
                b.unattended_cost_usd = 0.0;
            } else {
                if b.unattended_since.is_none() {
                    b.unattended_since = Some(if turn_started != SystemTime::UNIX_EPOCH { turn_started } else { now });
                }
                b.unattended_turns += 1;
                b.unattended_in_tokens += u.input_tokens;
                b.unattended_out_tokens += u.output_tokens;
                b.unattended_cost_usd += u.cost_usd;
            }
        });
        if st.row.meta_loaded && !st.row.meta.is_zero() {
            self.save_session_meta(&id, &st.row.meta);
        }
    }

    /// `SetAutoWarmup`: automatic prompt cache keepalive on a session, on
    /// or off (工单 #214).
    pub(crate) fn set_auto_warmup(&self, p: &Principal, id: &str, auto: bool) -> Result<Session> {
        let (l, _) = self.find(p, id, p.kind != PrincipalKind::Owner)?;
        let Some(l) = l else {
            return Err(cerr(
                ErrorCode::FailedPrecondition,
                format!("session {id} is archived (read-only); unarchive it first"),
            ));
        };
        let row = {
            let mut st = l.mu.lock().unwrap();
            if !st.row.meta_loaded {
                st.row.meta = self.load_session_meta(id);
                st.row.meta_loaded = true;
            }
            st.row.meta.auto_warmup = auto;
            if auto {
                st.row.meta.cold_miss_tripped = false;
            }
            self.save_session_meta(id, &st.row.meta);
            snapshot_row(&mut st.row)
        };
        self.audit_log(AuditRecord {
            kind: "session.auto_warmup".into(),
            subject: p.id(),
            session: id.into(),
            decision: "allow".into(),
            detail: format!("auto_warmup={auto}"),
            ..Default::default()
        });
        self.changed(id);
        Ok(self.to_proto(&row))
    }

    /// `WarmCache`: a silent keepalive turn on an idle Antigravity session,
    /// its prompt cache's time renewed without a bubble of its own in the
    /// conversation (工单 #214).
    pub(crate) async fn warm_cache(self: &Arc<Self>, p: &Principal, id: &str) -> Result<Session> {
        let (l, r) = self.find(p, id, p.kind != PrincipalKind::Owner)?;
        if r.agent != "antigravity" {
            return Err(cerr(
                ErrorCode::FailedPrecondition,
                "prompt cache warmup is only supported for Antigravity sessions",
            ));
        }
        let Some(l) = l else {
            return Err(cerr(
                ErrorCode::FailedPrecondition,
                format!("session {id} is archived (read-only); unarchive it first"),
            ));
        };
        self.exec_warm_cache(&p.id(), &l, false, None).await
    }

    /// `maybeAutoWarmLocked`: whether the janitor warms the session's cache
    /// now (st held): on, idle, between 10 and 60 seconds before it goes
    /// cold, at most three times a turn, not after a miss.
    pub(crate) fn maybe_auto_warm_locked(&self, st: &mut LiveState, now: SystemTime) -> bool {
        if st.row.agent != "antigravity" || st.row.status != IDLE {
            return false;
        }
        if st.warming || st.rollback.is_some() || st.row.provider_ref.is_empty() {
            return false;
        }
        if !st.row.meta_loaded {
            st.row.meta = self.load_session_meta(&st.row.id);
            st.row.meta_loaded = true;
        }
        let m = &st.row.meta;
        let Some(last) = m.last_cache_at.0 else { return false };
        if !m.auto_warmup || m.cold_miss_tripped || m.auto_warmups_this_turn >= MAX_AUTO_WARMUPS_PER_TURN {
            return false;
        }
        let ctx = m.prev_context_tokens.max(st.row.progress.usage.as_option().map_or(0, |u| u.context_tokens));
        if ctx < MIN_CACHE_CONTEXT_TOKENS {
            return false;
        }
        let Ok(rem) = (last + CACHE_TTL).duration_since(now) else { return false };
        rem >= Duration::from_secs(10) && rem <= Duration::from_secs(60)
    }

    /// `runAutoWarm`: the janitor's warm-up, in the background: not while
    /// the machine or the agent is paused, nor while a quota warm-up of
    /// the agent runs (工单 #222).
    pub(crate) fn run_auto_warm(&self, l: &Arc<Live>) {
        let Some(n) = self.machine() else { return };
        if n.is_paused() || self.agent_paused_until("antigravity").0 {
            return;
        }
        if n.quota_warming("antigravity") {
            return;
        }
        let (s, l) = (n.sessions.clone(), l.clone());
        crate::sessions::go(async move {
            let _ = s.exec_warm_cache("auto", &l, true, Some(AUTO_WARM_TIMEOUT)).await;
        });
    }

    /// `execWarmCache`.
    pub(crate) async fn exec_warm_cache(
        self: &Arc<Self>,
        subject: &str,
        l: &Arc<Live>,
        auto: bool,
        timeout: Option<Duration>,
    ) -> Result<Session> {
        let Some(n) = self.machine() else {
            return Err(cerr(ErrorCode::Unavailable, "the machine is closing"));
        };
        if n.is_paused() {
            return Err(reason(ErrorCode::Unavailable, "machine_paused", "this machine is paused by its owner", &[]));
        }
        if self.agent_paused_until("antigravity").0 {
            return Err(reason(
                ErrorCode::FailedPrecondition,
                "agent_paused",
                "antigravity is paused on this machine",
                &[],
            ));
        }
        let wc = Arc::new(WarmupCapture::default());
        let (done_tx, done_rx) = tokio::sync::watch::channel(false);
        let (ps, prev_ctx, agent_model, model, id) = {
            let mut st = l.mu.lock().unwrap();
            if !st.row.meta_loaded {
                st.row.meta = self.load_session_meta(&l.id);
                st.row.meta_loaded = true;
            }
            let s = st.row.status;
            if s != IDLE && s != CRASHED {
                return Err(reason(
                    ErrorCode::FailedPrecondition,
                    "turn_in_progress",
                    format!("session {} has a turn in progress ({})", l.id, crate::expand::phase_of(s)),
                    &[],
                ));
            }
            if st.warming {
                return Err(reason(
                    ErrorCode::FailedPrecondition,
                    "warmup_in_progress",
                    "a prompt cache warmup is already running",
                    &[],
                ));
            }
            if st.rollback.is_some() {
                return Err(reason(
                    ErrorCode::FailedPrecondition,
                    "turn_in_progress",
                    format!("session {} is being rolled back", l.id),
                    &[],
                ));
            }
            if st.row.provider_ref.is_empty() {
                return Err(cerr(
                    ErrorCode::FailedPrecondition,
                    format!("session {} has no provider conversation to warm yet", l.id),
                ));
            }
            let mut ps = st.sess.clone();
            if ps.as_ref().is_some_and(|p| p.done().is_done()) {
                ps = None;
                st.sess = None;
                st.row.pgid = 0;
            }
            st.warming = true;
            st.warm_flag.store(true, std::sync::atomic::Ordering::SeqCst);
            st.warm_done = Some(done_rx);
            n.m4_1.warm_turns.lock().unwrap().insert(l.id.clone(), wc.clone());
            let prev =
                st.row.meta.prev_context_tokens.max(st.row.progress.usage.as_option().map_or(0, |u| u.context_tokens));
            (ps, prev, st.row.agent_model.clone(), st.row.model.clone(), l.id.clone())
        };
        // Its end, however it ends: the session takes turns again.
        struct Done<'a> {
            n: &'a crate::Machine,
            l: &'a Arc<Live>,
            wc: &'a Arc<WarmupCapture>,
            tx: tokio::sync::watch::Sender<bool>,
        }
        impl Drop for Done<'_> {
            fn drop(&mut self) {
                {
                    let mut m = self.n.m4_1.warm_turns.lock().unwrap();
                    if m.get(&self.l.id).is_some_and(|w| Arc::ptr_eq(w, self.wc)) {
                        m.remove(&self.l.id);
                    }
                }
                let mut st = self.l.mu.lock().unwrap();
                st.warming = false;
                st.warm_flag.store(false, std::sync::atomic::Ordering::SeqCst);
                st.warm_done = None;
                drop(st);
                let _ = self.tx.send(true);
            }
        }
        let guard = Done { n: &n, l, wc: &wc, tx: done_tx };

        let started = match ps {
            Some(ps) => ps
                .send(aide_provider::Input { text: CACHE_WARMUP_PROMPT.into(), ..Default::default() })
                .await
                .map(|_| ps),
            None => self.start_warmup_process(&n, l).await,
        };
        match started {
            Err(e) => {
                wc.set_err(&e.to_string());
                wc.finish();
            }
            Ok(ps) => {
                let timed_out = async {
                    match timeout {
                        Some(d) => tokio::time::sleep(d).await,
                        None => std::future::pending().await,
                    }
                };
                let given_up = async {
                    tokio::select! {
                        _ = timed_out => "context deadline exceeded",
                        _ = crate::call::caller_gone() => "context canceled",
                    }
                };
                tokio::select! {
                    _ = wc.done.cancelled() => {}
                    why = given_up => {
                        // Let go of the process before the session takes
                        // turns again, so the warm-up's late output cannot
                        // leak into the next one.
                        let detach = {
                            let mut st = l.mu.lock().unwrap();
                            let mine = st.sess.as_ref().is_some_and(|s| Arc::ptr_eq(s, &ps));
                            if mine {
                                st.sess = None;
                                st.row.pgid = 0;
                            }
                            mine
                        };
                        let _ = ps.interrupt().await;
                        if detach {
                            let _ = ps.close().await;
                        }
                        wc.set_err_if_empty(why);
                        wc.finish();
                    }
                }
            }
        }

        let now = SystemTime::now();
        let (u, wc_err) = wc.snapshot();
        let eff_model = or(&agent_model, &model).to_string();
        let mut cost = u.cost_usd;
        let mut cost_est = false;
        if cost == 0.0 && (u.input_tokens > 0 || u.output_tokens > 0) {
            let cached = u.cache_read_tokens + u.cache_write_tokens;
            let uncached = u.input_tokens.saturating_sub(cached);
            if let Some(est) = aide_agy::agyapp::estimate_reference_cost(
                &eff_model,
                uncached,
                u.cache_read_tokens,
                u.cache_write_tokens,
                u.output_tokens,
            ) {
                cost = est;
                cost_est = true;
            }
        }
        let pu = aide_proto::aide::session::v1::Usage {
            input_tokens: u.input_tokens,
            output_tokens: u.output_tokens,
            cache_read_tokens: u.cache_read_tokens,
            cache_write_tokens: u.cache_write_tokens,
            thinking_tokens: u.thinking_tokens,
            cost_usd: cost,
            cost_estimated: cost_est,
            context_tokens: u.context_tokens,
            ttft_ms: u.ttft_ms,
            streaming_ms: u.streaming_ms,
            ..Default::default()
        };
        let mut hit = wc_err.is_empty() && u.cache_read_tokens > 0;
        if wc_err.is_empty() && prev_ctx >= MIN_CACHE_CONTEXT_TOKENS && u.cache_read_tokens > 0 {
            hit = u.cache_read_tokens as f64 >= prev_ctx as f64 * 0.5;
        }
        let row = {
            let mut st = l.mu.lock().unwrap();
            let m = &mut st.row.meta;
            if wc_err.is_empty() {
                m.warmup_count += 1;
                m.warmup_input_tokens += u.input_tokens;
                m.warmup_output_tokens += u.output_tokens;
                m.last_cache_at = GoTime(Some(now));
                if u.context_tokens > 0 {
                    m.prev_context_tokens = u.context_tokens;
                }
                if auto {
                    m.auto_warmups_this_turn += 1;
                }
                if prev_ctx >= MIN_CACHE_CONTEXT_TOKENS && !hit {
                    m.cold_miss_tripped = true;
                }
            } else if auto {
                m.cold_miss_tripped = true;
            }
            st.idle_since = now;
            self.save_session_meta(&id, &st.row.meta);
            snapshot_row(&mut st.row)
        };
        if auto {
            // Asked for by nobody: the agent at work between turns (工单 #243).
            let off = aide_provider::Usage {
                input_tokens: u.input_tokens,
                output_tokens: u.output_tokens,
                cost_usd: cost,
                ..Default::default()
            };
            self.note_off_turn(&id, now, &off);
        }
        drop(guard);
        let ev =
            CacheWarmupEvent { auto, usage: MessageField::some(pu), hit, error: wc_err.clone(), ..Default::default() };
        self.emit(l, event(Kind::CacheWarmup(Box::new(ev))));
        let _ = self.sync(WriteOp::default()).await;
        if !auto {
            self.audit_log(AuditRecord {
                kind: "session.cache_warmup".into(),
                subject: subject.into(),
                session: id.clone(),
                decision: "allow".into(),
                detail: format!(
                    "hit={hit} in={} cache_read={} err={}",
                    u.input_tokens,
                    u.cache_read_tokens,
                    aide_base::goquote::quote(&wc_err)
                ),
                ..Default::default()
            });
        }
        self.changed(&id);
        Ok(self.to_proto(&row))
    }

    /// `startWarmupProcess`: the session's agent started again, resumed,
    /// with the warm-up's prompt.
    async fn start_warmup_process(
        self: &Arc<Self>,
        n: &Arc<crate::Machine>,
        l: &Arc<Live>,
    ) -> std::result::Result<Arc<dyn aide_provider::Session>, aide_provider::Error> {
        let Some(prov) = n.cfg.providers.get("antigravity").cloned() else {
            return Err(aide_provider::Error::new("antigravity provider unavailable"));
        };
        let (
            project_id,
            mut work_dir,
            provider_ref,
            model,
            effort,
            mode,
            title,
            account,
            auto_allow,
            auto_title,
            speed,
            by,
        ) = {
            let st = l.mu.lock().unwrap();
            let r = &st.row;
            (
                r.project_id.clone(),
                r.worktree.clone(),
                r.provider_ref.clone(),
                r.model.clone(),
                r.effort.clone(),
                r.mode.clone(),
                r.title.clone(),
                r.account.clone(),
                r.meta.acp_auto_allow.clone(),
                r.meta.title_by.is_empty(),
                r.speed,
                r.created_by.clone(),
            )
        };
        let Some(proj) = self.st.project(&project_id).ok().flatten() else {
            return Err(aide_provider::Error::new(format!(
                "project {} no longer exists",
                aide_base::goquote::quote(&project_id)
            )));
        };
        if work_dir.is_empty() {
            if proj.in_place() {
                work_dir = proj.path.clone();
            } else {
                if !self.ws_exists(&l.id) {
                    self.ws()
                        .restore(&crate::workspace::Ctx::none(), &proj.path, &l.id)
                        .await
                        .map_err(|e| aide_provider::Error::new(e.to_string()))?;
                }
                work_dir = self.ws_path(&l.id);
            }
        }
        let tmp = aide_base::paths::join(&[&self.data_dir, "sessions", &l.id, "tmp"]);
        let _ = std::fs::create_dir_all(&tmp);
        let files = self.attachments_dir(&l.id);
        let _ = std::fs::create_dir_all(&files);
        let mut env = aide_proc::shellenv::env(&tmp);
        env.extend(aide_base::brandenv::both("SESSION", &l.id));
        let pre = aide_base::brandenv::PREFIX;
        if let Ok(base) = self.st.session_ports(&l.id) {
            env.push(format!("{pre}PORT_BASE={base}"));
            env.push(format!("{pre}PORT_COUNT={}", crate::store::PORT_BLOCK));
        }
        env.push(format!("{pre}WORKTREE={work_dir}"));
        // Held while the agent starts with it (工单 #191).
        let acct = self.account_env("antigravity", &account)?;
        env.extend(acct.env.iter().cloned());
        let warm_flag = l.mu.lock().unwrap().warm_flag.clone();
        let mut spec = aide_provider::StartSpec {
            model_scope: format!("{project_id}/{}", l.id),
            work_dir,
            temp_dir: tmp,
            prompt: CACHE_WARMUP_PROMPT.into(),
            read_dirs: vec![files],
            model,
            effort,
            speed,
            mode,
            resume_ref: provider_ref,
            acp_auto_allow: auto_allow,
            title,
            auto_title,
            env,
            gate: Some(crate::gate::gate(l.id.clone(), by.clone(), warm_flag, Some(n.audit.clone()))),
            instructions: crate::workspacereq::workspace_prompt(&proj.path),
            project: proj.id.clone(),
            ..Default::default()
        };
        spec.mcp_servers.extend(n.mcp_servers(&l.id));
        spec.requester = n.known_clients().get(&by).map(|c| c.label.clone()).unwrap_or_default();
        let started = prov.start(spec).await?;
        drop(acct);
        let ps = started.session.clone();
        let pg_start = aide_provider::proc_start(ps.pgid());
        {
            let mut st = l.mu.lock().unwrap();
            st.sess = Some(ps.clone());
            st.row.pgid = ps.pgid() as i64;
            st.row.pgid_start = pg_start;
            st.proc_started = Some(SystemTime::now());
            st.idle_since = SystemTime::now();
        }
        crate::sessions::go(self.clone().pump(l.clone(), ps.clone(), started.events));
        Ok(ps)
    }
}
