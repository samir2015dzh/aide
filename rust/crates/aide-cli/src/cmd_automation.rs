//! automation (automation.go, 工单 #189, docs/automations.md): a prompt a
//! machine starts as a new session of the owner's on a schedule. They are
//! the owner's, so these commands go through the Aide app on this computer,
//! logged in as the owner (its local API, as `auth login --from-app` does),
//! not through this agent's grant: whoever can open that socket already
//! acts as the owner.

use std::collections::HashMap;
use std::time::SystemTime;

use aide_proto::aide::local::v1::{
    AutomationEntry, AutomationZone, DeleteAutomationRequest, ListAutomationRunsRequest, ListAutomationsRequest,
    ListAutomationsResponse, ListMachinesRequest, ListProjectsRequest, RunAutomationRequest, SaveAutomationRequest,
};
use aide_proto::aide::machine::v1::automation_run::Outcome;
use aide_proto::aide::machine::v1::automation_schedule::Kind;
use aide_proto::aide::machine::v1::{Automation, AutomationRun, AutomationSchedule};
use aide_proto::aide::session::v1::FailureKind;
use buffa::{EnumValue, Enumeration, MessageField};
use buffa_types::google::protobuf::Timestamp;
use connectrpc::{ConnectError, ErrorCode};
use jiff::tz::TimeZone;

use crate::app::App;
use crate::cmd_session::{first_non_empty, read_prompt};
use crate::errors::{EXIT_UNAVAILABLE, EXIT_USAGE, Failure, Result};
use crate::flags::{Parsed, go_quote};
use crate::gotime::{of_ts, ts_json};
use crate::json::Json;
use crate::owner_app::{self, AppClient};
use crate::views::{enum_name, session_view};
use crate::{obj, zone};

/// ownerApp is the Aide app's local API here, logged in as the owner.
fn owner_app() -> Result<AppClient> {
    owner_app::client().ok_or_else(|| {
        Failure::exit(
            EXIT_UNAVAILABLE,
            "unavailable",
            "automations are the owner's, and the Aide app on this computer is not running",
        )
        .hint("run this on a computer where the Aide app is logged in as the owner, or set $AIDE_APP_SOCKET to its local API")
    })
}

/// machineZone is a machine's local time zone, which its automations'
/// schedules are in: its name as the machine gave it, and where its times
/// are read here (by the name where this computer knows the zone, else by
/// the offset the machine has now); none when not known.
#[derive(Clone, Default)]
struct MachineZone {
    name: String,
    loc: Option<Loc>,
}

#[derive(Clone)]
enum Loc {
    Known(TimeZone),
    /// time.FixedZone's: seconds east of UTC.
    Fixed(i32),
}

impl MachineZone {
    fn of(z: &AutomationZone) -> MachineZone {
        let name = z.time_zone.clone();
        // Only an IANA name ("Asia/Shanghai"): an abbreviation is ambiguous.
        let known = if name.contains('/') { zone::zone(&name) } else { None };
        MachineZone { name, loc: Some(known.map(Loc::Known).unwrap_or(Loc::Fixed(z.utc_offset_seconds))) }
    }

    /// The zone's name, or that it is not known.
    fn text(&self) -> &str {
        if self.loc.is_none() { "time zone not known" } else { &self.name }
    }

    /// t to the minute on the machine's clock.
    fn minute(&self, t: SystemTime, unknown: TimeZone) -> (String, String) {
        const MINUTE: &str = "%Y-%m-%d %H:%M";
        let (loc, name) = match &self.loc {
            Some(Loc::Known(z)) => (z.clone(), None),
            Some(Loc::Fixed(s)) => {
                let off = jiff::tz::Offset::from_seconds(*s).unwrap_or(jiff::tz::Offset::UTC);
                (TimeZone::fixed(off), Some(&self.name).filter(|n| !n.is_empty()))
            }
            None => (unknown, None),
        };
        let name = match name {
            Some(n) => n.clone(),
            // A zone without a name of letters is said by its offset.
            None if matches!(self.loc, Some(Loc::Fixed(_))) => zone::strf(t, &loc, "%z"),
            None => zone::strf(t, &loc, "%Z"),
        };
        (zone::strf(t, &loc, MINUTE), name)
    }
}

