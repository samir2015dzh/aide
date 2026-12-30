//! Agent CLI updates (工单 #178, after paseo's
//! release-check.ts and update-command.ts, Apache License 2.0). A built-in
//! agent whose CLI updates itself (Updater) has its release channel asked
//! as it is checked — on purpose (Check Again), else at most every
//! RELEASE_EVERY — and its status says the newest release against the
//! version here, unknown when that cannot be told. UpdateAgent runs the
//! CLI's own updater, its output passed through, and checks the agent
//! again: Aide never replaces the program itself.

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use aide_proto::aide::machine::v1::{AgentUpdate, AgentUpdateState, UpdateAgentResponse};
use aide_provider::{Info, Provider, UpdateState, compare_release};
use buffa::MessageField;
use connectrpc::ErrorCode;

use crate::audit::AuditRecord;
use crate::checks::timestamp;
use crate::m4_2_state::Acc;
use crate::{Machine, Result, cerr};

/// `releaseEvery`: how often a release channel is asked by a check not on
/// purpose: releases come days apart, and a check runs every few minutes.
pub(crate) const RELEASE_EVERY: Duration = Duration::from_secs(6 * 3600);

/// `updateTimeout`: bounds an updater.
pub(crate) const UPDATE_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// `updateOutputMax`: how much of an updater's output is kept: its end.
const UPDATE_OUTPUT_MAX: usize = 64 << 10;

/// `releaseRead`: what an agent's release channel said when last asked.
#[derive(Clone, Debug, Default)]
pub(crate) struct ReleaseRead {
    pub(crate) latest: String,
    pub(crate) err: String,
    pub(crate) at: Option<SystemTime>,
}

/// `tail`: the end of s, at most max bytes, cut at a line.
pub(crate) fn tail(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut start = s.len() - max;
    while !s.is_char_boundary(start) {
        start += 1;
    }
    let mut t = &s[start..];
    if let Some(i) = t.find('\n') {
        t = &t[i + 1..];
    }
    format!("…\n{t}")
}

/// `updateOfLocked`: name's update check against version, None when its
/// channel was never asked.
pub(crate) fn update_of_locked(acc: &Acc, name: &str, version: &str) -> Option<AgentUpdate> {
    let r = acc.releases.get(name)?;
    let mut u = AgentUpdate {
        latest: r.latest.clone(),
        checked_at: r.at.map(|t| MessageField::some(timestamp(t))).unwrap_or_default(),
        ..Default::default()
    };
    if !r.err.is_empty() {
        u.state = AgentUpdateState::AGENT_UPDATE_STATE_UNKNOWN.into();
        u.detail = r.err.clone();
        return Some(u);
    }
    let c = compare_release(version, &r.latest);
    match c.state {
        UpdateState::Available => u.state = AgentUpdateState::AGENT_UPDATE_STATE_AVAILABLE.into(),
        UpdateState::Current => u.state = AgentUpdateState::AGENT_UPDATE_STATE_CURRENT.into(),
        UpdateState::Unknown => {
            u.state = AgentUpdateState::AGENT_UPDATE_STATE_UNKNOWN.into();
            u.detail = c.message;
        }
    }
    Some(u)
}

impl Machine {
    /// `readRelease`: asks name's release channel, when its CLI updates
    /// itself and it was found, unless asked within RELEASE_EVERY by a
    /// check not on purpose; whether it asked.
    pub(crate) async fn read_release(&self, name: &str, p: &dyn Provider, info: &Info, on_purpose: bool) -> bool {
        let Some(u) = p.as_updater() else { return false };
        if !info.available {
            return false;
        }
        let had = self.acc().releases.get(name).cloned();
        if let Some(r) = &had
            && !on_purpose
            && r.at.is_some_and(|t| SystemTime::now().duration_since(t).unwrap_or_default() < RELEASE_EVERY)
        {
            return false;
        }
        let res = tokio::time::timeout(Duration::from_secs(20), u.latest_release()).await;
        let at = Some(SystemTime::now());
        let r = match res {
            Ok(Ok(latest)) => ReleaseRead { latest, err: String::new(), at },
            Ok(Err(e)) => ReleaseRead { latest: String::new(), err: e.to_string(), at },
            Err(_) => ReleaseRead { latest: String::new(), err: "context deadline exceeded".into(), at },
        };
        self.acc().releases.insert(name.into(), r);
        true
    }

    /// `UpdateAgent`: runs name's CLI's own updater and, when it exits 0,
    /// checks the agents again on purpose, so the version it reads back is
    /// the new one and the status says whether more is out.
    pub(crate) async fn update_agent(self: &Arc<Self>, name: &str) -> Result<UpdateAgentResponse> {
        // The whole of it outlives its caller, as Go's handler does: one
        // that goes away stops neither the install nor the check after it
        // (工单 #239 M-02).
        let n = self.clone();
        let name = name.to_string();
        match tokio::spawn(async move { n.run_update(&name).await }).await {
            Ok(r) => r,
            Err(e) => Err(cerr(ErrorCode::Internal, e.to_string())),
        }
    }

