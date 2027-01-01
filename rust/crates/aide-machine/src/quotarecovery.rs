//! What the machine does when an agent's quota runs out (工单 #265, #293, #297): each usage window's burn rate and forecast, the
//! owner's recovery policy per agent, a session's resume once the quota
//! resets (kept across a restart), a hand-off to another agent, a switch
//! to another account, and the log of those switches.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use aide_proto::aide::machine::v1::{
    AccountSwitchRecord, ChangeAgentAccountRequest, ClaudeUsage, GetQuotaRecoveryPolicyRequest,
    GetQuotaRecoveryPolicyResponse, ListAccountSwitchLogRequest, ListAccountSwitchLogResponse, QuotaRecoveryPolicy,
    SetQuotaRecoveryPolicyRequest, SetQuotaRecoveryPolicyResponse, TriggerQuotaRecoveryRequest,
    TriggerQuotaRecoveryResponse, change_agent_account_request::Change,
};
use aide_proto::aide::session::v1::{FailureKind, HandoffSessionRequest, SessionStatus};
use base64::Engine as _;
use buffa::{Message as _, MessageField};
use connectrpc::ErrorCode;
use tokio::task::AbortHandle;

use crate::audit::AuditRecord;
use crate::rooms::time_of;
use crate::sessions::{Principal, reason};
use crate::{Machine, Result, cerr};

const K_QUOTA_POLICY_PREFIX: &str = "quota_policy/";
const K_ACCOUNT_SWITCH_LOG: &str = "account_switch_log";
const K_QUOTA_RESUMES: &str = "quota_resumes";
const MAX_SWITCH_LOG_ITEMS: usize = 200;
const IDLE: SessionStatus = SessionStatus::SESSION_STATUS_IDLE;
const CRASHED: SessionStatus = SessionStatus::SESSION_STATUS_CRASHED;
const RESUME_SEND_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug)]
pub(crate) struct UsageSample {
    at: SystemTime,
    utilization: f64,
    resets_at: Option<SystemTime>,
}

/// `quotaRecoveryState`.
#[derive(Default)]
pub(crate) struct Qr {
    /// "agent|account|key|label" → samples.
    samples: HashMap<String, Vec<UsageSample>>,
    resumes: HashMap<String, AbortHandle>,
    pub(crate) resume_at: HashMap<String, SystemTime>,
    pub(crate) resume_count: HashMap<String, u32>,
    pub(crate) resume_turn: HashMap<String, u32>,
    /// The wall clock, and how long a resume's timer waits at most before
    /// it looks again (tests).
    pub(crate) now: Option<Arc<dyn Fn() -> SystemTime + Send + Sync>>,
    pub(crate) look: Option<Duration>,
}

impl Qr {
    fn clock(&self) -> SystemTime {
        self.now.as_ref().map_or_else(SystemTime::now, |f| f())
    }
}

fn abs_diff(a: SystemTime, b: SystemTime) -> Duration {
    a.duration_since(b).or_else(|_| b.duration_since(a)).unwrap_or_default()
}

fn hours(d: Duration) -> f64 {
    d.as_secs_f64() / 3600.0
}

/// `forecastWindow`: a window's burn rate (points an hour), when it is
/// used up at that rate, whether before its reset, and its pace.
pub(crate) fn forecast_window(
    key: &str,
    util: f64,
    resets_at: Option<SystemTime>,
    samples: &[UsageSample],
    now: SystemTime,
) -> (f64, Option<SystemTime>, bool, &'static str) {
    if util >= 100.0 {
        return (0.0, Some(now), true, "exhausted");
    }
    let mut rate = 0.0;
    if samples.len() >= 2 {
        let (first, last) = (samples[0], samples[samples.len() - 1]);
        let dt = last.at.duration_since(first.at).map(hours).unwrap_or(-1.0);
        let du = last.utilization - first.utilization;
        if dt >= 1.0 / 60.0 && du > 0.0 {
            rate = du / dt;
        }
    }
    if rate <= 0.0
        && util > 0.0
        && let Some(r) = resets_at.filter(|r| *r > now)
    {
        let win = inferred_window_duration(key);
        if !win.is_zero()
            && let Some(start) = r.checked_sub(win)
            && let Ok(elapsed) = now.duration_since(start)
            && !elapsed.is_zero()
            && elapsed.as_secs_f64() / win.as_secs_f64() >= 0.10
        {
            rate = util / hours(elapsed);
        }
    }
    let (mut eta, mut before) = (None, false);
    if rate > 0.0 {
        let left = (100.0 - util) / rate;
        if (0.0..24.0 * 365.0).contains(&left) {
            let t = now + Duration::from_secs_f64(left * 3600.0);
            eta = Some(t);
            before = resets_at.is_some_and(|r| t < r);
        }
    }
    let pace = if util >= 85.0 || before {
        "tight"
    } else if util <= 0.0 && rate <= 0.0 {
        "idle"
    } else if rate <= 0.0 {
        "early"
    } else {
        "ok"
    };
    ((rate * 100.0).round() / 100.0, eta, before, pace)
}