/// scheduleWords is a schedule in words, on the machine's clock.
fn schedule_words(s: Option<&AutomationSchedule>) -> String {
    let d = AutomationSchedule::default();
    let s = s.unwrap_or(&d);
    let at = format!("{:02}:{:02}", s.hour, s.minute);
    match s.kind.as_known() {
        Some(Kind::KIND_HOURLY) => format!("hourly at :{:02}", s.minute),
        Some(Kind::KIND_DAILY) => format!("daily at {at}"),
        Some(Kind::KIND_WEEKDAYS) => format!("weekdays at {at}"),
        Some(Kind::KIND_WEEKLY) => {
            let day = DAYS.get(s.weekday as usize).map(|d| d.to_string());
            format!("{}s at {at}", day.unwrap_or_else(|| format!("%!Weekday({})", s.weekday)))
        }
        _ => "-".into(),
    }
}

const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];

fn run_outcome(r: &AutomationRun) -> String {
    enum_name(&r.outcome, "OUTCOME_")
}

fn automation_view(e: &AutomationEntry, zone: &MachineZone) -> Json {
    let au = automation(e);
    let s = au.schedule.as_option().cloned().unwrap_or_default();
    let last_run = au.last_run.as_option().map(|r| {
        obj! {
            "at" => ts_json(r.at.as_option()), "outcome" => run_outcome(r), "session_id" => &r.session_id,
            "error" => &r.error, "manual" => r.manual,
        }
    });
    obj! {
        "automation_id" => &au.automation_id, "machine" => &e.machine_name, "machine_id" => &e.machine_id,
        "name" => &au.name, "project" => &au.project_id, "agent" => &au.agent, "model" => &au.model,
        "effort" => &au.effort, "mode" => &au.mode, "prompt" => &au.prompt,
        "schedule" => obj! {
            "kind" => enum_name(&s.kind, "KIND_"), "hour" => s.hour, "minute" => s.minute, "weekday" => s.weekday,
            "text" => schedule_words(Some(&s)),
        },
        "time_zone" => &zone.name, "enabled" => au.enabled, "created_at" => ts_json(au.created_at.as_option()),
        "updated_at" => ts_json(au.updated_at.as_option()), "last_run" => last_run,
        "last_session_id" => &au.last_session_id, "next_run_at" => ts_json(au.next_run_at.as_option()),
    }
}

fn automation(e: &AutomationEntry) -> Automation {
    e.automation.as_option().cloned().unwrap_or_default()
}

type Zones = HashMap<String, MachineZone>;

/// automationList lists them (on one machine when machine names one).
async fn all(c: &AppClient, machine: &str) -> Result<(ListAutomationsResponse, Zones)> {
    let req = ListAutomationsRequest { machine_id: machine.into(), ..Default::default() };
    let res = c.list_automations(req).await?.into_owned();
    let zones = res.zones.iter().map(|z| (z.machine_id.clone(), MachineZone::of(z))).collect();
    Ok((res, zones))
}

/// findAutomation is the automation named by its id, or by its name when
/// only one has it.
async fn find(c: &AppClient, named: &str) -> Result<(AutomationEntry, MachineZone)> {
    let (res, zones) = all(c, "").await?;
    let zone = |e: &AutomationEntry| zones.get(&e.machine_id).cloned().unwrap_or_default();
    let mut found = Vec::new();
    for e in &res.automations {
        let au = automation(e);
        if au.automation_id == named {
            return Ok((e.clone(), zone(e)));
        }
        if au.name == named {
            found.push(e);
        }
    }
    match found[..] {
        [e] => Ok((e.clone(), zone(e))),
        [] => {
            let mut hint = "see `aide automation list`".to_string();
            if !res.unreachable.is_empty() {
                hint = format!("it may be on a machine that can't be reached now; {hint}");
            }
            Err(Failure::exit(EXIT_USAGE, "not_found", format!("no automation {}", go_quote(named))).hint(hint))
        }
        _ => Err(Failure::exit(
            EXIT_USAGE,
            "usage",
            format!("{} automations are named {}", found.len(), go_quote(named)),
        )
        .hint("name it by its id")),
    }
}

