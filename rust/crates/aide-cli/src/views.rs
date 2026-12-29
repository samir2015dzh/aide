//! A session, its events and its review as the JSON documents show them
//! (output.go), and its state as internal/sessionstate works it out.

use std::time::{Duration, SystemTime};

use aide_proto::aide::machine::v1::{DSHSession, DSHSessionState};
use aide_proto::aide::session::v1::__buffa::oneof::session_event::Kind;
use aide_proto::aide::session::v1::{
    AttachmentInfo, DiffStat, Failure, FailureKind, OutputCheck, Question, ReceiptDelivery, Session, SessionEvent,
    SessionInsights, SessionStatus, TurnUnfinished, Usage, WorkspaceRequest,
};
use buffa::{EnumValue, Enumeration};

use crate::cmd_projects::workspace_name;
use crate::gotime::{self, of_ts, time_json, ts_json};
use crate::json::Json;
use crate::obj;
use crate::sessionstate;

/// Go's strings.ToLower(strings.TrimPrefix(v.String(), prefix)): a value
/// the proto does not name is its number.
pub(crate) fn enum_name<E: Enumeration>(v: &EnumValue<E>, prefix: &str) -> String {
    match v.as_known() {
        Some(e) => e.proto_name().strip_prefix(prefix).unwrap_or(e.proto_name()).to_lowercase(),
        None => v.to_i32().to_string(),
    }
}

pub(crate) fn status_name(s: &EnumValue<SessionStatus>) -> String {
    if s.is_unknown() { "unknown".into() } else { enum_name(s, "SESSION_STATUS_") }
}

pub(crate) fn failure_name(k: &EnumValue<FailureKind>) -> String {
    match k.as_known() {
        Some(FailureKind::FAILURE_KIND_UNSPECIFIED) => String::new(),
        Some(_) => enum_name(k, "FAILURE_KIND_"),
        None if k.to_i32() == 0 => String::new(),
        None => "unknown".into(),
    }
}

pub(crate) fn is(s: &EnumValue<SessionStatus>, want: SessionStatus) -> bool {
    s.to_i32() == want as i32
}

pub(crate) fn turn_in_progress(s: &EnumValue<SessionStatus>) -> bool {
    use SessionStatus::*;
    [SESSION_STATUS_QUEUED, SESSION_STATUS_PREPARING, SESSION_STATUS_RUNNING, SESSION_STATUS_WAITING_INPUT]
        .into_iter()
        .any(|w| is(s, w))
}

pub(crate) fn diff_stat_view(d: Option<&DiffStat>) -> Json {
    let d = d.cloned().unwrap_or_default();
    obj! {"files_changed" => d.files_changed, "insertions" => d.insertions, "deletions" => d.deletions}
}

fn usage_view(u: Option<&Usage>) -> Json {
    let u = u.cloned().unwrap_or_default();
    let mut v = obj! {"input_tokens" => u.input_tokens, "output_tokens" => u.output_tokens, "cost_usd" => u.cost_usd};
    if u.cost_estimated {
        v.push("cost_estimated", true);
    }
    v
}

pub(crate) fn failure_view(f: Option<&Failure>) -> Json {
    let Some(f) = f else { return Json::Null };
    obj! {
        "kind" => failure_name(&f.kind), "message" => &f.message, "hint" => &f.hint,
        "retryable" => f.retryable, "retry_after_seconds" => f.retry_after_seconds,
    }
}

pub(crate) fn question_view(q: Option<&Question>) -> Json {
    let Some(q) = q else { return Json::Null };
    let items = q
        .items
        .iter()
        .map(|it| {
            let options =
                it.options.iter().map(|o| obj! {"label" => &o.label, "description" => &o.description}).collect();
            obj! {
                "id" => &it.id, "header" => &it.header, "text" => &it.text, "options" => Json::Arr(options),
                "multi_select" => it.multi_select, "allow_other" => it.allow_other, "secret" => it.secret,
            }
        })
        .collect();
    obj! {
        "question_id" => &q.question_id, "turn" => q.turn, "items" => Json::Arr(items),
        "asked_at" => ts_json(q.asked_at.as_option()), "expires_at" => ts_json(q.expires_at.as_option()),
    }
}