fn inferred_window_duration(key: &str) -> Duration {
    let l = key.to_lowercase();
    let h = |n: u64| Duration::from_secs(n * 3600);
    if l.contains("five_hour") || l.contains("5h") {
        h(5)
    } else if l.contains("seven_day") || l.contains("7d") || l.contains("week") {
        h(7 * 24)
    } else if l.contains("day") || l.contains("24h") {
        h(24)
    } else {
        Duration::ZERO
    }
}

/// `DefaultQuotaRecoveryPolicy`: every path off (multi-account auto-switch
/// strictly so, 工单 #265).
pub(crate) fn default_policy(agent: &str) -> QuotaRecoveryPolicy {
    QuotaRecoveryPolicy { agent: agent.into(), ..Default::default() }
}

fn rfc3339(t: SystemTime) -> String {
    jiff::Timestamp::try_from(t).map(|ts| ts.strftime("%Y-%m-%dT%H:%M:%SZ").to_string()).unwrap_or_default()
}

impl Machine {
    /// `observeAndAnnotateUsage`: the usage's samples recorded, each window
    /// given its burn rate, forecast and pace (工单 #265).
    pub(crate) fn observe_and_annotate_usage(
        &self,
        agent: &str,
        account: &str,
        u: &ClaudeUsage,
        now: SystemTime,
    ) -> ClaudeUsage {
        let mut cp = u.clone();
        if cp.windows.is_empty() {
            return cp;
        }
        let mut qr = self.m4_1.qr.lock().unwrap();
        for w in &mut cp.windows {
            let key = format!("{agent}|{account}|{}|{}", w.key, w.label);
            let resets_at = w.resets_at.is_set().then(|| time_of(&w.resets_at));
            let mut list = qr.samples.remove(&key).unwrap_or_default();
            if let Some(last) = list.last() {
                let moved = matches!((resets_at, last.resets_at), (Some(a), Some(b)) if abs_diff(a, b) > Duration::from_secs(300));
                if moved || w.utilization + 5.0 < last.utilization {
                    list.clear();
                }
            }
            let add = match list.last() {
                None => true,
                Some(l) => {
                    now.duration_since(l.at).unwrap_or_default() >= Duration::from_secs(30)
                        || (w.utilization - l.utilization).abs() >= 0.5
                }
            };
            if add {
                list.push(UsageSample { at: now, utilization: w.utilization, resets_at });
            }
            let cutoff = now - Duration::from_secs(2 * 3600);
            list.retain(|s| s.at >= cutoff);
            if list.len() > 120 {
                list.drain(..list.len() - 120);
            }
            let (rate, eta, before, pace) = forecast_window(&w.key, w.utilization, resets_at, &list, now);
            qr.samples.insert(key, list);
            w.burn_rate_per_hour = rate;
            w.estimated_exhaustion_at =
                eta.map(|t| MessageField::some(crate::checks::timestamp(t))).unwrap_or_default();
            w.exhausts_before_reset = before;
            w.pace_status = pace.into();
        }
        cp
    }

