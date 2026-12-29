//! `automations.go` (工单 #189; docs/automations.md): a prompt the machine
//! starts as a new session of the owner's on a schedule — every hour,
//! every day, every weekday or once a week, at a time of the machine's own
//! local time zone. They are the owner's alone: made, changed and run
//! through the owner-only admin service, and their sessions are the
//! owner's (created by "owner"), titled so the list shows where they came
//! from, and in the audit log as automation runs. A new one is turned off
//! until the owner turns it on; "run now" works either way.
//!
//! The scheduler wakes at each minute. A run due while aided was not
//! running (or the computer slept) is not caught up: it is recorded once
//! as missed, and the next run is planned from now. A run whose session
//! cannot start records why and waits for the next one; a run due while
//! the session of the run before is still at work is skipped, saying so.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use aide_proto::aide::machine::v1::automation_run::Outcome;
use aide_proto::aide::machine::v1::automation_schedule::Kind as SchedKind;
use aide_proto::aide::machine::v1::{
    Automation, AutomationRun, AutomationSchedule, ListAutomationsResponse, RunAutomationResponse,
};
use aide_proto::aide::session::v1::{Session, SessionStatus, StartSessionRequest};
use buffa::{MessageField, ProtoBox};
use buffa_types::google::protobuf::Timestamp as PbTime;
use connectrpc::ErrorCode;
use jiff::tz::TimeZone;
use tokio_util::sync::CancellationToken;

use crate::audit::{AuditRecord, sha};
use crate::automationruns::{AUTOMATION_RUNS_KEPT, automation_runs_key};
use crate::sessions::{Principal, StartOpts};
use crate::{Machine, Result, cerr};

use aide_base::goquote::quote as goq;

/// `kAutomations`: where the automations are kept in the machine's store
/// (a ListAutomationsResponse, for its list).
pub(crate) const K_AUTOMATIONS: &str = "automations";

/// `automationGrace`: how late the scheduler may still start a due run; a
/// run found due later than this was missed.
const AUTOMATION_GRACE: Duration = Duration::from_secs(120);

/// `maxAutomations`: what a machine keeps (and looks through each minute).
const MAX_AUTOMATIONS: usize = 100;

/// `automationTitlePrefix`: starts the title of an automation's sessions.
pub(crate) const AUTOMATION_TITLE_PREFIX: &str = "定时：";

/// A clock a test sets.
pub(crate) type Clock = Arc<dyn Fn() -> SystemTime + Send + Sync>;

/// `automations`: the machine's scheduler state.
#[derive(Default)]
pub(crate) struct Autos {
    /// `mu` with what it guards: one change to the kept list at a time;
    /// `busy`, the automations whose session is being started now.
    pub(crate) mu: Mutex<HashSet<String>>,
    pub(crate) kick: tokio::sync::Notify,
    /// The clock and time zone (tests set them).
    pub(crate) now: Mutex<Option<Clock>>,
    pub(crate) loc: Mutex<Option<TimeZone>>,
    /// The machine's zone as last loaded, by the name it was loaded by.
    local: Mutex<Option<(String, TimeZone)>>,
}

impl Autos {
    /// `clock`.
    pub(crate) fn clock(&self) -> SystemTime {
        match self.now.lock().unwrap().as_ref() {
            Some(f) => f(),
            None => SystemTime::now(),
        }
    }

    /// `zone`: the machine's time zone now. The zone $TZ names, else the
    /// one /etc/localtime links to, is loaded again when that changes, so
    /// the scheduler and the zone the list names agree with the computer's;
    /// the system's where neither names one.
    pub(crate) fn zone(&self) -> TimeZone {
        if let Some(l) = self.loc.lock().unwrap().as_ref() {
            return l.clone();
        }
        let name = local_zone_name();
        let mut local = self.local.lock().unwrap();
        if let Some((n, l)) = local.as_ref()
            && *n == name
        {
            return l.clone();
        }
        let mut loc = TimeZone::try_system().unwrap_or(TimeZone::UTC);
        if !name.is_empty()
            && let Ok(l) = TimeZone::get(&name)
        {
            loc = l;
        }
        *local = Some((name, loc.clone()));
        loc
    }
}