pub(crate) async fn list(a: &mut App, p: &Parsed) -> Result<()> {
    let c = owner_app()?;
    let (res, zones) = all(&c, &p.str("machine")).await?;
    let none = MachineZone::default();
    let zone = |e: &AutomationEntry| zones.get(&e.machine_id).unwrap_or(&none);
    if !a.text() {
        let views = res.automations.iter().map(|e| automation_view(e, zone(e))).collect();
        let unreachable = res
            .unreachable
            .iter()
            .map(|u| obj! {"machine_id" => &u.machine_id, "machine" => &u.machine_name, "error" => &u.error})
            .collect();
        return a.report(
            None,
            vec![("automations".into(), Json::Arr(views)), ("unreachable".into(), Json::Arr(unreachable))],
        );
    }
    if res.automations.is_empty() {
        a.say("No automations. Make one with `aide automation create`.");
    } else {
        let mut rows = "AUTOMATION\tNAME\tWHERE\tAGENT\tSCHEDULE\tON\tLAST RUN\tNEXT RUN\n".to_string();
        for e in &res.automations {
            let (au, z) = (automation(e), zone(e));
            rows += &format!(
                "{}\t{}\t{}/{}\t{}\t{} ({})\t{}\t{}\t{}\n",
                au.automation_id,
                au.name,
                e.machine_name,
                au.project_id,
                au.agent,
                schedule_words(au.schedule.as_option()),
                z.text(),
                if au.enabled { "on" } else { "off" },
                last_run_text(au.last_run.as_option(), z),
                when_text(au.next_run_at.as_option(), z),
            );
        }
        a.table(&rows);
    }
    for u in &res.unreachable {
        a.note(format!("{} can't be reached: {}", first_non_empty(&[&u.machine_name, &u.machine_id]), u.error));
    }
    Ok(())
}

/// whenText is t on the machine's clock, as its schedule is, its zone said;
/// in UTC when the machine's zone is not known.
fn when_text(t: Option<&Timestamp>, z: &MachineZone) -> String {
    let Some(t) = t else { return "-".into() };
    let (minute, name) = z.minute(of_ts(t), TimeZone::UTC);
    format!("{minute} {name}")
}

fn last_run_text(r: Option<&AutomationRun>, z: &MachineZone) -> String {
    let Some(r) = r else { return "-".into() };
    let epoch = Timestamp::default();
    let mut s = format!("{} {}", when_text(Some(r.at.as_option().unwrap_or(&epoch)), z), run_outcome(r));
    if !r.session_id.is_empty() && r.outcome.as_known() == Some(Outcome::OUTCOME_STARTED) {
        s += &format!(" {}", r.session_id);
    }
    s
}

/// strconv.ParseUint(s, 10, 32).
fn number(s: &str) -> Option<u32> {
    if s.bytes().all(|b| b.is_ascii_digit()) { s.parse().ok() } else { None }
}

/// parseAt reads --at: "HH:MM", or for an hourly schedule the minute ("15"
/// or ":15").
fn parse_at(s: &str, hourly: bool) -> std::result::Result<(u32, u32), String> {
    let s = s.trim();
    let said = format!("--at {}", go_quote(s));
    let (h, m) = s.split_once(':').unwrap_or(("", s));
    if hourly && !h.is_empty() {
        return Err(format!("{said}: an hourly schedule takes the minute alone (:15)"));
    }
    if !hourly && h.is_empty() {
        return Err(format!("{said}: give the time as HH:MM (09:00)"));
    }
    let minute = number(m).filter(|m| *m <= 59).ok_or_else(|| format!("{said}: the minute is 00 to 59"))?;
    if h.is_empty() {
        return Ok((0, minute));
    }
    let hour = number(h).filter(|h| *h <= 23).ok_or_else(|| format!("{said}: the hour is 00 to 23"))?;
    Ok((hour, minute))
}

/// parseDay reads --day: a weekday's name (mon, monday, 周一) or 0 (Sunday)
/// to 6.
fn parse_day(s: &str) -> std::result::Result<u32, String> {
    const ZH: [&str; 7] = ["周日", "周一", "周二", "周三", "周四", "周五", "周六"];
    let s = s.trim().to_lowercase();
    let day = (0..7).find(|&d| {
        let name = DAYS[d].to_lowercase();
        s == name || s == name[..3] || s == d.to_string() || s == ZH[d]
    });
    day.map(|d| d as u32).ok_or_else(|| format!("--day {}: a weekday, mon to sun (or 0 for Sunday to 6)", go_quote(&s)))
}