    /// `quotaRecoveryPolicy`: agent's policy as kept, the default when none
    /// is.
    pub(crate) fn quota_recovery_policy(&self, agent: &str) -> QuotaRecoveryPolicy {
        let agent = agent.trim();
        if agent.is_empty() {
            return default_policy("");
        }
        let b = self.st.get(&format!("{K_QUOTA_POLICY_PREFIX}{agent}")).ok().flatten().unwrap_or_default();
        if b.is_empty() {
            return default_policy(agent);
        }
        match QuotaRecoveryPolicy::decode_from_slice(&b) {
            Ok(mut p) => {
                p.agent = agent.into();
                p
            }
            Err(_) => default_policy(agent),
        }
    }

    /// `GetQuotaRecoveryPolicy`: one agent's policy, or every built-in
    /// agent's.
    pub(crate) fn get_quota_recovery_policy(
        &self,
        req: &GetQuotaRecoveryPolicyRequest,
    ) -> GetQuotaRecoveryPolicyResponse {
        let a = req.agent.trim();
        let policies = if !a.is_empty() {
            vec![self.quota_recovery_policy(a)]
        } else {
            crate::machine::agent_names().iter().map(|a| self.quota_recovery_policy(a)).collect()
        };
        GetQuotaRecoveryPolicyResponse { policies, ..Default::default() }
    }

    /// `SetQuotaRecoveryPolicy`: an agent's policy kept; multi-account
    /// auto-switch only with its risk acknowledged.
    pub(crate) fn set_quota_recovery_policy(
        self: &Arc<Self>,
        req: &SetQuotaRecoveryPolicyRequest,
    ) -> Result<SetQuotaRecoveryPolicyResponse> {
        let Some(p) = req.policy.as_option().filter(|p| !p.agent.trim().is_empty()) else {
            return Err(cerr(ErrorCode::InvalidArgument, "policy.agent is required"));
        };
        let mut cp = p.clone();
        cp.agent = cp.agent.trim().to_string();
        if cp.auto_switch_account && !cp.auto_switch_risk_acknowledged {
            return Err(reason(
                ErrorCode::FailedPrecondition,
                "auto_switch_risk_ack_required",
                "enabling multi-account auto-switch requires explicit acknowledgement of provider terms-of-service risk",
                &[("agent", &cp.agent)],
            ));
        }
        let prev = self.quota_recovery_policy(&cp.agent);
        if cp.auto_switch_account {
            if !prev.auto_switch_account || !cp.auto_switch_enabled_at.is_set() {
                cp.auto_switch_enabled_at = MessageField::some(crate::checks::timestamp(SystemTime::now()));
            }
        } else {
            cp.auto_switch_enabled_at = MessageField::none();
        }
        self.st.set(&format!("{K_QUOTA_POLICY_PREFIX}{}", cp.agent), &cp.encode_to_vec())?;
        self.audit_log(AuditRecord {
            kind: "quota.policy".into(),
            subject: "owner".into(),
            session: cp.agent.clone(),
            decision: "allow".into(),
            detail: format!(
                "auto_resume={} auto_handoff={} auto_switch={}",
                cp.auto_resume_on_reset, cp.auto_handoff_fallback, cp.auto_switch_account
            ),
            ..Default::default()
        });
        self.kick_status();
        if cp.auto_resume_on_reset && !prev.auto_resume_on_reset {
            self.resume_waiting_on_quota(&cp.agent);
        }
        Ok(SetQuotaRecoveryPolicyResponse { policy: MessageField::some(cp), ..Default::default() })
    }

    /// `resumeWaitingOnQuota`: agent's sessions the quota stopped before
    /// auto-resume was on are resumed as they would have been (工单 #293):
    /// idle or crashed, their last turn failed on quota, none scheduled.
    fn resume_waiting_on_quota(self: &Arc<Self>, agent: &str) {
        for l in self.sessions.all_live().into_iter().filter(|l| l.side_of.is_empty()) {
            let (waiting, retry, turn) = {
                let st = l.mu.lock().unwrap();
                let f = st.row.progress.last_failure.as_option();
                let s = st.row.status;
                (
                    st.row.agent == agent
                        && f.is_some_and(|f| f.kind == FailureKind::FAILURE_KIND_QUOTA)
                        && (s == IDLE || s == CRASHED),
                    f.map_or(0, |f| f.retry_after_seconds),
                    st.row.progress.turn_count,
                )
            };
            if !waiting || self.m4_1.qr.lock().unwrap().resume_at.contains_key(&l.id) {
                continue;
            }
            let at = self.next_quota_reset_time(agent, retry);
            self.schedule_quota_resume(&l.id, at, turn, Some(Principal::owner()));
        }
    }

