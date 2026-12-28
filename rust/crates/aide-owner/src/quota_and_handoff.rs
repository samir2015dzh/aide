//! `quota_and_handoff.go`: recovering from a coding agent's exhausted
//! quota and scheduled dispatch (工单 #265), handing a session to another
//! engine (#266), the bare CLI sessions on the machines (#266), and a
//! machine's skills and MCP servers (#267).
//!
//! Each goes to the machine named, in process when it is this device's
//! own, else end to end (`onDSHMachine`, [`Owner::on_machine`]); a
//! session's calls go to the session's machine ([`Owner::reach_session`]).
//! Handing a session to another machine is a Continue On (continue.go)
//! carrying the other engine and the summary.

use std::sync::Arc;

use aide_proto::aide::local::v1 as local;
use aide_proto::aide::machine::v1 as mach;
use aide_proto::aide::session::v1 as sess;
use buffa::MessageField;
use connectrpc::ErrorCode;

use crate::features::Target;
use crate::owner::Owner;
use crate::{Error, Result, go_text};

/// `truncateStr`: s on one line, at most max characters and an ellipsis.
pub(crate) fn truncate_str(s: &str, max: usize) -> String {
    let s = s.replace('\n', " ");
    let s = s.trim();
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max).collect();
    out.push('…');
    out
}

/// `strings.TrimSpace`, owned.
fn trim(s: &str) -> String {
    s.trim().to_string()
}

/// `cmp.Or` of two strings.
fn or(a: &str, b: impl FnOnce() -> String) -> String {
    if a.is_empty() { b() } else { a.to_string() }
}

/// Sorts by a timestamp, newest first.
fn newest_first(
    a: Option<&buffa_types::google::protobuf::Timestamp>,
    b: Option<&buffa_types::google::protobuf::Timestamp>,
) -> std::cmp::Ordering {
    let key = |t: Option<&buffa_types::google::protobuf::Timestamp>| t.map(|t| (t.seconds, t.nanos)).unwrap_or((0, 0));
    key(b).cmp(&key(a))
}

/// `buildCrossMachineSummary`: the summary a handoff to another machine
/// carries: the one given, the user's note, a goal from the session's
/// title, and the history from its last messages (events, the session's
/// latest).
pub(crate) fn cross_machine_summary(
    src: &sess::Session,
    given: Option<&sess::HandoffSummary>,
    user_note: &str,
    events: Option<&[sess::SessionEvent]>,
) -> sess::HandoffSummary {
    let mut out = sess::HandoffSummary::default();
    if let Some(g) = given {
        out.goal = trim(&g.goal);
        out.completed.extend(g.completed.iter().cloned());
        out.remaining.extend(g.remaining.iter().cloned());
        out.key_files.extend(g.key_files.iter().cloned());
        out.workspace_state = trim(&g.workspace_state);
        out.history_summary = trim(&g.history_summary);
        out.user_note = trim(&g.user_note);
    }
    if !user_note.trim().is_empty() {
        out.user_note = trim(user_note);
    }
    if out.goal.is_empty() {
        out.goal = or(&src.title, || format!("Continue session {}", src.session_id));
    }
    if out.history_summary.is_empty()
        && let Some(events) = events
    {
        use sess::__buffa::oneof::session_event::Kind;
        let mut lines = Vec::new();
        for ev in events {
            match &ev.kind {
                Some(Kind::UserMessage(u)) if !u.text.trim().is_empty() => {
                    lines.push(format!("User: {}", truncate_str(&u.text, 220)))
                }
                Some(Kind::AgentMessage(a)) if !a.text.trim().is_empty() => {
                    lines.push(format!("Assistant: {}", truncate_str(&a.text, 280)))
                }
                _ => {}
            }
        }
        if lines.len() > 12 {
            lines.drain(..lines.len() - 12);
        }
        out.history_summary = lines.join("\n");
    }
    out
}