pub(crate) fn unfinished_view(u: Option<&TurnUnfinished>) -> Json {
    let Some(u) = u else { return Json::Null };
    let reasons =
        u.reasons.iter().map(|r| obj! {"kind" => enum_name(&r.kind, "KIND_"), "detail" => &r.detail}).collect();
    obj! {"turn" => u.turn, "reasons" => Json::Arr(reasons), "at" => ts_json(u.at.as_option())}
}

fn receipt_view(r: &ReceiptDelivery) -> Json {
    let recipients = r
        .recipients
        .iter()
        .map(|t| {
            let mut v = obj! {"inbox" => &t.inbox, "as" => &t.name, "state" => enum_name(&t.state, "STATE_")};
            if !t.reason.is_empty() {
                v.push("reason", &t.reason);
            }
            v.push("at", ts_json(t.at.as_option()));
            v.push("message_id", &t.message_id);
            if !t.redirected_from.is_empty() {
                v.push("redirected_from", &t.redirected_from);
            }
            v
        })
        .collect();
    obj! {"turn" => r.turn, "kind" => &r.kind, "recipients" => Json::Arr(recipients)}
}

pub(crate) fn output_check_view(c: Option<&OutputCheck>) -> Json {
    let Some(c) = c else { return Json::Null };
    obj! {
        "state" => enum_name(&c.state, "STATE_"), "missing" => &c.missing[..], "turn" => c.turn,
        "checked_at" => ts_json(c.checked_at.as_option()),
    }
}

fn secs(d: Duration) -> i64 {
    d.as_secs() as i64
}

/// sessionView: a session read from its machine just now.
pub(crate) fn session_view(s: &Session, machine: &str) -> Json {
    let now = SystemTime::now(); // that answer is its machine's heartbeat
    view_at(s, machine, sessionstate::Machine::Live, Some(now), now)
}

/// heldView is s as this client last read it, at read_at, from a machine it
/// cannot read now, last heard from at heard: last known, its link checking
/// or lost.
pub(crate) fn held_view(s: &Session, machine: &str, heard: Option<SystemTime>, read_at: Option<SystemTime>) -> Json {
    let heard = heard.max(read_at); // it answered then
    view_at(s, machine, sessionstate::Machine::Unreachable(heard), read_at, SystemTime::now())
}

fn view_at(
    s: &Session,
    machine: &str,
    reach: sessionstate::Machine,
    read_at: Option<SystemTime>,
    now: SystemTime,
) -> Json {
    let p = s.progress.as_option().cloned().unwrap_or_default();
    let last = if turn_in_progress(&s.status) { p.last_message_excerpt.clone() } else { String::new() };
    let mut v = obj! {
        "session_id" => &s.session_id, "title" => &s.title, "project" => format!("{machine}/{}", s.project_id),
        "machine" => machine, "machine_id" => &s.machine_id, "project_id" => &s.project_id,
        "agent" => &s.agent, "agent_session_id" => &s.provider_session_ref, "mode" => &s.mode, "model" => &s.model, "effort" => &s.effort,
        "requested" => obj!{"model" => &s.requested_model, "effort" => &s.requested_effort, "mode" => &s.requested_mode},
        "workspace" => workspace_name(s.workspace.to_i32()), "branch" => &s.branch, "repo" => &s.repo, "repo_branch" => &s.repo_branch,
        "status" => status_name(&s.status), "turns" => p.turn_count, "current_tool" => &p.current_tool, "last_message" => last,
        "result" => &s.result, "question" => question_view(p.pending_question.as_option()),
        "last_failure" => failure_view(p.last_failure.as_option()), "diff_stat" => diff_stat_view(p.diff_stat.as_option()),
        "usage" => usage_view(p.usage.as_option()), "last_event_seq" => p.last_event_seq, "created_by" => &s.created_by,
        "created_at" => ts_json(s.created_at.as_option()), "updated_at" => ts_json(s.updated_at.as_option()),
    };
    let sv = sessionstate::of(s, reach, &sessionstate::LIMITS, now);
    let age = |t: Option<SystemTime>| t.map(|t| secs(now.duration_since(t).unwrap_or_default()));
    let (online, heard) = match reach {
        sessionstate::Machine::Live => (true, Some(now)),
        sessionstate::Machine::Unreachable(heard) => (false, heard),
    };
    v.push("state", sv.state);
    v.push("link", sv.link.name());
    v.push("state_text", sv.text());
    v.push("stale", !sv.live());
    v.push("machine_online", online);
    v.push("read_at", time_json(read_at));
    v.push("heartbeat_at", time_json(heard));
    v.push("heartbeat_age_seconds", age(heard));
    v.push("last_event_at", time_json(sv.last_event_at));
    v.push("last_event_age_seconds", age(sv.last_event_at));
    v.push("stalled_seconds", if sv.link == sessionstate::Link::Stalled { secs(sv.quiet) } else { 0 });
    if !s.expected_outputs.is_empty() {
        v.push("expected_outputs", &s.expected_outputs[..]);
    }
    if let Some(c) = s.output_check.as_option() {
        v.push("output_check", output_check_view(Some(c)));
    }
    if !s.background_tasks.is_empty() {
        v.push("background_tasks", &s.background_tasks[..]);
    }
    if s.expect_pull_request {
        v.push("expect_pull_request", true);
    }
    if let Some(u) = s.unfinished.as_option() {
        v.push("unfinished", unfinished_view(Some(u)));
    }
    if let Some(r) = s.receipt.as_option() {
        v.push("receipt", receipt_view(r));
    }
    v
}