    fn update_timeout(&self) -> Duration {
        #[cfg(test)]
        if let Some(d) = self.acc().update_timeout {
            return d;
        }
        UPDATE_TIMEOUT
    }

    async fn run_update(self: &Arc<Self>, name: &str) -> Result<UpdateAgentResponse> {
        let Some(p) = self.provider(name) else {
            return Err(cerr(
                ErrorCode::FailedPrecondition,
                format!("{name} has no updater of its own for Aide to run"),
            ));
        };
        let Some(u) = p.as_updater() else {
            return Err(cerr(
                ErrorCode::FailedPrecondition,
                format!("{name} has no updater of its own for Aide to run"),
            ));
        };
        let (bin, args) = u.update_command();
        if bin.is_empty() || !aide_provider::exists(&bin) {
            return Err(cerr(ErrorCode::FailedPrecondition, format!("{name} is not installed on this machine")));
        }
        {
            let mut acc = self.acc();
            if !acc.updating.insert(name.into()) {
                return Err(cerr(ErrorCode::Aborted, format!("{name} is being updated already")));
            }
        }
        struct Done<'a>(&'a Machine, String);
        impl Drop for Done<'_> {
            fn drop(&mut self) {
                self.0.acc().updating.remove(&self.1);
            }
        }
        let _done = Done(self, name.to_string());
        let mut line = bin.clone();
        for a in &args {
            line.push(' ');
            line.push_str(a);
        }
        // Its own time, not the caller's. In a group of its own, stopped
        // whole once its time is up.
        let env = aide_provider::probe_env("");
        let timeout = self.update_timeout();
        let until = tokio::time::sleep(timeout);
        // More than tail keeps, so that it sees what was cut.
        let keep = aide_provider::Keep::Last(2 * UPDATE_OUTPUT_MAX);
        let (out, ended) = aide_provider::run_command_until(&bin, &args, "", Some(&env), keep, until).await;
        // Go writes both to one buffer, in the order they were printed;
        // here stdout comes first, then stderr.
        let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
        text.push_str(&String::from_utf8_lossy(&out.stderr));
        let mut res =
            UpdateAgentResponse { command: line.clone(), output: tail(&text, UPDATE_OUTPUT_MAX), ..Default::default() };
        match &out.result {
            Ok(()) if !ended => res.succeeded = true,
            _ if ended => {
                res.message = format!("{line} stopped after {}", crate::sessions::go_duration(timeout));
            }
            Err(e) if e.exit_code().is_some_and(|c| c >= 0) => {
                res.message = format!("{line} exited with code {}", e.exit_code().unwrap());
            }
            Err(e) => res.message = format!("{line}: {e}"),
            Ok(()) => res.succeeded = true,
        }
        let outcome = if res.succeeded { "succeeded".to_string() } else { res.message.clone() };
        self.audit_log(AuditRecord {
            kind: "agent".into(),
            subject: name.into(),
            action: "update_cli".into(),
            detail: format!("{line} · {outcome}").trim().to_string(),
            ..Default::default()
        });
        if res.succeeded {
            crate::checks::wait_checked(self.check_agents_on_purpose()).await;
            res.version = self.provider_info(name).await.version;
        }
        Ok(res)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tail_cuts_at_a_line() {
        assert_eq!(tail("abc", 10), "abc");
        assert_eq!(tail("one\ntwo\nthree", 8), "…\nthree");
    }

    #[test]
    fn update_of() {
        let mut acc = Acc::default();
        assert!(update_of_locked(&acc, "claude", "1.0.0").is_none());
        acc.releases.insert(
            "claude".into(),
            ReleaseRead { latest: "1.2.0".into(), err: String::new(), at: Some(SystemTime::now()) },
        );
        let u = update_of_locked(&acc, "claude", "1.0.0").unwrap();
        assert_eq!(u.state, AgentUpdateState::AGENT_UPDATE_STATE_AVAILABLE);
        let u = update_of_locked(&acc, "claude", "1.2.0").unwrap();
        assert_eq!(u.state, AgentUpdateState::AGENT_UPDATE_STATE_CURRENT);
        acc.releases.insert("claude".into(), ReleaseRead { latest: String::new(), err: "offline".into(), at: None });
        let u = update_of_locked(&acc, "claude", "1.2.0").unwrap();
        assert_eq!((u.state, u.detail.as_str()), (AgentUpdateState::AGENT_UPDATE_STATE_UNKNOWN.into(), "offline"));
    }
}
