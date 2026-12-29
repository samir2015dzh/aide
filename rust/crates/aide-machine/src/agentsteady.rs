//! `agentsteady.go`: an agent's state does not follow one check alone
//! (工单 #201). A check that got no answer in time (an ACP server's cold
//! start on a busy machine) says nothing of whether the agent works, yet
//! it showed the agent unavailable and refused its sessions until the next
//! check answered. Now:
//!
//! - a check with no answer (Problem::TimedOut) is held while the agent
//!   worked at its last check: it shows as before, with the failure, until
//!   FAILS_TO_SHOW in a row;
//! - one with evidence (it ended before answering, printed why, is gone,
//!   lacks its runtime, the machine is out of processes) shows at once;
//! - an answer shows at once, and the failures in a row start again from
//!   none;
//! - each failed check and each change of what shows is logged, with why;
//! - the last failure (why, when, how many in a row) goes with the agent's
//!   status (AgentStatus.last_failure).

use std::time::SystemTime;

use aide_proto::aide::machine::v1::AgentCheckFailure;
use aide_provider::{Info, Problem};
use buffa::{EnumValue, MessageField};

use crate::Machine;
use crate::checks::timestamp;
use crate::machine::Core;

/// `failsToShow`: how many checks in a row with no answer show an agent
/// that worked as not answering.
pub(crate) const FAILS_TO_SHOW: u32 = 3;

/// `checkRun`: the checks of an agent that failed in a row, for the
/// account they ran under (key).
#[derive(Clone, Debug, Default)]
pub(crate) struct CheckRun {
    pub(crate) key: String,
    pub(crate) fails: u32,
    pub(crate) at: Option<SystemTime>,
    pub(crate) why: String,
    pub(crate) problem: Problem,
}

/// `problemKey`: p as the log and the status name it ("timed_out").
pub(crate) fn problem_key(p: Problem) -> &'static str {
    match p {
        Problem::None => "none",
        Problem::NotFound => "not_found",
        Problem::AppWithoutCli => "app_without_cli",
        Problem::NoProcesses => "no_processes",
        Problem::TimedOut => "timed_out",
        Problem::MissingRuntime => "missing_runtime",
        Problem::Failed => "failed",
    }
}

impl Machine {
    /// `steadied`: what shows of agent's check that found info, for the
    /// account of key (the agent's name before M4.2's accounts): info, or
    /// what showed before while a failure is held. on_purpose: the owner
    /// asked for the check (only logged).
    pub(crate) fn steadied(&self, name: &str, key: &str, info: Info, on_purpose: bool) -> Info {
        let now = SystemTime::now();
        let mut c = self.mu.lock().unwrap();
        let prev = c.infos.get(name).cloned();
        let r = c.runs.entry(name.to_string()).or_default();
        if r.key != key {
            *r = CheckRun { key: key.into(), ..Default::default() };
        }
        let on = on_purpose.to_string();
        let fails = r.fails.to_string();
        if info.available {
            match &prev {
                Some(p) if !p.available && p.problem != Problem::None => self.info(
                    "agent status changed",
                    &[
                        ("agent", name.into()),
                        ("available", "true".into()),
                        ("was", problem_key(p.problem).into()),
                        ("was_why", p.detail.clone()),
                        ("failed_in_a_row", fails),
                        ("on_purpose", on),
                        ("version", info.version.clone()),
                    ],
                ),
                _ if r.fails > 0 => self.info(
                    "agent answered its check again",
                    &[("agent", name.into()), ("failed_in_a_row", fails), ("on_purpose", on)],
                ),
                _ => {}
            }
            *r = CheckRun { key: key.into(), ..Default::default() };
            return info;
        }
        if info.problem == Problem::NotFound && prev.as_ref().is_none_or(|p| p.problem == Problem::NotFound) {
            return info; // not installed, as before: no failure of a check
        }
        let why = if info.detail.is_empty() { problem_key(info.problem).to_string() } else { info.detail.clone() };
        r.fails += 1;
        r.at = Some(now);
        r.why = why.clone();
        r.problem = info.problem;
        let fails = r.fails.to_string();
        let soft = info.problem == Problem::TimedOut;
        let worked = prev.as_ref().is_some_and(|p| p.available);
        if worked && soft && r.fails < FAILS_TO_SHOW {
            self.warn(
                "agent check failed; still shown as it was",
                &[
                    ("agent", name.into()),
                    ("problem", problem_key(info.problem).into()),
                    ("why", why),
                    ("failed_in_a_row", fails),
                    ("shows_after", FAILS_TO_SHOW.to_string()),
                    ("on_purpose", on),
                ],
            );
            return prev.unwrap_or_default();
        }
        if worked {
            let because = if soft { "no answer in a row" } else { "evidence" };
            self.warn(
                "agent status changed",
                &[
                    ("agent", name.into()),
                    ("available", "false".into()),
                    ("problem", problem_key(info.problem).into()),
                    ("why", why),
                    ("failed_in_a_row", fails),
                    ("because", because.into()),
                    ("on_purpose", on),
                ],
            );
        } else if prev.as_ref().is_none_or(|p| p.problem != info.problem || p.detail != info.detail) {
            self.warn(
                "agent check failed",
                &[
                    ("agent", name.into()),
                    ("problem", problem_key(info.problem).into()),
                    ("why", why),
                    ("failed_in_a_row", fails),
                    ("on_purpose", on),
                ],
            );
        }
        info
    }
}