    fn load_account_switch_log(&self) -> Vec<AccountSwitchRecord> {
        let Some(raw) = self.st.get(K_ACCOUNT_SWITCH_LOG).ok().flatten().filter(|b| !b.is_empty()) else {
            return Vec::new();
        };
        let Ok(encoded) = serde_json::from_slice::<Vec<Option<String>>>(&raw) else { return Vec::new() };
        encoded
            .into_iter()
            .filter_map(|s| base64::engine::general_purpose::STANDARD.decode(s.unwrap_or_default()).ok())
            .filter_map(|b| AccountSwitchRecord::decode_from_slice(&b).ok())
            .collect()
    }

    /// `appendAccountSwitchLog`: a switch recorded, newest first, and
    /// audited.
    pub(crate) fn append_account_switch_log(&self, mut rec: AccountSwitchRecord) -> AccountSwitchRecord {
        if rec.record_id.is_empty() {
            rec.record_id = crate::rooms::new_id("sw_");
        }
        if !rec.at.is_set() {
            rec.at = MessageField::some(crate::checks::timestamp(SystemTime::now()));
        }
        {
            let _qr = self.m4_1.qr.lock().unwrap();
            let mut list = self.load_account_switch_log();
            list.insert(0, rec.clone());
            list.truncate(MAX_SWITCH_LOG_ITEMS);
            let encoded: Vec<String> =
                list.iter().map(|r| base64::engine::general_purpose::STANDARD.encode(r.encode_to_vec())).collect();
            if let Ok(raw) = serde_json::to_vec(&encoded) {
                let _ = self.st.set(K_ACCOUNT_SWITCH_LOG, &raw);
            }
        }
        self.audit_log(AuditRecord {
            kind: "quota.account_switch".into(),
            subject: "machine".into(),
            session: rec.session_id.clone(),
            decision: format!("ok={}", rec.ok),
            detail: format!("agent={} {} -> {} ({})", rec.agent, rec.from_account, rec.to_account, rec.reason),
            ..Default::default()
        });
        rec
    }

    /// `ListAccountSwitchLog`.
    pub(crate) fn list_account_switch_log(&self, req: &ListAccountSwitchLogRequest) -> ListAccountSwitchLogResponse {
        let all = {
            let _qr = self.m4_1.qr.lock().unwrap();
            self.load_account_switch_log()
        };
        let agent = req.agent.trim();
        let limit = if req.limit == 0 || req.limit as usize > MAX_SWITCH_LOG_ITEMS { 50 } else { req.limit as usize };
        let records = all.into_iter().filter(|r| agent.is_empty() || r.agent == agent).take(limit).collect();
        ListAccountSwitchLogResponse { records, ..Default::default() }
    }