/// `localZoneName`: the IANA name of the zone the computer is in now:
/// $TZ's ("" is UTC), else what /etc/localtime links to; "" when neither
/// names one.
pub(crate) fn local_zone_name() -> String {
    if let Some(tz) = std::env::var_os("TZ") {
        let tz = tz.to_string_lossy().into_owned();
        let tz = tz.strip_prefix(':').unwrap_or(&tz).to_string();
        if !std::path::Path::new(&tz).is_absolute() {
            return if tz.is_empty() { "UTC".into() } else { tz };
        }
        return tz.split_once("zoneinfo/").map(|(_, a)| a.to_string()).unwrap_or_default();
    }
    if let Ok(dest) = std::fs::read_link("/etc/localtime") {
        let dest = dest.to_string_lossy().into_owned();
        if let Some((_, after)) = dest.split_once("zoneinfo/") {
            return after.to_string();
        }
    }
    String::new()
}

/// `zoneName`: loc's IANA name where it has one, else its abbreviation at
/// t; and its offset at t.
pub(crate) fn zone_name(loc: &TimeZone, t: SystemTime) -> (String, i32) {
    let ts = jiff::Timestamp::try_from(t).unwrap_or(jiff::Timestamp::UNIX_EPOCH);
    let info = loc.to_offset_info(ts);
    let offset = info.offset().seconds();
    match loc.iana_name() {
        Some(n) if !n.is_empty() && n != "Local" => (n.to_string(), offset),
        _ => (info.abbreviation().to_string(), offset),
    }
}

fn pb<P: ProtoBox<PbTime>>(t: SystemTime) -> MessageField<PbTime, P> {
    MessageField::some(t.into())
}

fn time_of<P: ProtoBox<PbTime>>(t: &MessageField<PbTime, P>) -> Option<SystemTime> {
    t.as_option().and_then(|t| SystemTime::try_from(t.clone()).ok())
}

fn kind_of<P: ProtoBox<AutomationSchedule>>(s: &MessageField<AutomationSchedule, P>) -> Option<SchedKind> {
    s.as_option().and_then(|s| s.kind.as_known())
}

/// `checkSchedule`.
pub(crate) fn check_schedule<P: ProtoBox<AutomationSchedule>>(s: &MessageField<AutomationSchedule, P>) -> Result<()> {
    let bad = |m: String| Err(cerr(ErrorCode::InvalidArgument, m));
    let Some(s) = s.as_option().filter(|s| s.kind.to_i32() != 0) else {
        return bad("give a schedule: hourly, daily, weekdays, weekly or once".into());
    };
    let Some(kind) = s.kind.as_known() else {
        return bad(format!("unknown schedule kind {}", s.kind.to_i32()));
    };
    if kind == SchedKind::KIND_ONCE {
        // Go's zero time (0001-01-01) is no time either.
        if s.run_at.as_option().is_none_or(|t| t.seconds == -62_135_596_800 && t.nanos == 0) {
            return bad("a one-shot scheduled task needs run_at".into());
        }
        return Ok(());
    }
    if s.minute > 59 {
        return bad(format!("the minute is 0 to 59, not {}", s.minute));
    }
    if s.hour > 23 {
        return bad(format!("the hour is 0 to 23, not {}", s.hour));
    }
    if s.weekday > 6 {
        return bad(format!("the weekday is 0 (Sunday) to 6 (Saturday), not {}", s.weekday));
    }
    if kind == SchedKind::KIND_HOURLY && s.hour != 0 {
        return bad("an hourly schedule has a minute, not an hour".into());
    }
    if kind != SchedKind::KIND_WEEKLY && s.weekday != 0 {
        return bad("only a weekly schedule has a weekday".into());
    }
    Ok(())
}