/// `checkFailureLocked`: the last failed check of agent while it counts
/// (no check has answered since); none otherwise. c is the machine's
/// locked state.
pub(crate) fn check_failure_locked(c: &Core, agent: &str) -> Option<AgentCheckFailure> {
    let r = c.runs.get(agent).filter(|r| r.fails > 0)?;
    Some(AgentCheckFailure {
        reason: r.why.clone(),
        at: r.at.map(timestamp).map(MessageField::some).unwrap_or_default(),
        in_a_row: r.fails,
        problem: EnumValue::from(r.problem.code()),
        held: c.infos.get(agent).is_some_and(|i| i.available),
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use aide_proto::aide::machine::v1::AgentProblem;

    use super::*;
    use crate::machine::{Config, Providers};

    /// `scripted`: a coding agent whose checks find what next says.
    struct Scripted(Mutex<Info>);

    #[async_trait::async_trait]
    impl aide_provider::Provider for Scripted {
        fn name(&self) -> String {
            "antigravity".into()
        }
        async fn discover(&self, _c: aide_provider::Check) -> Info {
            self.0.lock().unwrap().clone()
        }
        async fn start(&self, _spec: aide_provider::StartSpec) -> Result<aide_provider::Started, aide_provider::Error> {
            panic!("not started in these tests")
        }
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
    }

    /// TestOneCheckAloneDoesNotDecide: one check with no answer does not
    /// show an agent that worked as not answering, nor refuse its sessions
    /// (工单 #201): a few in a row do, each logged with why, and the status
    /// says what it rests on. A check that ends with evidence shows at
    /// once; an answer shows at once, and the count starts again.
    #[tokio::test]
    async fn one_check_alone_does_not_decide() {
        let ok = Info {
            name: "antigravity".into(),
            available: true,
            version: "1.2.3".into(),
            login_unconfirmed: true,
            ..Default::default()
        };
        let silent = Info {
            name: "antigravity".into(),
            problem: Problem::TimedOut,
            detail: "no answer to ACP's handshake within 45s".into(),
            ..Default::default()
        };
        let p = Arc::new(Scripted(Mutex::new(ok.clone())));
        let logs = Arc::new(Mutex::new(String::new()));
        let l2 = logs.clone();
        let mut ps = Providers::new();
        ps.insert("antigravity".into(), p.clone());
        let dir = tempfile::tempdir().unwrap();
        let n = Machine::open_for_test(Config {
            data_dir: dir.path().to_path_buf(),
            log: Some(Arc::new(move |_lvl: &str, msg: &str, args: &[(&str, String)]| {
                let mut l = l2.lock().unwrap();
                l.push_str(msg);
                for (k, v) in args {
                    l.push_str(&format!(" {k}={v}"));
                }
                l.push('\n');
            })),
            providers: ps,
            ..Default::default()
        })
        .unwrap()
        .shared();
        let take = || std::mem::take(&mut *logs.lock().unwrap());
        let set = |i: &Info| *p.0.lock().unwrap() = i.clone();
        let check = || {
            let n = n.clone();
            async move {
                crate::wait_checked(n.check_agents(true, std::time::Duration::ZERO)).await;
                n.status().agents.into_iter().find(|a| a.name == "antigravity").unwrap()
            }
        };
        let a = check().await;
        assert!(a.available && a.last_failure.is_unset(), "first check: {a:?}");
        take();

        set(&silent);
        for i in 1..FAILS_TO_SHOW {
            let a = check().await;
            assert!(a.available && a.version == "1.2.3", "no answer {i} time(s) shows it unavailable: {a:?}");
            let f = a.last_failure.as_option().expect("a held failure");
            assert!(
                f.held
                    && f.in_a_row == i
                    && f.reason == silent.detail
                    && f.at.is_set()
                    && f.problem == AgentProblem::AGENT_PROBLEM_TIMED_OUT,
                "held failure {i}: {f:?}"
            );
            assert!(n.provider_info("antigravity").await.available, "a session refused on a held failure");
            let l = take();
            assert!(
                l.contains("agent check failed; still shown as it was") && l.contains(&format!("failed_in_a_row={i}")),
                "held failure {i} not logged:\n{l}"
            );
        }
        let a = check().await;
        assert!(
            !a.available
                && a.problem == AgentProblem::AGENT_PROBLEM_TIMED_OUT
                && a.last_failure.as_option().is_some_and(|f| !f.held && f.in_a_row == FAILS_TO_SHOW),
            "no answer {FAILS_TO_SHOW} times in a row: {a:?}"
        );
        let l = take();
        assert!(
            l.contains("agent status changed") && l.contains("available=false") && l.contains("no answer to ACP"),
            "the change not logged with why:\n{l}"
        );

        // It answers: shown at once, and logged.
        set(&ok);
        let a = check().await;
        assert!(a.available && a.last_failure.is_unset(), "answered again: {a:?}");
        let l = take();
        assert!(
            l.contains("agent status changed") && l.contains("available=true") && l.contains("was=timed_out"),
            "the recovery not logged:\n{l}"
        );

        // One with no answer, then one that answers: nothing changed.
        set(&silent);
        check().await;
        set(&ok);
        let a = check().await;
        assert!(a.available && a.last_failure.is_unset(), "after one held failure: {a:?}");
        let l = take();
        assert!(
            !l.contains("agent status changed") && l.contains("agent answered its check again"),
            "a held failure and an answer:\n{l}"
        );

        // Evidence shows at once: it ended before answering, saying why.
        set(&Info {
            name: "antigravity".into(),
            problem: Problem::Failed,
            detail: "initialize: it ended before answering (exit status 1); it printed: cannot open its database"
                .into(),
            ..Default::default()
        });
        let a = check().await;
        let f = a.last_failure.as_option().cloned().unwrap_or_default();
        assert!(
            !a.available
                && a.last_failure.is_set()
                && !f.held
                && f.in_a_row == 1
                && f.reason.contains("cannot open its database"),
            "a failure with evidence: {a:?}"
        );
        let l = take();
        assert!(l.contains("agent status changed") && l.contains("because=evidence"), "the change not logged:\n{l}");
        n.close();
    }
}