    /// `TriggerQuotaRecovery`: one of the three paths for a session: wait
    /// for the reset and resume, hand off to a fallback agent, or switch
    /// to another account of the same agent; with no mode, the first the
    /// owner's policy turns on.
    pub(crate) async fn trigger_quota_recovery(
        self: &Arc<Self>,
        p: &Principal,
        req: &TriggerQuotaRecoveryRequest,
    ) -> Result<TriggerQuotaRecoveryResponse> {
        let sid = req.session_id.trim().to_string();
        if sid.is_empty() {
            return Err(cerr(ErrorCode::InvalidArgument, "session_id is required"));
        }
        let (l, row) = self.sessions.find(p, &sid, false)?;
        let pol = self.quota_recovery_policy(&row.agent);
        let mut mode = req.mode.trim().to_lowercase();
        if mode.is_empty() {
            mode = if pol.auto_switch_account && pol.auto_switch_risk_acknowledged {
                "switch_account"
            } else if pol.auto_handoff_fallback && !pol.fallback_agents.is_empty() {
                "handoff"
            } else if pol.auto_resume_on_reset {
                "wait_reset"
            } else {
                return Ok(TriggerQuotaRecoveryResponse {
                    outcome: "no_action".into(),
                    detail: format!("no automatic quota recovery path is enabled for {}", row.agent),
                    ..Default::default()
                });
            }
            .into();
        }
        let last = row.progress.last_failure.as_option();
        match mode.as_str() {
            "wait_reset" => {
                let at = self.next_quota_reset_time(&row.agent, last.map_or(0, |f| f.retry_after_seconds));
                self.schedule_quota_resume(&sid, at, row.progress.turn_count, Some(p.clone()));
                Ok(TriggerQuotaRecoveryResponse {
                    outcome: "scheduled_resume".into(),
                    detail: format!("scheduled auto-resume at {}", rfc3339(at)),
                    session: MessageField::some(self.sessions.to_proto(&row)),
                    resume_at: MessageField::some(crate::checks::timestamp(at)),
                    ..Default::default()
                })
            }
            "handoff" => {
                let mut target = req.fallback_agent.trim().to_string();
                if target.is_empty() {
                    target = pol
                        .fallback_agents
                        .iter()
                        .map(|c| c.trim())
                        .find(|c| !c.is_empty() && *c != row.agent && self.provider(c).is_some())
                        .unwrap_or_default()
                        .to_string();
                }
                if target.is_empty() {
                    return Err(cerr(
                        ErrorCode::FailedPrecondition,
                        format!("no available fallback agent configured for {}", row.agent),
                    ));
                }
                let hreq = HandoffSessionRequest {
                    session_id: sid.clone(),
                    target_agent: target.clone(),
                    user_note: format!("因 {} 额度耗尽，自动移交 {target} 接续完成剩余工作。", row.agent),
                    ..Default::default()
                };
                let hres = self.sessions.handoff(p, &hreq).await?;
                Ok(TriggerQuotaRecoveryResponse {
                    outcome: "handed_off".into(),
                    detail: format!("handed off from {} to {target}", row.agent),
                    session: hres.target_session,
                    ..Default::default()
                })
            }
            "switch_account" => self.switch_account_on_quota(p, &sid, l, row, &pol, req).await,
            _ => Err(cerr(
                ErrorCode::InvalidArgument,
                format!(
                    "unknown quota recovery mode {} (want wait_reset, handoff, or switch_account)",
                    aide_base::goquote::quote(&mode)
                ),
            )),
        }
    }