/// `nextAutomationRun`: the first time after t that s names, on loc's wall
/// clock. Hours are walked as absolute instants, so an hour repeated when
/// clocks go back runs twice and one skipped when they go forward does not
/// run; a daily time is composed on each day, so a time a spring-forward
/// skips runs once that day, as late as the gap is long (02:30 in a
/// skipped hour is 03:30, as RFC 5545 has it), and one a fall-back repeats
/// runs once.
pub(crate) fn next_automation_run(s: &AutomationSchedule, t: SystemTime, loc: &TimeZone) -> Option<SystemTime> {
    let kind = s.kind.as_known()?;
    if kind == SchedKind::KIND_ONCE {
        return time_of(&s.run_at);
    }
    let ts = jiff::Timestamp::try_from(t).ok()?;
    if kind == SchedKind::KIND_HOURLY {
        let mut c = jiff::Timestamp::from_second(ts.as_second().div_euclid(60) * 60 + 60).ok()?;
        // An offset change moves a local minute by at most a few hours.
        for _ in 0..48 * 60 {
            if c.to_zoned(loc.clone()).minute() as u32 == s.minute {
                return Some(c.into());
            }
            c = c.checked_add(jiff::SignedDuration::from_secs(60)).ok()?;
        }
        return None;
    }
    let l = ts.to_zoned(loc.clone());
    let (hour, minute) = (i8::try_from(s.hour).ok()?, i8::try_from(s.minute).ok()?);
    for d in 0..=8 {
        let date = l.date().checked_add(jiff::Span::new().days(d)).ok()?;
        let day = date.weekday().to_sunday_zero_offset() as u32;
        match kind {
            SchedKind::KIND_WEEKDAYS if day == 0 || day == 6 => continue,
            SchedKind::KIND_WEEKLY if day != s.weekday => continue,
            _ => {}
        }
        let at = loc.to_zoned(date.at(hour, minute, 0, 0)).ok()?.timestamp();
        if at > ts {
            return Some(at.into());
        }
    }
    None
}

fn find_automation(list: &[Automation], id: &str) -> Option<usize> {
    list.iter().position(|a| a.automation_id == id)
}

fn no_automation(id: &str) -> crate::Error {
    cerr(ErrorCode::NotFound, format!("no automation {} on this machine", goq(id)))
}

/// `scheduleText`: a schedule in a few words, for the audit log.
pub(crate) fn schedule_text<P: ProtoBox<AutomationSchedule>>(s: &MessageField<AutomationSchedule, P>) -> String {
    let Some(sc) = s.as_option() else { return "none".into() };
    const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
    match sc.kind.as_known() {
        Some(SchedKind::KIND_HOURLY) => format!("hourly@:{:02}", sc.minute),
        Some(SchedKind::KIND_DAILY) => format!("daily@{:02}:{:02}", sc.hour, sc.minute),
        Some(SchedKind::KIND_WEEKDAYS) => format!("weekdays@{:02}:{:02}", sc.hour, sc.minute),
        Some(SchedKind::KIND_WEEKLY) => {
            let day =
                DAYS.get(sc.weekday as usize).map_or_else(|| format!("%!Weekday({})", sc.weekday), |d| d.to_string());
            format!("weekly@{day}/{:02}:{:02}", sc.hour, sc.minute)
        }
        _ => "none".into(),
    }
}

/// RFC 3339 of t on loc's wall clock (Go's `Format(time.RFC3339)` of a
/// time in loc).
fn rfc3339_in(t: SystemTime, loc: &TimeZone) -> String {
    match jiff::Timestamp::try_from(t) {
        Ok(ts) => {
            let z = ts.to_zoned(loc.clone());
            let off = z.offset().seconds();
            let tail = if off == 0 {
                "Z".to_string()
            } else {
                let a = off.abs();
                format!("{}{:02}:{:02}", if off < 0 { '-' } else { '+' }, a / 3600, a % 3600 / 60)
            };
            format!("{}{tail}", z.datetime().strftime("%Y-%m-%dT%H:%M:%S"))
        }
        Err(_) => String::new(),
    }
}

/// `dueRun`: a run the scheduler found due, and the next it planned then.
#[derive(Debug)]
pub(crate) struct DueRun {
    id: String,
    next: Option<SystemTime>,
    once: bool,
    deferred_from: Option<SystemTime>,
    /// When it was due by its schedule.
    due: Option<SystemTime>,
}

const MISSED_ERROR: &str = "it was due while aided was not running here (or the computer slept); it is not caught up";
const SKIPPED_ERROR: &str = "the session of its run before was still at work: one run at a time";

impl Machine {
    /// `loadAutomations`: the kept list.
    pub(crate) fn load_automations(&self) -> Result<Vec<Automation>> {
        let mut l = ListAutomationsResponse::default();
        self.st.get_proto(K_AUTOMATIONS, &mut l)?;
        Ok(l.automations)
    }