fn attachments_view(files: &[AttachmentInfo]) -> Json {
    Json::Arr(
        files
            .iter()
            .map(|f| {
                obj! {"name" => &f.name, "media_type" => &f.media_type, "size" => f.size, "path" => &f.path, "sha256" => &f.sha256, "image" => f.image}
            })
            .collect(),
    )
}

pub(crate) fn workspace_request_view(r: Option<&WorkspaceRequest>) -> Json {
    // A nil object marshals as {}.
    let Some(r) = r else { return Json::Obj(Vec::new()) };
    obj! {
        "request_id" => &r.request_id, "kind" => &r.kind, "status" => &r.status, "from" => &r.from, "from_name" => &r.from_name,
        "item" => &r.item, "version" => &r.version, "source" => &r.source, "repo" => &r.repo, "purpose" => &r.purpose, "scope" => &r.scope,
        "rollback" => &r.rollback, "note" => &r.note, "coordinator" => &r.coordinator, "provisioner" => &r.provisioner, "message_id" => &r.message_id,
    }
}

/// strconv.Atoi, 0 when it is no number.
fn atoi(s: &str) -> i64 {
    s.parse::<i64>().unwrap_or(0)
}

pub(crate) fn event_view(e: &SessionEvent) -> Json {
    let turn = atoi(e.turn_id.split('.').next().unwrap_or(""));
    let mut o = obj! {"seq" => e.seq, "ts" => ts_json(e.ts.as_option()), "turn" => turn};
    let typed = |mut o: Json, t: &str, fs: Vec<(&str, Json)>| {
        o.push("type", t);
        for (k, v) in fs {
            o.push(k, v);
        }
        o
    };
    let j = |s: &String| Json::from(s);
    match &e.kind {
        Some(Kind::Status(k)) => {
            typed(o, "status", vec![("status", status_name(&k.status).into()), ("reason", j(&k.reason))])
        }
        Some(Kind::TurnStarted(k)) => typed(
            o,
            "turn_started",
            vec![("asker", j(&k.asker)), ("woken", k.woken.into()), ("woken_by", j(&k.woken_by))],
        ),
        Some(Kind::AgentControl(c)) => {
            typed(o, "agent_control", vec![("action", j(&c.action)), ("by", j(&c.by)), ("by_name", j(&c.by_name))])
        }
        Some(Kind::BackgroundStopped(k)) => {
            typed(o, "background_stopped", vec![("tasks", (&k.tasks[..]).into()), ("reason", j(&k.reason))])
        }
        Some(Kind::MessageReceived(m)) => typed(
            o,
            "message_received",
            vec![
                ("message_id", j(&m.message_id)),
                ("from", j(&m.from)),
                ("from_name", j(&m.from_name)),
                ("text", j(&m.text)),
                ("in_reply_to", j(&m.in_reply_to)),
                ("delivered", j(&m.delivered)),
                ("attachments", attachments_view(&m.attachments)),
            ],
        ),
        Some(Kind::MessageSent(m)) => typed(
            o,
            "message_sent",
            vec![
                ("message_id", j(&m.message_id)),
                ("to", j(&m.to)),
                ("to_name", j(&m.to_name)),
                ("text", j(&m.text)),
                ("in_reply_to", j(&m.in_reply_to)),
            ],
        ),
        Some(Kind::WorkspaceRequest(r)) => {
            o.push("type", "workspace_request");
            o.push("workspace_request", workspace_request_view(Some(r)));
            o
        }
        Some(Kind::UserMessage(m)) => typed(
            o,
            "user_message",
            vec![
                ("text", j(&m.text)),
                ("attachments", attachments_view(&m.attachments)),
                ("from", j(&m.from)),
                ("from_name", j(&m.from_name)),
            ],
        ),
        Some(Kind::AgentMessage(m)) => typed(o, "agent_message", vec![("text", j(&m.text))]),
        Some(Kind::ToolCall(c)) => typed(
            o,
            "tool_call",
            vec![
                ("call_id", j(&c.call_id)),
                ("kind", j(&c.kind)),
                ("name", j(&c.name)),
                ("summary", j(&c.summary)),
                ("decision", j(&c.decision)),
                ("reason", j(&c.reason)),
            ],
        ),
        Some(Kind::ToolResult(r)) => typed(
            o,
            "tool_result",
            vec![
                ("call_id", j(&r.call_id)),
                ("summary", j(&r.summary)),
                ("is_error", r.is_error.into()),
                ("truncated", r.truncated.into()),
            ],
        ),
        Some(Kind::TurnCompleted(tc)) => typed(
            o,
            "turn_completed",
            vec![
                ("result", j(&tc.result)),
                ("is_error", tc.is_error.into()),
                ("failure", failure_view(tc.failure.as_option())),
                ("diff_stat", diff_stat_view(tc.diff_stat.as_option())),
                ("usage", usage_view(tc.usage.as_option())),
                ("commit", j(&tc.commit)),
            ],
        ),
        Some(Kind::RolledBack(r)) => typed(
            o,
            "rolled_back",
            vec![
                ("to_turn", r.turn.into()),
                ("last_turn", r.last_turn.into()),
                ("commit", j(&r.commit)),
                ("discarded_commit", j(&r.discarded_commit)),
                ("by", j(&r.by)),
            ],
        ),
        Some(Kind::Error(k)) => {
            typed(o, "error", vec![("message", j(&k.message)), ("failure", failure_view(k.failure.as_option()))])
        }
        Some(Kind::QuestionAsked(k)) => {
            typed(o, "question_asked", vec![("question", question_view(k.question.as_option()))])
        }
        Some(Kind::QuestionResolved(r)) => {
            let answers = r
                .answers
                .iter()
                .map(|x| obj! {"item_id" => &x.item_id, "selected" => &x.selected[..], "text" => &x.text})
                .collect();
            typed(
                o,
                "question_resolved",
                vec![
                    ("question_id", j(&r.question_id)),
                    ("resolution", enum_name(&r.resolution, "QUESTION_RESOLUTION_").into()),
                    ("by", j(&r.by)),
                    ("answers", Json::Arr(answers)),
                ],
            )
        }
        _ => typed(o, "unknown", vec![]),
    }
}