    async fn switch_account_on_quota(
        self: &Arc<Self>,
        p: &Principal,
        sid: &str,
        l: Option<Arc<crate::sessions::Live>>,
        row: crate::store::SessionRow,
        pol: &QuotaRecoveryPolicy,
        req: &TriggerQuotaRecoveryRequest,
    ) -> Result<TriggerQuotaRecoveryResponse> {
        if !pol.auto_switch_account || !pol.auto_switch_risk_acknowledged {
            return Err(reason(
                ErrorCode::FailedPrecondition,
                "auto_switch_disabled",
                format!(
                    "multi-account auto-switch is disabled by default for {}; enable it in Settings with risk acknowledgement first",
                    row.agent
                ),
                &[("agent", &row.agent)],
            ));
        }
        // A turn under way is not cut off (工单 #297 #23).
        let busy = |s: SessionStatus| -> Result<()> {
            if s != IDLE && s != CRASHED {
                return Err(reason(
                    ErrorCode::FailedPrecondition,
                    "turn_in_progress",
                    format!(
                        "session {sid} has a turn in progress ({}); interrupt it first, then switch its account",
                        crate::expand::phase_of(s.into())
                    ),
                    &[("session", sid)],
                ));
            }
            Ok(())
        };
        if let Some(l) = &l {
            let s = l.mu.lock().unwrap().row.status;
            busy(s.as_known().unwrap_or(IDLE))?;
        }
        let from = row.account.clone();
        let mut to = req.target_account.trim().to_string();
        if to.is_empty() {
            to = self.pick_next_account(&row.agent, &from);
        }
        let rec = |to: &str, ok: bool, error: String| AccountSwitchRecord {
            agent: row.agent.clone(),
            session_id: sid.into(),
            from_account: from.clone(),
            to_account: to.into(),
            reason: "quota_exhausted".into(),
            ok,
            error,
            ..Default::default()
        };
        if to == from && to.is_empty() && self.list_account_ids(&row.agent).len() <= 1 {
            self.append_account_switch_log(rec("", false, "no alternate account available".into()));
            return Err(cerr(
                ErrorCode::FailedPrecondition,
                format!("no alternate account configured for {}", row.agent),
            ));
        }
        let sel = ChangeAgentAccountRequest {
            agent: row.agent.clone(),
            change: Some(Change::Select(to.clone())),
            ..Default::default()
        };
        if let Err(e) = self.change_agent_account(&sel).await {
            self.append_account_switch_log(rec(&to, false, e.to_string()));
            return Err(e);
        }
        if let Some(l) = &l {
            let ps = {
                let mut st = l.mu.lock().unwrap();
                busy(st.row.status.as_known().unwrap_or(IDLE))?; // a turn started meanwhile
                let ps = st.sess.take();
                st.row.pgid = 0;
                st.row.pgid_start = 0;
                st.row.account = to.clone();
                st.row.provider_ref.clear(); // the new account starts afresh, told why
                st.row.error.clear();
                st.row.progress.last_failure = MessageField::none();
                if st.row.status == CRASHED {
                    self.sessions.set_status_locked(&mut st, IDLE);
                }
                ps
            };
            if let Some(ps) = ps {
                let _ = ps.close().await;
            }
            self.sessions.store_row(l, false);
        }
        let r = self.append_account_switch_log(rec(&to, true, String::new()));
        let q = aide_base::goquote::quote;
        match self
            .sessions
            .send(p, sid, "[Aide] 原账号额度耗尽，已按设置自动切换账号续跑，请继续完成刚才中断的工作。", &[])
            .await
        {
            Err(e) => Ok(TriggerQuotaRecoveryResponse {
                outcome: "switched_account".into(),
                detail: format!("switched {} account {} -> {} (resume pending: {e})", row.agent, q(&from), q(&to)),
                session: MessageField::some(self.sessions.to_proto(&row)),
                switch_record: MessageField::some(r),
                ..Default::default()
            }),
            Ok(s) => Ok(TriggerQuotaRecoveryResponse {
                outcome: "switched_account".into(),
                detail: format!("switched {} account {} -> {} and resumed session", row.agent, q(&from), q(&to)),
                session: MessageField::some(s),
                switch_record: MessageField::some(r),
                ..Default::default()
            }),
        }
    }

    /// `nextQuotaResetTime`: when agent's quota is back: its own word, else
    /// when every window used up has reset, else the first window's reset,
    /// else in 15 minutes.
    pub(crate) fn next_quota_reset_time(&self, agent: &str, retry_after: u32) -> SystemTime {
        let now = SystemTime::now();
        if retry_after > 0 {
            return now + Duration::from_secs(retry_after as u64 + 5);
        }
        let (mut earliest, mut exhausted): (Option<SystemTime>, Option<SystemTime>) = (None, None);
        if let Some(u) = self.usage_of(agent) {
            for w in &u.windows {
                if !w.resets_at.is_set() {
                    continue;
                }
                let r = time_of(&w.resets_at);
                if r <= now {
                    continue;
                }
                let t = r + Duration::from_secs(5);
                if earliest.is_none_or(|e| t < e) {
                    earliest = Some(t);
                }
                if w.utilization >= 100.0 && exhausted.is_none_or(|x| t > x) {
                    exhausted = Some(t);
                }
            }
        }
        exhausted.or(earliest).unwrap_or(now + Duration::from_secs(15 * 60))
    }

    /// `scheduleQuotaResume`: session id, whose turn turn the quota ended,
    /// resumed at at unless anything happens to it before; kept, and it
    /// outlives a restart (工单 #297 #4).
    pub(crate) fn schedule_quota_resume(self: &Arc<Self>, id: &str, at: SystemTime, turn: u32, p: Option<Principal>) {
        {
            let mut qr = self.m4_1.qr.lock().unwrap();
            if let Some(prev) = qr.resumes.remove(id) {
                prev.abort();
            }
            qr.resume_at.insert(id.into(), at);
            qr.resume_turn.insert(id.into(), turn);
            self.arm_quota_resume_locked(&mut qr, id, p);
            self.save_quota_resumes_locked(&qr);
        }
        self.sessions.changed(id); // its quota_resume_at (工单 #293)
    }