/// create (named none) and update.
pub(crate) async fn save(a: &mut App, p: &Parsed) -> Result<()> {
    let create = p.args.is_empty();
    let c = owner_app()?;
    let usage = |msg: String| Failure::fail(EXIT_USAGE, msg);
    let (mut au, mut target, mut zone) = if create {
        (Automation { agent: p.str("agent"), ..Default::default() }, String::new(), MachineZone::default())
    } else {
        let (e, z) = find(&c, &p.args[0]).await?;
        (automation(&e), e.machine_id, z)
    };
    if p.changed("name") || create {
        au.name = p.str("name");
    }
    if p.changed("prompt") || p.changed("prompt-file") || create {
        au.prompt = read_prompt("prompt", p.str("prompt"), &p.str("prompt-file"), 0).await?;
    }
    for (flag, v) in
        [("agent", &mut au.agent), ("model", &mut au.model), ("effort", &mut au.effort), ("mode", &mut au.mode)]
    {
        if p.changed(flag) {
            *v = p.str(flag);
        }
    }
    if p.changed("project") || p.changed("machine") || create {
        let (m, project) = place_of(&c, &p.str("project"), &p.str("machine")).await?;
        if !target.is_empty() && m != target {
            return Err(usage("an automation stays on its machine: delete it and create it on the other one".into()));
        }
        (target, au.project_id) = (m, project);
    }
    let s = au.schedule.as_option().cloned().unwrap_or_default();
    au.schedule = MessageField::some(schedule(s, p, create).map_err(usage)?);
    let req =
        SaveAutomationRequest { machine_id: target.clone(), automation: MessageField::some(au), ..Default::default() };
    let saved = c.save_automation(req).await.map_err(failed)?.into_owned().automation;
    let id = saved.as_option().map(|au| au.automation_id.clone()).unwrap_or_default();
    let mut e =
        AutomationEntry { machine_id: target.clone(), machine_name: target, automation: saved, ..Default::default() };
    if let Ok(got) = find(&c, &id).await {
        (e, zone) = got;
    }
    print_automation(a, &e, &zone, create)
}

/// The schedule s with what the flags change of it.
fn schedule(mut s: AutomationSchedule, p: &Parsed, create: bool) -> std::result::Result<AutomationSchedule, String> {
    if p.changed("schedule") || create {
        let was_weekly = s.kind.as_known() == Some(Kind::KIND_WEEKLY);
        let named = p.str("schedule");
        let kind = Kind::from_proto_name(&format!("KIND_{}", named.to_uppercase()))
            .filter(|k| *k != Kind::KIND_UNSPECIFIED)
            .ok_or_else(|| format!("--schedule {}: hourly, daily, weekdays or weekly", go_quote(&named)))?;
        s = AutomationSchedule {
            kind: EnumValue::from(kind),
            hour: if kind == Kind::KIND_HOURLY { 0 } else { s.hour },
            minute: s.minute,
            weekday: s.weekday,
            ..Default::default()
        };
        if create && !p.changed("at") {
            return Err("give the time with --at (HH:MM; :MM for hourly)".into());
        }
        if kind == Kind::KIND_WEEKLY && !was_weekly && !p.changed("day") {
            return Err("a weekly schedule needs --day".into());
        }
    }
    let kind = s.kind.as_known();
    if p.changed("at") {
        (s.hour, s.minute) = parse_at(&p.str("at"), kind == Some(Kind::KIND_HOURLY))?;
    }
    if kind != Some(Kind::KIND_WEEKLY) {
        if p.changed("day") {
            return Err("--day goes with --schedule weekly".into());
        }
        s.weekday = 0;
    } else if p.changed("day") {
        s.weekday = parse_day(&p.str("day"))?;
    }
    Ok(s)
}