pub(crate) fn insights_view(i: &SessionInsights) -> Json {
    let turns = i
        .turns
        .iter()
        .map(|t| {
            obj! {
                "turn" => t.turn, "started_at" => ts_json(t.started_at.as_option()), "ended_at" => ts_json(t.ended_at.as_option()),
                "duration_ms" => t.duration_ms, "question_wait_ms" => t.question_wait_ms, "tool_calls" => t.tool_calls,
                "tool_errors" => t.tool_errors, "auto_retries" => t.auto_retries, "failure" => failure_name(&t.failure),
                "diff_stat" => diff_stat_view(t.diff_stat.as_option()), "usage" => usage_view(t.usage.as_option()),
                "rolled_back" => t.rolled_back,
            }
        })
        .collect();
    let failures = i.failures.iter().map(|f| obj! {"kind" => failure_name(&f.kind), "count" => f.count}).collect();
    let questions = i
        .questions
        .iter()
        .map(|q| {
            let res = if q.resolution.to_i32() == 0 {
                String::new()
            } else {
                enum_name(&q.resolution, "QUESTION_RESOLUTION_")
            };
            obj! {
                "question_id" => &q.question_id, "turn" => q.turn, "asked_at" => ts_json(q.asked_at.as_option()),
                "resolution" => res, "wait_ms" => q.wait_ms, "texts" => &q.texts[..],
            }
        })
        .collect();
    let tools = i.tools.iter().map(|t| obj! {"kind" => &t.kind, "calls" => t.calls, "errors" => t.errors}).collect();
    let findings = i.findings.iter().map(|f| obj! {"code" => &f.code, "text" => &f.text}).collect();
    obj! {
        "session_id" => &i.session_id, "last_event_seq" => i.last_event_seq, "generated_at" => ts_json(i.generated_at.as_option()),
        "turns" => Json::Arr(turns), "busy_ms" => i.busy_ms, "question_wait_ms" => i.question_wait_ms, "failed_turns" => i.failed_turns,
        "failures" => Json::Arr(failures), "auto_retries" => i.auto_retries, "retried_turns" => i.retried_turns, "stalls" => i.stalls,
        "interrupts" => i.interrupts, "rollbacks" => i.rollbacks, "discarded_turns" => i.discarded_turns,
        "questions" => Json::Arr(questions), "tools" => Json::Arr(tools), "diff_stat" => diff_stat_view(i.diff_stat.as_option()),
        "usage" => usage_view(i.usage.as_option()), "findings" => Json::Arr(findings), "suggested_prompt" => &i.suggested_prompt,
        "markdown" => &i.markdown,
    }
}