impl Owner {
    /// `GetQuotaRecoveryPolicy`.
    pub async fn get_quota_recovery_policy(
        self: &Arc<Self>,
        req: &local::GetQuotaRecoveryPolicyRequest,
    ) -> Result<mach::GetQuotaRecoveryPolicyResponse> {
        let ask = mach::GetQuotaRecoveryPolicyRequest { agent: req.agent.clone(), ..Default::default() };
        match self.on_machine(&req.machine_id).await? {
            Target::Local(l) => l.get_quota_recovery_policy(ask).await,
            Target::Remote(n) => Ok(n.admin().get_quota_recovery_policy(ask).await?.into_owned()),
        }
    }

    /// `SetQuotaRecoveryPolicy`.
    pub async fn set_quota_recovery_policy(
        self: &Arc<Self>,
        req: &local::SetQuotaRecoveryPolicyRequest,
    ) -> Result<mach::SetQuotaRecoveryPolicyResponse> {
        let ask = mach::SetQuotaRecoveryPolicyRequest { policy: req.policy.clone(), ..Default::default() };
        match self.on_machine(&req.machine_id).await? {
            Target::Local(l) => l.set_quota_recovery_policy(ask).await,
            Target::Remote(n) => Ok(n.admin().set_quota_recovery_policy(ask).await?.into_owned()),
        }
    }

    /// `ListAccountSwitchLog`.
    pub async fn list_account_switch_log(
        self: &Arc<Self>,
        req: &local::ListAccountSwitchLogRequest,
    ) -> Result<mach::ListAccountSwitchLogResponse> {
        let ask =
            mach::ListAccountSwitchLogRequest { agent: req.agent.clone(), limit: req.limit, ..Default::default() };
        match self.on_machine(&req.machine_id).await? {
            Target::Local(l) => l.list_account_switch_log(ask).await,
            Target::Remote(n) => Ok(n.admin().list_account_switch_log(ask).await?.into_owned()),
        }
    }

    /// `TriggerQuotaRecovery`: on the machine named, else on the one that
    /// runs the session.
    pub async fn trigger_quota_recovery(
        self: &Arc<Self>,
        req: &local::TriggerQuotaRecoveryRequest,
    ) -> Result<mach::TriggerQuotaRecoveryResponse> {
        let mut mid = trim(&req.machine_id);
        if mid.is_empty()
            && !req.session_id.is_empty()
            && let Ok(s) = self.get_session(&req.session_id).await
        {
            mid = s.machine_id;
        }
        let ask = mach::TriggerQuotaRecoveryRequest {
            session_id: req.session_id.clone(),
            mode: req.mode.clone(),
            fallback_agent: req.fallback_agent.clone(),
            target_account: req.target_account.clone(),
            ..Default::default()
        };
        match self.on_machine(&mid).await? {
            Target::Local(l) => l.trigger_quota_recovery(ask).await,
            Target::Remote(n) => Ok(n.admin().trigger_quota_recovery(ask).await?.into_owned()),
        }
    }