/// placeOf is the machine and project --project (and --machine) name.
async fn place_of(c: &AppClient, project: &str, machine_flag: &str) -> Result<(String, String)> {
    let usage = |msg: String| Failure::fail(EXIT_USAGE, msg);
    if project.is_empty() {
        return Err(usage("give --project (machine/project)".into()));
    }
    let (m, id) = match project.split_once('/') {
        None => (machine_flag, project),
        Some(_) if !machine_flag.is_empty() => {
            return Err(usage("give the machine in --project or with --machine, not both".into()));
        }
        Some(place) => place,
    };
    let res = c.list_projects(ListProjectsRequest { machine_id: m.into(), ..Default::default() }).await?.into_owned();
    let machines = c.list_machines(ListMachinesRequest::default()).await?.into_owned().machines;
    let named = |id: &str| machines.iter().any(|x| x.machine_id == id && x.machine_name == m);
    let found: Vec<&str> = res
        .projects
        .iter()
        .filter(|pr| pr.project_id == id && (m.is_empty() || pr.machine_id == m || named(&pr.machine_id)))
        .map(|pr| pr.machine_id.as_str())
        .collect();
    match found[..] {
        [machine] => Ok((machine.into(), id.into())),
        [] => Err(Failure::exit(EXIT_USAGE, "not_found", format!("no project {}", go_quote(project)))
            .hint("see `aide project list`")),
        _ => Err(usage(format!("more than one machine has project {}: give it as machine/{id}", go_quote(id)))),
    }
}

/// automationFailed is a refusal of the machine's, in its words, with the
/// exit code and kind its code means (a session that could not start
/// because the agent is unavailable is not a usage error).
fn failed(e: ConnectError) -> Failure {
    let unknown = e.code == ErrorCode::Unknown;
    let f = Failure::from(e);
    if unknown {
        return f;
    }
    let msg = f.connect_message.clone().unwrap_or_default();
    Failure::exit(f.exit_code(), &f.kind(), msg)
}

fn print_automation(a: &mut App, e: &AutomationEntry, zone: &MachineZone, created: bool) -> Result<()> {
    if !a.text() {
        return a.report(None, vec![("automation".into(), automation_view(e, zone))]);
    }
    let au = automation(e);
    let on =
        if au.enabled { format!("on, next run {}", when_text(au.next_run_at.as_option(), zone)) } else { "off".into() };
    a.say(format!(
        "automation {} {} in {}/{} with {}: {} ({}), {on}",
        au.automation_id,
        go_quote(&au.name),
        e.machine_name,
        au.project_id,
        au.agent,
        schedule_words(au.schedule.as_option()),
        zone.text(),
    ));
    if created {
        let id = &au.automation_id;
        a.say(format!(
            "Made turned off: try it with `aide automation run {id}`, then turn it on with `aide automation enable {id}`."
        ));
    }
    Ok(())
}

pub(crate) async fn delete(a: &mut App, p: &Parsed) -> Result<()> {
    let c = owner_app()?;
    let (e, zone) = find(&c, &p.args[0]).await?;
    let au = automation(&e);
    let req = DeleteAutomationRequest {
        machine_id: e.machine_id.clone(),
        automation_id: au.automation_id.clone(),
        ..Default::default()
    };
    c.delete_automation(req).await.map_err(failed)?;
    if !a.text() {
        return a.report(None, vec![("deleted".into(), automation_view(&e, &zone))]);
    }
    a.say(format!("Deleted automation {} {}.", au.automation_id, go_quote(&au.name)));
    Ok(())
}

pub(crate) async fn run(a: &mut App, p: &Parsed) -> Result<()> {
    let c = owner_app()?;
    let (mut e, zone) = find(&c, &p.args[0]).await?;
    let req = RunAutomationRequest {
        machine_id: e.machine_id.clone(),
        automation_id: automation(&e).automation_id,
        ..Default::default()
    };
    let res = c.run_automation(req).await.map_err(failed)?.into_owned();
    if res.automation.is_set() {
        e.automation = res.automation;
    }
    let s = res.session.as_option().cloned().unwrap_or_default();
    if !a.text() {
        let view = session_view(&s, &e.machine_name);
        return a.report(None, vec![("automation".into(), automation_view(&e, &zone)), ("session".into(), view)]);
    }
    a.say(format!("session {} in {}/{}: {}", s.session_id, e.machine_name, s.project_id, s.title));
    Ok(())
}

/// runResult is how a run went in a word: an outcome, or for a started one
/// how its turn ended (running while it has not).
fn run_result(r: &AutomationRun) -> String {
    if !matches!(r.outcome.as_known(), Some(Outcome::OUTCOME_STARTED | Outcome::OUTCOME_DEFERRED)) {
        return run_outcome(r);
    }
    if !r.ended_at.is_set() {
        return "running".into();
    }
    match r.failure.as_known() {
        Some(FailureKind::FAILURE_KIND_UNSPECIFIED) => "succeeded",
        Some(FailureKind::FAILURE_KIND_INTERRUPTED) => "interrupted",
        _ => "failed",
    }
    .into()
}