    /// `armQuotaResumeLocked`: a look at the resume when it is due, or in a
    /// minute at most: a timer stands still while the computer sleeps, and
    /// the reset comes by the wall clock.
    fn arm_quota_resume_locked(self: &Arc<Self>, qr: &mut Qr, id: &str, p: Option<Principal>) {
        let Some(at) = qr.resume_at.get(id).copied() else { return };
        let Ok(rt) = tokio::runtime::Handle::try_current() else { return };
        let left = at.duration_since(qr.clock()).unwrap_or_default().max(Duration::from_millis(10));
        let delay = left.min(qr.look.unwrap_or(Duration::from_secs(60)));
        let (n, id2) = (self.clone(), id.to_string());
        let t = rt.spawn(async move {
            tokio::time::sleep(delay).await;
            n.quota_resume_due(&id2, at, p).await;
        });
        qr.resumes.insert(id.into(), t.abort_handle());
    }

    /// `quotaResumeDue`: a resume whose time came, while the session still
    /// waits as the quota left it.
    async fn quota_resume_due(self: &Arc<Self>, id: &str, at: SystemTime, p: Option<Principal>) {
        let (turn, count) = {
            let mut qr = self.m4_1.qr.lock().unwrap();
            if qr.resume_at.get(id) != Some(&at) {
                return; // dropped or moved meanwhile
            }
            if qr.clock() < at {
                qr.resumes.remove(id);
                self.arm_quota_resume_locked(&mut qr, id, p);
                return;
            }
            let turn = qr.resume_turn.remove(id).unwrap_or(0);
            qr.resumes.remove(id);
            qr.resume_at.remove(id);
            let c = qr.resume_count.entry(id.into()).or_insert(0);
            *c += 1;
            let count = *c;
            self.save_quota_resumes_locked(&qr);
            (turn, count)
        };
        self.sessions.changed(id);
        if count > 3 {
            self.warn(
                "quota wait-for-reset: not resumed again after 3 auto-resumes in a row",
                &[("session", id.into())],
            );
            return;
        }
        let owner = p.unwrap_or_else(Principal::owner);
        let Ok((Some(l), _)) = self.sessions.find(&owner, id, false) else { return };
        let (s, now_turn) = {
            let st = l.mu.lock().unwrap();
            (st.row.status, st.row.progress.turn_count)
        };
        if (s != IDLE && s != CRASHED) || now_turn != turn {
            self.info("quota wait-for-reset: the session went on meanwhile, not resumed", &[("session", id.into())]);
            return;
        }
        let sent = tokio::time::timeout(
            RESUME_SEND_TIMEOUT,
            self.sessions.send(&owner, id, "[Aide] 额度已恢复，自动续跑原会话，请继续刚才中断的工作。", &[]),
        )
        .await;
        let err = match sent {
            Ok(Ok(_)) => return,
            Ok(Err(e)) => e.to_string(),
            Err(_) => "context deadline exceeded".to_string(),
        };
        self.warn("quota wait-for-reset auto-resume failed", &[("session", id.into()), ("err", err)]);
    }

    /// `dropQuotaResume`: what waits to resume a session dropped (all: its
    /// count of auto-resumes in a row too).
    pub(crate) fn drop_quota_resume(&self, id: &str, all: bool) {
        if self.unschedule_quota_resume(id, all) {
            self.sessions.changed(id);
        }
    }

    fn unschedule_quota_resume(&self, id: &str, all: bool) -> bool {
        let mut qr = self.m4_1.qr.lock().unwrap();
        let waits = qr.resume_at.contains_key(id);
        let counted = qr.resume_count.contains_key(id);
        if !waits && !(all && counted) {
            return false;
        }
        if let Some(t) = qr.resumes.remove(id) {
            t.abort();
        }
        qr.resume_at.remove(id);
        qr.resume_turn.remove(id);
        if all {
            qr.resume_count.remove(id);
        }
        self.save_quota_resumes_locked(&qr);
        waits
    }