// DSH native sessions (native.go).

pub(crate) const NATIVE_PREFIX: &str = "dsh_";

pub(crate) fn is_native(id: &str) -> bool {
    id.starts_with(NATIVE_PREFIX)
}

pub(crate) fn native_id(machine_id: &str, dsh_id: &str) -> String {
    let m = machine_id.strip_prefix("m_").unwrap_or(machine_id);
    let m: String = m.chars().take(8).collect();
    format!("{NATIVE_PREFIX}{m}_{dsh_id}")
}

pub(crate) fn dsh_id(id: &str) -> String {
    let parts: Vec<&str> = id.splitn(3, '_').collect();
    if parts.len() < 3 { String::new() } else { parts[2].to_string() }
}

pub(crate) fn native_state(st: &EnumValue<DSHSessionState>) -> String {
    if st.is_unknown() || st.to_i32() == 0 { "unknown".into() } else { enum_name(st, "DSH_SESSION_STATE_") }
}

pub(crate) fn native_view(s: &DSHSession, machine_id: &str, machine: &str) -> Json {
    obj! {
        "session_id" => native_id(machine_id, &s.session_id), "source" => "dsh_native", "read_only" => !s.takeover,
        "takeover" => s.takeover, "dsh_session_id" => &s.session_id, "title" => &s.title, "machine" => machine,
        "machine_id" => machine_id, "state" => native_state(&s.state), "turn_open" => s.turn_open, "archived" => s.archived,
        "cwd" => &s.cwd, "agent_preset" => &s.agent_preset, "error" => &s.error,
        "created_at" => ts_json(s.created_at.as_option()), "last_activity_at" => ts_json(s.last_activity_at.as_option()),
    }
}

pub(crate) fn native_shown(s: &DSHSession, status: &str, since: Option<SystemTime>) -> bool {
    if status == "archived" {
        return s.archived;
    }
    if s.archived || (!status.is_empty() && native_state(&s.state) != status) {
        return false;
    }
    match since {
        None => true,
        Some(since) => {
            let at = s.last_activity_at.as_option().map(of_ts).unwrap_or(gotime::from_unix(0, 0));
            at >= since
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// TestNamesFromANewerMachine: a failure kind or status newer than this
    /// build (a newer machine's) reads "unknown", one of the documented
    /// names, never its number.
    #[test]
    fn names_from_a_newer_machine() {
        let known = EnumValue::from(FailureKind::FAILURE_KIND_BASE_REF_UNAVAILABLE);
        assert_eq!(failure_name(&known), "base_ref_unavailable");
        assert_eq!(failure_name(&EnumValue::from(999)), "unknown");
        assert_eq!(status_name(&EnumValue::from(999)), "unknown");
        // TestNativeState: a DSH session's too.
        for (st, want) in [(1, "running"), (2, "idle"), (3, "ended"), (0, "unknown"), (99, "unknown")] {
            assert_eq!(native_state(&EnumValue::from(st)), want, "{st}");
        }
    }
}