/// A run of an automation's history (runJSON, 工单 #275).
fn run_view(r: &AutomationRun) -> Json {
    let failure = match r.failure.as_known() {
        Some(FailureKind::FAILURE_KIND_UNSPECIFIED) => String::new(),
        _ => enum_name(&r.failure, "FAILURE_KIND_"),
    };
    let mut o = obj! {
        "at" => ts_json(r.at.as_option()), "scheduled_for" => ts_json(r.scheduled_for.as_option()),
        "outcome" => run_result(r), "session_id" => &r.session_id, "session_gone" => r.session_gone,
        "error" => &r.error, "manual" => r.manual,
    };
    if r.missed_count != 0 {
        o.push("missed_count", r.missed_count);
    }
    o.push("ended_at", ts_json(r.ended_at.as_option()));
    o.push("failure", failure);
    o.push("failure_message", &r.failure_message);
    o
}

fn run_line(r: &AutomationRun, zone: &MachineZone) -> String {
    let at = r.at.as_option().map(|t| zone.minute(of_ts(t), zone::local()).0).unwrap_or_else(|| "-".into());
    let mut line = format!("{at}  {:<11}", run_result(r));
    if !r.session_id.is_empty() {
        line += &format!("  {}", r.session_id);
        if r.session_gone {
            line += " (deleted)";
        }
    }
    if r.manual {
        line += "  run now";
    }
    if r.missed_count > 1 {
        line += &format!("  ×{}", r.missed_count);
    }
    match first_non_empty(&[&r.failure_message, &r.error]) {
        "" => line,
        msg => format!("{line}  {msg}"),
    }
}

pub(crate) async fn runs(a: &mut App, p: &Parsed) -> Result<()> {
    let c = owner_app()?;
    let (e, zone) = find(&c, &p.args[0]).await?;
    let req = ListAutomationRunsRequest {
        machine_id: e.machine_id.clone(),
        automation_id: automation(&e).automation_id,
        ..Default::default()
    };
    let runs = c.list_automation_runs(req).await.map_err(failed)?.into_owned().runs;
    if !a.text() {
        let views = runs.iter().map(run_view).collect();
        return a
            .report(None, vec![("automation".into(), automation_view(&e, &zone)), ("runs".into(), Json::Arr(views))]);
    }
    if runs.is_empty() {
        a.say("no runs yet");
    }
    for r in &runs {
        a.say(run_line(r, &zone));
    }
    Ok(())
}