    /// `saveQuotaResumesLocked`: the resumes waiting, and the counts, kept.
    fn save_quota_resumes_locked(&self, qr: &Qr) {
        let mut kept = serde_json::Map::new();
        for (id, c) in &qr.resume_count {
            kept.insert(id.clone(), serde_json::json!({ "count": c }));
        }
        for (id, at) in &qr.resume_at {
            let mut o = serde_json::Map::new();
            o.insert("at".into(), crate::go_time_json(*at).into());
            if let Some(t) = qr.resume_turn.get(id).filter(|t| **t != 0) {
                o.insert("turn".into(), (*t).into());
            }
            if let Some(c) = qr.resume_count.get(id).filter(|c| **c != 0) {
                o.insert("count".into(), (*c).into());
            }
            kept.insert(id.clone(), o.into());
        }
        let b = serde_json::to_vec(&kept).unwrap_or_default();
        if let Err(e) = self.st.set(K_QUOTA_RESUMES, &b) {
            self.warn("keeping the quota resumes", &[("err", crate::go_text(&e))]);
        }
    }

    /// `loadQuotaResumes`: the resumes kept wait again (at once those past
    /// due, as after the machine was off).
    pub(crate) fn load_quota_resumes(self: &Arc<Self>) {
        let kept: HashMap<String, serde_json::Value> = self
            .st
            .get(K_QUOTA_RESUMES)
            .ok()
            .flatten()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let mut qr = self.m4_1.qr.lock().unwrap();
        for (id, r) in kept {
            let count = r.get("count").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
            if count > 0 {
                qr.resume_count.insert(id.clone(), count);
            }
            let at = r.get("at").and_then(|v| v.as_str()).and_then(crate::parse_go_time);
            if let Some(at) = at.filter(|t| *t > SystemTime::UNIX_EPOCH) {
                let turn = r.get("turn").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                qr.resume_at.insert(id.clone(), at);
                qr.resume_turn.insert(id.clone(), turn);
                self.arm_quota_resume_locked(&mut qr, &id, None);
            }
        }
    }

    /// `stopQuotaResumes`: the resumes' timers stopped (the machine closes);
    /// they stay kept.
    pub(crate) fn stop_quota_resumes(&self) {
        let mut qr = self.m4_1.qr.lock().unwrap();
        for (_, t) in qr.resumes.drain() {
            t.abort();
        }
    }

    fn list_account_ids(&self, agent: &str) -> Vec<String> {
        let acc = self.acc();
        let mut ids = vec![String::new()];
        if let Some(aa) = acc.accounts.get(agent) {
            for a in &aa.list {
                if !a.id.is_empty() && !ids.contains(&a.id) {
                    ids.push(a.id.clone());
                }
            }
        }
        ids
    }

    fn pick_next_account(&self, agent: &str, current: &str) -> String {
        let ids = self.list_account_ids(agent);
        if ids.len() <= 1 {
            return current.into();
        }
        match ids.iter().position(|i| i == current) {
            None => ids[0].clone(),
            Some(i) => ids[(i + 1) % ids.len()].clone(),
        }
    }

    /// `onQuotaFailure`: a turn that ran out of quota, recovered by the
    /// owner's policy, in the background.
    pub(crate) fn on_quota_failure(self: &Arc<Self>, id: &str, agent: &str) {
        let pol = self.quota_recovery_policy(agent);
        if !pol.auto_resume_on_reset
            && !pol.auto_handoff_fallback
            && !(pol.auto_switch_account && pol.auto_switch_risk_acknowledged)
        {
            return;
        }
        let (n, id, agent) = (self.clone(), id.to_string(), agent.to_string());
        crate::sessions::go(async move {
            let req = TriggerQuotaRecoveryRequest { session_id: id.clone(), ..Default::default() };
            let r = tokio::time::timeout(Duration::from_secs(30), n.trigger_quota_recovery(&Principal::owner(), &req))
                .await;
            let err = match r {
                Ok(Ok(_)) => return,
                Ok(Err(e)) => e.to_string(),
                Err(_) => "context deadline exceeded".into(),
            };
            n.warn("automatic quota recovery failed", &[("session", id), ("agent", agent), ("err", err)]);
        });
    }
}