    /// `ScheduleSessionMessage` creates a one-shot or recurring scheduled
    /// dispatch targeting either an existing session or a new session,
    /// with offline deferral support (工单 #265).
    pub async fn schedule_session_message(
        self: &Arc<Self>,
        req: &local::ScheduleSessionMessageRequest,
    ) -> Result<mach::SaveAutomationResponse> {
        if req.prompt.trim().is_empty() {
            return Err(Error::new(ErrorCode::InvalidArgument, "prompt is required"));
        }
        let mut mid = trim(&req.machine_id);
        let mut project_id = trim(&req.project_id);
        let mut agent = trim(&req.agent);
        let prompt = trim(&req.prompt);
        let (mut model, mut effort, mut mode) = (String::new(), String::new(), String::new());
        if !req.saved_agent_id.is_empty()
            && let Some(sa) = self.lookup_saved_agent(&req.saved_agent_id).await?
        {
            if mid.is_empty() {
                mid = sa.machine_id.clone();
            }
            if project_id.is_empty() {
                project_id = sa.project_id.clone();
            }
            if agent.is_empty() {
                agent = sa.agent.clone();
            }
            (model, effort, mode) = (sa.model, sa.effort, sa.mode);
        }
        if !req.session_id.is_empty()
            && let Ok(s) = self.get_session(&req.session_id).await
        {
            if mid.is_empty() {
                mid = s.machine_id;
            }
            if project_id.is_empty() {
                project_id = s.project_id;
            }
            if agent.is_empty() {
                agent = s.agent;
            }
        }
        if mid.is_empty() {
            return Err(Error::new(ErrorCode::InvalidArgument, "machine_id is required"));
        }
        let Some(sched) = req.schedule.as_option() else {
            return Err(Error::new(ErrorCode::InvalidArgument, "schedule is required"));
        };
        let mut name = trim(&req.name);
        if name.is_empty() {
            name = format!("Scheduled: {}", truncate_str(&prompt, 40));
        }
        let auto = mach::Automation {
            name,
            project_id,
            agent,
            model,
            effort,
            mode,
            prompt,
            schedule: MessageField::some(sched.clone()),
            enabled: true,
            target_session_id: trim(&req.session_id),
            defer_when_offline: req.defer_when_offline,
            ..Default::default()
        };
        let ask = mach::SaveAutomationRequest { automation: MessageField::some(auto), ..Default::default() };
        let res = match self.on_machine(&mid).await? {
            Target::Local(l) => l.save_automation(ask).await?,
            Target::Remote(n) => n.admin().save_automation(ask).await?.into_owned(),
        };
        Ok(mach::SaveAutomationResponse { automation: res.automation, ..Default::default() })
    }

    /// `HandoffSession` performs a structured cross-engine handoff (工单
    /// #266). When target_machine_id is empty or equals the source machine,
    /// it runs on the source machine (SessionService.HandoffSession); to
    /// another machine it is a Continue On (#250) the other machine takes up
    /// with the other engine and the summary.
    pub async fn handoff_session(
        self: &Arc<Self>,
        req: &local::HandoffSessionRequest,
    ) -> Result<local::HandoffSessionResponse> {
        if req.session_id.trim().is_empty() {
            return Err(Error::new(ErrorCode::InvalidArgument, "session_id is required"));
        }
        let mut target_agent = trim(&req.target_agent);
        let mut target_model = trim(&req.target_model);
        let mut target_effort = trim(&req.target_effort);
        let mut target_mode = trim(&req.target_mode);
        let mut target_machine = trim(&req.target_machine_id);
        let (mut role_prompt, mut skills, mut mcp_servers) = (String::new(), Vec::new(), Vec::new());
        if !req.saved_agent_id.is_empty()
            && let Some(sa) = self.lookup_saved_agent(&req.saved_agent_id).await?
        {
            if target_machine.is_empty() {
                target_machine = sa.machine_id.clone();
            }
            if target_agent.is_empty() {
                target_agent = sa.agent.clone();
            }
            if target_model.is_empty() {
                target_model = sa.model.clone();
            }
            if target_effort.is_empty() {
                target_effort = sa.effort.clone();
            }
            if target_mode.is_empty() {
                target_mode = sa.mode.clone();
            }
            (role_prompt, skills, mcp_servers) = (sa.role_prompt, sa.skills, sa.mcp_servers);
        }
        if target_agent.is_empty() {
            return Err(Error::new(ErrorCode::InvalidArgument, "target_agent is required"));
        }
        let src = self.get_session(&req.session_id).await?;
        if !target_machine.is_empty() && target_machine != src.machine_id {
            // Cross-machine + cross-engine handoff: a Continue On carrying it.
            let ask = sess::ListEventsRequest { session_id: src.session_id.clone(), limit: 80, ..Default::default() };
            let events = self.list_session_events(ask).await.ok().map(|r| r.events);
            let summary = cross_machine_summary(&src, req.summary.as_option(), &req.user_note, events.as_deref());
            let made = self
                .continue_session_with_handoff(&src.session_id, &target_machine, &target_agent, &target_model, &summary)
                .await?;
            let archived = self.get_session(&src.session_id).await.unwrap_or(src);
            return Ok(local::HandoffSessionResponse {
                source_session: MessageField::some(archived),
                target_session: MessageField::some(made),
                summary: MessageField::some(summary),
                cross_machine: true,
                ..Default::default()
            });
        }
        // Same-machine cross-engine handoff.
        let ask = sess::HandoffSessionRequest {
            session_id: req.session_id.clone(),
            target_agent,
            target_model,
            target_effort,
            target_mode,
            user_note: req.user_note.clone(),
            summary: req.summary.clone(),
            idempotency_key: req.idempotency_key.clone(),
            saved_agent_id: req.saved_agent_id.clone(),
            system_prompt: role_prompt,
            skills,
            mcp_servers,
            ..Default::default()
        };
        let res = match self.reach_session(&req.session_id).await? {
            Target::Local(l) => l.handoff_session(ask).await?,
            Target::Remote(n) => n.session().handoff_session(ask).await?.into_owned(),
        };
        if let Some(s) = res.source_session.as_option() {
            self.rep.session_written(&s.session_id, Some(s), false);
        }
        if let Some(s) = res.target_session.as_option() {
            self.rep.session_written(&s.session_id, Some(s), false);
        }
        Ok(local::HandoffSessionResponse {
            source_session: res.source_session,
            target_session: res.target_session,
            summary: res.summary,
            cross_machine: false,
            ..Default::default()
        })
    }