    fn keep_automations(&self, list: &[Automation]) -> Result<()> {
        self.st.set_proto(K_AUTOMATIONS, &ListAutomationsResponse { automations: list.to_vec(), ..Default::default() })
    }

    /// `Automations`: the automations, oldest first, with the machine's
    /// time zone, which their schedules are in.
    pub(crate) fn automations(&self) -> Result<ListAutomationsResponse> {
        let list = self.load_automations()?;
        let (name, offset) = zone_name(&self.m3_5.autos.zone(), self.m3_5.autos.clock());
        Ok(ListAutomationsResponse {
            automations: list,
            time_zone: name,
            utc_offset_seconds: offset,
            ..Default::default()
        })
    }

    /// `checkAutomation`: what is wrong with a, if anything.
    async fn check_automation(&self, a: &mut Automation) -> Result<()> {
        let bad = |m: String| Err(cerr(ErrorCode::InvalidArgument, m));
        a.name = a.name.trim().to_string();
        if a.name.is_empty() {
            return bad("give the automation a name".into());
        }
        if a.name.chars().count() > 80 {
            return bad("an automation's name is at most 80 characters".into());
        }
        if a.prompt.trim().is_empty() {
            return bad("the prompt is empty".into());
        }
        if a.prompt.len() > 64 << 10 {
            return bad("the prompt is longer than 64 KiB".into());
        }
        check_schedule(&a.schedule)?;
        if !a.target_session_id.is_empty() {
            let Some(r) = self.st.session(&a.target_session_id)? else {
                return Err(cerr(
                    ErrorCode::NotFound,
                    format!("target session {} does not exist on this machine", goq(&a.target_session_id)),
                ));
            };
            if a.project_id.is_empty() {
                a.project_id = r.project_id.clone();
            }
            if a.agent.is_empty() {
                a.agent = r.agent.clone();
            }
        }
        let Some(prov) = self.provider(&a.agent) else {
            return bad(format!(
                "unknown agent {} (one of: {})",
                goq(&a.agent),
                crate::machine::agent_names().join(", ")
            ));
        };
        let Some(proj) = self.st.project(&a.project_id)? else {
            return Err(cerr(
                ErrorCode::NotFound,
                format!("project {} does not exist on this machine", goq(&a.project_id)),
            ));
        };
        if !proj.allows_agent(&a.agent) {
            return bad(format!(
                "project {} is not set up for agent {} (it is for: {})",
                goq(&a.project_id),
                goq(&a.agent),
                proj.agents.join(", ")
            ));
        }
        // What its sessions' start would refuse whenever it runs, refused
        // now: a model, effort or mode the agent does not offer here, and a
        // macro or session reference that does not hold. Not what may
        // change by then (the agent unavailable or paused now; what an ACP
        // agent tells only once a session of it ran here).
        let info = self.provider_info(&a.agent).await;
        if info.available {
            let req = StartSessionRequest {
                project_id: a.project_id.clone(),
                agent: a.agent.clone(),
                model: a.model.clone(),
                effort: a.effort.clone(),
                mode: a.mode.clone(),
                ..Default::default()
            };
            self.sessions.start_settings(self, &req, &proj, &*prov, info, true)?;
        }
        self.sessions.expand_prompt(&Principal::owner(), &a.prompt)?;
        Ok(())
    }