/// enable and disable.
pub(crate) async fn switch(a: &mut App, p: &Parsed, on: bool) -> Result<()> {
    let c = owner_app()?;
    let (mut e, zone) = find(&c, &p.args[0]).await?;
    let au = Automation { enabled: on, ..automation(&e) };
    let req = SaveAutomationRequest {
        machine_id: e.machine_id.clone(),
        automation: MessageField::some(au),
        ..Default::default()
    };
    e.automation = c.save_automation(req).await.map_err(failed)?.into_owned().automation;
    print_automation(a, &e, &zone, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// TestAutomationTimesOnTheMachinesClock: a time is on the machine's
    /// clock, as its schedule, said with its zone; in UTC, said so, when the
    /// machine's is not known.
    #[test]
    fn times_on_the_machines_clock() {
        let t = Timestamp { seconds: 1_796_346_000, ..Default::default() }; // 2026-12-04 01:00 UTC
        let zone = |name: &str, off| {
            MachineZone::of(&AutomationZone { time_zone: name.into(), utc_offset_seconds: off, ..Default::default() })
        };
        let known = zone("Asia/Shanghai", 8 * 3600);
        assert_eq!(when_text(Some(&t), &known), "2026-12-04 09:00 CST");
        assert_eq!(known.text(), "Asia/Shanghai");
        assert_eq!(when_text(Some(&t), &MachineZone::default()), "2026-12-04 01:00 UTC");
        assert_eq!(MachineZone::default().text(), "time zone not known");
        assert_eq!(when_text(Some(&t), &zone("CST", 8 * 3600)), "2026-12-04 09:00 CST", "an abbreviation");
        assert_eq!(when_text(Some(&t), &zone("", 5400)), "2026-12-04 02:30 +0130");
        assert_eq!(when_text(None, &known), "-");
    }

    #[test]
    fn times_and_days() {
        assert_eq!(parse_at("09:05", false), Ok((9, 5)));
        assert_eq!(parse_at(" :15 ", true), Ok((0, 15)));
        assert_eq!(parse_at("15", true), Ok((0, 15)));
        for (s, hourly, why) in [
            ("9:00", true, "an hourly schedule takes the minute alone (:15)"),
            ("900", false, "give the time as HH:MM (09:00)"),
            ("09:", false, "the minute is 00 to 59"),
            ("09:60", false, "the minute is 00 to 59"),
            ("24:00", false, "the hour is 00 to 23"),
            ("+9:00", false, "the hour is 00 to 23"),
        ] {
            assert_eq!(parse_at(s, hourly), Err(format!("--at {s:?}: {why}")));
        }
        for (s, d) in [("mon", 1), ("Friday", 5), ("周日", 0), ("6", 6)] {
            assert_eq!(parse_day(s), Ok(d));
        }
        assert_eq!(parse_day("7"), Err(r#"--day "7": a weekday, mon to sun (or 0 for Sunday to 6)"#.into()));
    }

    /// TestAutomationUpdateWeeklyKeepsItsDay: `automation update --schedule
    /// weekly` of a weekly schedule keeps its day when none is given.
    #[test]
    fn a_schedules_changes() {
        let friday =
            AutomationSchedule { kind: EnumValue::from(Kind::KIND_WEEKLY), hour: 9, weekday: 5, ..Default::default() };
        let changed = |from: &AutomationSchedule, flags: &[&str]| {
            let mut args = vec!["automation".to_string(), "update".into(), "au_1".into()];
            args.extend(flags.iter().map(|f| f.to_string()));
            let root = crate::flags::root("text");
            let found = crate::cobra::resolve(&root, &args);
            schedule(from.clone(), &found.ctx, false).map(|s| schedule_words(Some(&s)))
        };
        let daily = AutomationSchedule { kind: EnumValue::from(Kind::KIND_DAILY), hour: 9, ..Default::default() };
        for (from, flags, want) in [
            (&friday, &["--schedule", "weekly", "--at", "10:00"][..], Ok("Fridays at 10:00")),
            (&friday, &["--day", "mon"], Ok("Mondays at 09:00")),
            (&friday, &["--schedule", "daily"], Ok("daily at 09:00")),
            (&daily, &["--schedule", "weekly"], Err("a weekly schedule needs --day")),
            (&daily, &["--day", "mon"], Err("--day goes with --schedule weekly")),
            (&daily, &["--schedule", "x"], Err(r#"--schedule "x": hourly, daily, weekdays or weekly"#)),
        ] {
            assert_eq!(changed(from, flags), want.map(String::from).map_err(String::from), "{flags:?}");
        }
    }

    #[test]
    fn schedules_in_words() {
        let s = |kind, hour, minute, weekday| AutomationSchedule {
            kind: EnumValue::from(kind),
            hour,
            minute,
            weekday,
            ..Default::default()
        };
        for (s, want) in [
            (s(Kind::KIND_WEEKLY, 9, 0, 5), "Fridays at 09:00"),
            (s(Kind::KIND_HOURLY, 0, 5, 0), "hourly at :05"),
            (s(Kind::KIND_WEEKDAYS, 18, 30, 0), "weekdays at 18:30"),
            (s(Kind::KIND_ONCE, 0, 0, 0), "-"),
        ] {
            assert_eq!(schedule_words(Some(&s)), want);
        }
    }

    /// TestAutomationRunFailedKeepsItsCode: a run whose session could not
    /// start says why with the code the machine gave: an agent unavailable
    /// is not a usage error.
    #[test]
    fn a_refusal_keeps_its_code() {
        for (code, exit, kind) in [
            (ErrorCode::Unavailable, EXIT_UNAVAILABLE, "unreachable"),
            (ErrorCode::FailedPrecondition, EXIT_USAGE, "invalid_state"),
            (ErrorCode::NotFound, EXIT_USAGE, "not_found"),
        ] {
            let f = failed(ConnectError::new(code, "not now"));
            assert_eq!((f.exit_code(), f.kind().as_str(), f.to_string().as_str()), (exit, kind, "not now"));
        }
    }
}