    /// `ListCLISessions` discovers bare Claude Code and Codex CLI sessions
    /// on the machine named, else on every machine online (工单 #266).
    pub async fn list_cli_sessions(
        self: &Arc<Self>,
        req: &local::ListCLISessionsRequest,
    ) -> Result<local::ListCLISessionsResponse> {
        let ask = mach::ListCLISessionsRequest { agent: req.agent.clone(), ..Default::default() };
        let mid = req.machine_id.trim();
        if !mid.is_empty() {
            let m = self.find_machine(mid).await?;
            return Ok(match self.cli_sessions_on(&m, ask).await {
                Err(e) => local::ListCLISessionsResponse {
                    unreachable: vec![local::Unreachable {
                        machine_id: m.machine_id,
                        machine_name: m.machine_name,
                        error: go_text(&e),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
                Ok(sessions) => local::ListCLISessionsResponse { sessions, ..Default::default() },
            });
        }
        let machines = self.machines().await?;
        let asks = machines.iter().filter(|m| m.online).map(|m| {
            let ask = ask.clone();
            async move { (m, self.cli_sessions_on(m, ask).await) }
        });
        let mut out = local::ListCLISessionsResponse::default();
        for (m, r) in futures_util::future::join_all(asks).await {
            match r {
                Err(e) => out.unreachable.push(local::Unreachable {
                    machine_id: m.machine_id.clone(),
                    machine_name: m.machine_name.clone(),
                    error: go_text(&e),
                    ..Default::default()
                }),
                Ok(s) => out.sessions.extend(s),
            }
        }
        out.sessions.sort_by(|a, b| {
            newest_first(
                a.session.as_option().and_then(|s| s.updated_at.as_option()),
                b.session.as_option().and_then(|s| s.updated_at.as_option()),
            )
        });
        Ok(out)
    }

    /// One machine's CLI sessions, as entries.
    async fn cli_sessions_on(
        self: &Arc<Self>,
        m: &local::Machine,
        ask: mach::ListCLISessionsRequest,
    ) -> Result<Vec<local::CLISessionEntry>> {
        let res = match self.on_machine(&m.machine_id).await? {
            Target::Local(l) => l.list_cli_sessions(ask).await?,
            Target::Remote(n) => n.admin().list_cli_sessions(ask).await?.into_owned(),
        };
        Ok(res
            .sessions
            .into_iter()
            .map(|s| local::CLISessionEntry {
                machine_id: m.machine_id.clone(),
                machine_name: m.machine_name.clone(),
                session: MessageField::some(s),
                ..Default::default()
            })
            .collect())
    }

    /// `ImportCLISession` imports a discovered terminal Claude Code or
    /// Codex CLI session into Aide (工单 #266).
    pub async fn import_cli_session(
        self: &Arc<Self>,
        req: &local::ImportCLISessionRequest,
    ) -> Result<local::ImportCLISessionResponse> {
        if req.machine_id.trim().is_empty() {
            return Err(Error::new(ErrorCode::InvalidArgument, "machine_id is required"));
        }
        let ask = mach::ImportCLISessionRequest {
            agent: req.agent.clone(),
            session_id: req.session_id.clone(),
            project_id: req.project_id.clone(),
            prompt: req.prompt.clone(),
            idempotency_key: req.idempotency_key.clone(),
            ..Default::default()
        };
        let res = match self.on_machine(&req.machine_id).await? {
            Target::Local(l) => l.import_cli_session(ask).await?,
            Target::Remote(n) => n.admin().import_cli_session(ask).await?.into_owned(),
        };
        if let Some(s) = res.session.as_option() {
            self.rep.session_written(&s.session_id, Some(s), false);
        }
        Ok(local::ImportCLISessionResponse { session: res.session, existed: res.existed, ..Default::default() })
    }

    /// `ListMachineResources` discovers installed skills and configured
    /// MCP servers on a machine, for Saved Agents (工单 #267): this
    /// device's own without a machine named.
    pub async fn list_machine_resources(
        self: &Arc<Self>,
        machine_id: &str,
    ) -> Result<mach::ListMachineResourcesResponse> {
        let ask = mach::ListMachineResourcesRequest::default();
        if machine_id.trim().is_empty() {
            if let Some(l) = self.local() {
                return l.list_machine_resources(ask).await;
            }
            return Err(aide_peer::reason::new(
                ErrorCode::InvalidArgument,
                "machine_id_required",
                "machine_id is required",
                &[],
            ));
        }
        match self.on_machine(machine_id).await? {
            Target::Local(l) => l.list_machine_resources(ask).await,
            Target::Remote(n) => Ok(n.admin().list_machine_resources(ask).await?.into_owned()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncates_on_one_line() {
        assert_eq!(truncate_str("  a\nb  ", 10), "a b");
        assert_eq!(truncate_str("héllo wörld", 5), "héllo…");
        assert_eq!(truncate_str("12345", 5), "12345");
    }

    /// The summary a handoff to another machine carries: what was given,
    /// the note asked now over the one given, a goal from the title (or
    /// the id), and the last twelve messages as history.
    #[test]
    fn cross_machine_summaries() {
        use sess::__buffa::oneof::session_event::Kind;
        let src = sess::Session { session_id: "s_a_1".into(), ..Default::default() };
        let given = sess::HandoffSummary {
            goal: "  ".into(),
            completed: vec!["x".into()],
            user_note: "old".into(),
            ..Default::default()
        };
        let mut events = Vec::new();
        for i in 0..14 {
            let kind = if i % 2 == 0 {
                Kind::UserMessage(Box::new(sess::UserMessage { text: format!("q{i}"), ..Default::default() }))
            } else {
                Kind::AgentMessage(Box::new(sess::AgentMessage { text: format!("a{i}\nmore"), ..Default::default() }))
            };
            events.push(sess::SessionEvent { kind: Some(kind), ..Default::default() });
        }
        let s = cross_machine_summary(&src, Some(&given), " new ", Some(&events));
        assert_eq!(s.goal, "Continue session s_a_1");
        assert_eq!(s.completed, ["x"]);
        assert_eq!(s.user_note, "new");
        let lines: Vec<&str> = s.history_summary.lines().collect();
        assert_eq!(lines.len(), 12);
        assert_eq!((lines[0], lines[11]), ("User: q2", "Assistant: a13 more"));
        let titled = sess::Session { title: "Fix it".into(), ..src };
        assert_eq!(cross_machine_summary(&titled, None, "", None).goal, "Fix it");
    }
}