    /// `SaveAutomation`: adds a (no id: turned off, whatever it says) or
    /// changes the one it names; the machine's own fields (its runs) are
    /// kept.
    pub(crate) async fn save_automation(&self, input: Option<&Automation>) -> Result<Automation> {
        let Some(input) = input else {
            return Err(cerr(ErrorCode::InvalidArgument, "no automation"));
        };
        let mut a = Automation {
            automation_id: input.automation_id.clone(),
            name: input.name.clone(),
            project_id: input.project_id.clone(),
            agent: input.agent.clone(),
            model: input.model.trim().to_string(),
            effort: input.effort.trim().to_string(),
            mode: input.mode.trim().to_string(),
            prompt: input.prompt.clone(),
            schedule: input.schedule.clone(),
            enabled: input.enabled,
            target_session_id: input.target_session_id.trim().to_string(),
            defer_when_offline: input.defer_when_offline,
            saved_agent_id: input.saved_agent_id.trim().to_string(),
            ..Default::default()
        };
        self.check_automation(&mut a).await?;
        let autos = &self.m3_5.autos;
        let _g = autos.mu.lock().unwrap();
        let mut list = self.load_automations()?;
        let now = autos.clock();
        let action;
        let i = if a.automation_id.is_empty() {
            if list.len() >= MAX_AUTOMATIONS {
                return Err(cerr(
                    ErrorCode::ResourceExhausted,
                    format!("this machine keeps at most {MAX_AUTOMATIONS} automations"),
                ));
            }
            action = "create";
            a.automation_id = format!("au_{}", crate::sessions::new_ulid());
            // One-shot scheduled messages may start enabled immediately
            // (#265); recurring automations keep the default-off create
            // rule.
            if kind_of(&a.schedule) != Some(SchedKind::KIND_ONCE) {
                a.enabled = false;
            }
            a.created_at = pb(now);
            list.push(a);
            list.len() - 1
        } else {
            action = "update";
            let Some(i) = find_automation(&list, &a.automation_id) else {
                return Err(no_automation(&a.automation_id));
            };
            let old = &list[i];
            a.created_at = old.created_at.clone();
            a.last_run = old.last_run.clone();
            a.last_session_id = old.last_session_id.clone();
            if a.enabled && old.enabled && a.schedule == old.schedule {
                a.next_run_at = old.next_run_at.clone();
            }
            list[i] = a;
            i
        };
        let zone = autos.zone();
        let a = &mut list[i];
        a.updated_at = pb(now);
        if a.enabled
            && a.next_run_at.as_option().is_none()
            && let Some(sc) = a.schedule.as_option()
            && let Some(nr) = next_automation_run(sc, now, &zone)
        {
            a.next_run_at = pb(nr);
        }
        if !a.enabled {
            a.next_run_at = MessageField::none();
        }
        let a = a.clone();
        self.keep_automations(&list)?;
        self.audit_log(AuditRecord {
            kind: format!("automation.{action}"),
            subject: "owner".into(),
            action: format!("{} {} {}", a.automation_id, a.agent, a.project_id),
            decision: "allow".into(),
            detail: format!(
                "name={} enabled={} schedule={} prompt_sha={}",
                goq(&a.name),
                a.enabled,
                schedule_text(&a.schedule),
                sha(&a.prompt)
            ),
            ..Default::default()
        });
        self.kick_automations();
        Ok(a)
    }

    /// `DeleteAutomation`: removes one; the sessions it started stay.
    pub(crate) fn delete_automation(&self, id: &str) -> Result<()> {
        let _g = self.m3_5.autos.mu.lock().unwrap();
        let mut list = self.load_automations()?;
        let Some(i) = find_automation(&list, id) else {
            return Err(no_automation(id));
        };
        let a = list.remove(i);
        self.keep_automations(&list)?;
        if let Err(e) = self.st.delete(&automation_runs_key(id)) {
            self.warn(
                "dropping a deleted automation's run history",
                &[("automation", id.into()), ("err", crate::go_text(&e))],
            );
        }
        self.audit_log(AuditRecord {
            kind: "automation.delete".into(),
            subject: "owner".into(),
            action: a.automation_id,
            decision: "allow".into(),
            detail: format!("name={}", goq(&a.name)),
            ..Default::default()
        });
        Ok(())
    }

    /// `sessionAtWork`: whether session id still has a turn in progress
    /// (or is yet to start one).
    pub(crate) fn session_at_work(&self, id: &str) -> bool {
        if id.is_empty() {
            return false;
        }
        let Ok(s) = self.sessions.get(&Principal::owner(), id) else { return false };
        s.status == SessionStatus::SESSION_STATUS_QUEUED
            || s.status == SessionStatus::SESSION_STATUS_PREPARING
            || s.status == SessionStatus::SESSION_STATUS_RUNNING
            || s.status == SessionStatus::SESSION_STATUS_WAITING_INPUT
    }

    /// `RunAutomation`: runs one now, turned on or not, and records the
    /// run.
    pub(crate) async fn run_automation(&self, id: &str) -> Result<RunAutomationResponse> {
        let a = {
            let mut busy = self.m3_5.autos.mu.lock().unwrap();
            let list = self.load_automations()?;
            let Some(i) = find_automation(&list, id) else {
                return Err(no_automation(id));
            };
            let a = list[i].clone();
            if busy.contains(id) || self.session_at_work(&a.last_session_id) {
                return Err(cerr(
                    ErrorCode::FailedPrecondition,
                    format!("the session of its last run ({}) is still at work: one run at a time", a.last_session_id),
                ));
            }
            busy.insert(id.to_string());
            a
        };
        struct Done<'a>(&'a Machine, String);
        impl Drop for Done<'_> {
            fn drop(&mut self) {
                self.0.m3_5.autos.mu.lock().unwrap().remove(&self.1);
                // A scheduled run that came due meanwhile is judged now.
                self.0.kick_automations();
            }
        }
        let _done = Done(self, id.to_string());
        let (s, run, err) = self.start_automation(&a, self.m3_5.autos.clock(), true, None).await;
        let saved = self.record_run(id, run);
        if let Some(e) = err {
            // As the start said it: unavailable, refused, …
            return Err(e);
        }
        Ok(RunAutomationResponse {
            automation: saved.map(MessageField::some).unwrap_or_default(),
            session: s.map(MessageField::some).unwrap_or_default(),
            ..Default::default()
        })
    }

    /// `kickAutomations`: the scheduler looks again now.
    pub(crate) fn kick_automations(&self) {
        self.m3_5.autos.kick.notify_one();
    }

    /// `startAutomation`: starts a's session (or sends into
    /// target_session_id) as the owner would, and says how it went, with
    /// the start's error when it failed.
    async fn start_automation(
        &self,
        a: &Automation,
        at: SystemTime,
        manual: bool,
        deferred_from: Option<SystemTime>,
    ) -> (Option<Session>, AutomationRun, Option<crate::Error>) {
        let mut run = AutomationRun { at: pb(at), manual, ..Default::default() };
        let mut prompt = a.prompt.clone();
        if let Some(from) = deferred_from {
            run.scheduled_for = pb(from);
            prompt = format!(
                "[定时任务顺延执行：原定 {}，机器恢复在线后自动补发]\n\n{}",
                rfc3339_in(from, &self.m3_5.autos.zone()),
                a.prompt
            );
        }
        let owner = Principal::owner();
        let r = if !a.target_session_id.is_empty() {
            self.sessions.send(&owner, &a.target_session_id, &prompt, &[]).await
        } else {
            let mut req = StartSessionRequest {
                project_id: a.project_id.clone(),
                agent: a.agent.clone(),
                model: a.model.clone(),
                effort: a.effort.clone(),
                mode: a.mode.clone(),
                prompt,
                title: format!("{AUTOMATION_TITLE_PREFIX}{}", a.name),
                saved_agent_id: a.saved_agent_id.clone(),
                ..Default::default()
            };
            if !manual {
                // A scheduled run starts once, should it be tried again.
                let minute = at.duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs() / 60 * 60);
                req.idempotency_key = format!("automation/{}/{minute}", a.automation_id);
            }
            self.sessions.start_with(&owner, &req, StartOpts::default()).await
        };
        let how = if manual {
            "run now"
        } else if deferred_from.is_some() {
            "deferred"
        } else {
            "scheduled"
        };
        match r {
            Err(e) => {
                run.outcome = Outcome::OUTCOME_FAILED.into();
                run.error = crate::text(&e);
                self.audit_log(AuditRecord {
                    kind: "automation.run".into(),
                    subject: "owner".into(),
                    action: a.automation_id.clone(),
                    decision: "fail".into(),
                    reason: run.error.clone(),
                    detail: format!("{how} name={}", goq(&a.name)),
                    ..Default::default()
                });
                self.warn(
                    "an automation's session did not start",
                    &[("automation", a.automation_id.clone()), ("err", crate::go_text(&e))],
                );
                (None, run, Some(e))
            }
            Ok(s) => {
                run.outcome =
                    if deferred_from.is_some() { Outcome::OUTCOME_DEFERRED } else { Outcome::OUTCOME_STARTED }.into();
                run.session_id = s.session_id.clone();
                self.audit_log(AuditRecord {
                    kind: "automation.run".into(),
                    subject: "owner".into(),
                    session: s.session_id.clone(),
                    action: a.automation_id.clone(),
                    decision: "allow".into(),
                    detail: format!("{how} name={}", goq(&a.name)),
                    ..Default::default()
                });
                (Some(s), run, None)
            }
        }
    }

    /// `recordRun`: keeps run as id's last; the automation as kept then.
    fn record_run(&self, id: &str, run: AutomationRun) -> Option<Automation> {
        let _g = self.m3_5.autos.mu.lock().unwrap();
        let mut list = match self.load_automations() {
            Ok(l) => l,
            Err(e) => {
                self.warn("recording an automation's run", &[("automation", id.into()), ("err", crate::go_text(&e))]);
                return None;
            }
        };
        // Deleted meanwhile: None.
        let i = find_automation(&list, id)?;
        self.add_run_locked(id, &run);
        let started = run.outcome == Outcome::OUTCOME_STARTED || run.outcome == Outcome::OUTCOME_DEFERRED;
        if started {
            list[i].last_session_id = run.session_id.clone();
        }
        list[i].last_run = MessageField::some(run);
        if let Err(e) = self.keep_automations(&list) {
            self.warn("recording an automation's run", &[("automation", id.into()), ("err", crate::go_text(&e))]);
        }
        Some(list[i].clone())
    }

    /// `automationTick`: does what is due at now: records the runs missed,
    /// plans the next ones, skips those whose last session is at work, and
    /// starts the others' sessions. It returns when they have started (or
    /// failed to).
    pub(crate) async fn automation_tick(&self, now: SystemTime) {
        for d in self.due_automations(now) {
            self.start_due(d, now).await;
        }
    }

    /// `dueAutomations`: records the runs missed or skipped at now, plans
    /// the next ones, and marks busy and says those due.
    pub(crate) fn due_automations(&self, now: SystemTime) -> Vec<DueRun> {
        let mut busy = self.m3_5.autos.mu.lock().unwrap();
        let mut list = match self.load_automations() {
            Ok(l) => l,
            Err(e) => {
                self.warn("reading the automations", &[("err", crate::go_text(&e))]);
                return Vec::new();
            }
        };
        let loc = self.m3_5.autos.zone();
        let mut due = Vec::new();
        let mut changed = false;
        for a in &mut list {
            if !a.enabled {
                continue;
            }
            let is_once = kind_of(&a.schedule) == Some(SchedKind::KIND_ONCE);
            let sc = a.schedule.as_option().cloned().unwrap_or_default();
            let plan = |a: &mut Automation| {
                if is_once {
                    a.enabled = false;
                    a.next_run_at = MessageField::none();
                } else {
                    a.next_run_at = next_automation_run(&sc, now, &loc).map(pb).unwrap_or_default();
                }
            };
            let next = time_of(&a.next_run_at);
            match next {
                None => {
                    if let Some(nr) = next_automation_run(&sc, now, &loc) {
                        a.next_run_at = pb(nr);
                    }
                }
                Some(next) if now < next => continue,
                Some(next)
                    if now.duration_since(next).unwrap_or_default() > AUTOMATION_GRACE && !a.defer_when_offline =>
                {
                    let run = AutomationRun {
                        at: a.next_run_at.clone(),
                        scheduled_for: a.next_run_at.clone(),
                        outcome: Outcome::OUTCOME_MISSED.into(),
                        error: MISSED_ERROR.into(),
                        missed_count: missed_runs(&sc, next, now, &loc),
                        ..Default::default()
                    };
                    self.add_run_locked(&a.automation_id, &run);
                    a.last_run = MessageField::some(run);
                    plan(a);
                    self.audit_log(AuditRecord {
                        kind: "automation.run".into(),
                        subject: "owner".into(),
                        action: a.automation_id.clone(),
                        decision: "missed".into(),
                        detail: format!("due={}", rfc3339_in(next, &loc)),
                        ..Default::default()
                    });
                }
                Some(_) if busy.contains(&a.automation_id) => {
                    // A run now is starting its session: this one waits for
                    // it (its end kicks the scheduler), to be skipped for
                    // that session, not recorded with the session before's
                    // and then over by that run.
                    continue;
                }
                Some(_) if a.target_session_id.is_empty() && self.session_at_work(&a.last_session_id) => {
                    let run = AutomationRun {
                        at: pb(now),
                        outcome: Outcome::OUTCOME_SKIPPED.into(),
                        session_id: a.last_session_id.clone(),
                        error: SKIPPED_ERROR.into(),
                        scheduled_for: a.next_run_at.clone(),
                        ..Default::default()
                    };
                    self.add_run_locked(&a.automation_id, &run);
                    a.last_run = MessageField::some(run);
                    plan(a);
                    self.audit_log(AuditRecord {
                        kind: "automation.run".into(),
                        subject: "owner".into(),
                        session: a.last_session_id.clone(),
                        action: a.automation_id.clone(),
                        decision: "skip".into(),
                        reason: SKIPPED_ERROR.into(),
                        ..Default::default()
                    });
                }
                Some(next) => {
                    let deferred_from = (now.duration_since(next).unwrap_or_default() > AUTOMATION_GRACE
                        && a.defer_when_offline)
                        .then_some(next);
                    plan(a);
                    busy.insert(a.automation_id.clone());
                    due.push(DueRun {
                        id: a.automation_id.clone(),
                        next: time_of(&a.next_run_at),
                        once: is_once,
                        deferred_from,
                        due: Some(next),
                    });
                }
            }
            changed = true;
        }
        if changed && let Err(e) = self.keep_automations(&list) {
            self.warn("keeping the automations", &[("err", crate::go_text(&e))]);
        }
        due
    }

    /// `startDue`: starts d's session, as the automation is kept now: not
    /// when it was deleted, turned off or rescheduled since it was found
    /// due.
    pub(crate) async fn start_due(&self, d: DueRun, now: SystemTime) {
        struct Unbusy<'a>(&'a Machine, String);
        impl Drop for Unbusy<'_> {
            fn drop(&mut self) {
                self.0.m3_5.autos.mu.lock().unwrap().remove(&self.1);
            }
        }
        let _unbusy = Unbusy(self, d.id.clone());
        let a = {
            let _g = self.m3_5.autos.mu.lock().unwrap();
            self.load_automations().ok().and_then(|list| {
                find_automation(&list, &d.id)
                    .filter(|&i| (list[i].enabled || d.once) && time_of(&list[i].next_run_at) == d.next)
                    .map(|i| list[i].clone())
            })
        };
        let Some(a) = a else { return };
        let (_, mut run, _) = self.start_automation(&a, now, false, d.deferred_from).await;
        if run.scheduled_for.as_option().is_none()
            && let Some(due) = d.due
        {
            // For its run history (工单 #275).
            run.scheduled_for = pb(due);
        }
        self.record_run(&d.id, run);
    }

    /// `automationLoop`: runs the scheduler until ctx ends: at each minute,
    /// and when an automation changed.
    pub(crate) async fn automation_loop(self: Arc<Self>, ctx: CancellationToken) {
        loop {
            let now = self.m3_5.autos.clock();
            self.automation_tick(now).await;
            let secs = now.duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_secs();
            let next_minute = SystemTime::UNIX_EPOCH + Duration::from_secs(secs / 60 * 60 + 60);
            let wait =
                next_minute.duration_since(self.m3_5.autos.clock()).unwrap_or_default() + Duration::from_millis(50);
            tokio::select! {
                _ = ctx.cancelled() => return,
                _ = tokio::time::sleep(wait.max(Duration::from_secs(1))) => {}
                _ = self.m3_5.autos.kick.notified() => {}
            }
        }
    }
}

/// `missedRuns`: the times a schedule was due from first, one that was
/// missed, up to now: the runs missed together, as the next is planned
/// from now (at most AUTOMATION_RUNS_KEPT).
fn missed_runs(sc: &AutomationSchedule, first: SystemTime, now: SystemTime, loc: &TimeZone) -> u32 {
    let mut c = 1u32;
    let mut t = first;
    while (c as usize) < AUTOMATION_RUNS_KEPT {
        match next_automation_run(sc, t, loc) {
            Some(next) if next > t && next <= now => t = next,
            _ => break,
        }
        c += 1;
    }
    c
}
