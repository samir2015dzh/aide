//! `automationruns.go`: an automation's run history (工单 #275): every
//! run, as it went (started, failed to start, missed, skipped or
//! deferred), and once its session's turn ended, how. Kept per automation
//! in the machine's store, newest first: the last AUTOMATION_RUNS_FOR, at
//! most AUTOMATION_RUNS_KEPT runs, whichever is fewer.

use std::collections::HashMap;
use std::time::{Duration, SystemTime};

use aide_proto::aide::machine::v1::automation_run::Outcome;
use aide_proto::aide::machine::v1::{AutomationRun, ListAutomationRunsResponse};
use aide_proto::aide::session::v1::__buffa::oneof::session_event::Kind;
use aide_proto::aide::session::v1::{Failure, FailureKind, SessionEvent};
use buffa::MessageField;
use connectrpc::ErrorCode;

use crate::sessions::NoticeSession;
use crate::{Machine, Result, cerr};

const AUTOMATION_RUNS_PREFIX: &str = "automation_runs/";
/// `automationRunsKept`.
pub(crate) const AUTOMATION_RUNS_KEPT: usize = 200;
/// `automationRunsFor`.
const AUTOMATION_RUNS_FOR: Duration = Duration::from_secs(90 * 24 * 3600);

/// `automationRunsKey`.
pub(crate) fn automation_runs_key(id: &str) -> String {
    format!("{AUTOMATION_RUNS_PREFIX}{id}")
}

/// `trimRuns`: runs (newest first) without those past what is kept.
pub(crate) fn trim_runs(mut runs: Vec<AutomationRun>, now: SystemTime) -> Vec<AutomationRun> {
    let cut = runs.iter().enumerate().position(|(i, r)| {
        i >= AUTOMATION_RUNS_KEPT
            || r.at
                .as_option()
                .and_then(|t| SystemTime::try_from(t.clone()).ok())
                .is_some_and(|at| now.duration_since(at).unwrap_or_default() > AUTOMATION_RUNS_FOR)
    });
    if let Some(i) = cut {
        runs.truncate(i);
    }
    runs
}

impl Machine {
    /// `loadRuns`: id's history, newest first.
    pub(crate) fn load_runs(&self, id: &str) -> Result<Vec<AutomationRun>> {
        let mut h = ListAutomationRunsResponse::default();
        self.st.get_proto(&automation_runs_key(id), &mut h)?;
        Ok(h.runs)
    }

    /// `keepRuns`: keeps id's history, trimmed to what is kept.
    fn keep_runs(&self, id: &str, runs: Vec<AutomationRun>) -> Result<()> {
        let runs = trim_runs(runs, self.m3_5.autos.clock());
        self.st.set_proto(&automation_runs_key(id), &ListAutomationRunsResponse { runs, ..Default::default() })
    }

    /// `addRunLocked`: adds run to id's history; autos.mu is held.
    pub(crate) fn add_run_locked(&self, id: &str, run: &AutomationRun) {
        let r = self.load_runs(id).and_then(|mut runs| {
            runs.insert(0, run.clone());
            self.keep_runs(id, runs)
        });
        if let Err(e) = r {
            self.warn("keeping an automation's run", &[("automation", id.into()), ("err", crate::go_text(&e))]);
        }
    }

    /// `automationRunEnded`: writes in the history of the automation that
    /// started session s how its turn ended, e: the newest run of that
    /// session still open. Later turns of the session (the owner's own)
    /// change nothing.
    pub(crate) fn automation_run_ended(&self, s: &NoticeSession, e: &SessionEvent) {
        if s.created_by != "owner" && s.asker != "owner" {
            return; // an automation's runs are the owner's
        }
        let f: Option<Failure> = match &e.kind {
            Some(Kind::TurnCompleted(tc)) => tc.failure.as_option().cloned(),
            _ => match &s.failure {
                Some(f) => Some(f.clone()),
                None => Some(Failure { kind: FailureKind::FAILURE_KIND_AGENT_CRASHED.into(), ..Default::default() }),
            },
        };
        let at = if e.ts.as_option().is_some() { e.ts.clone() } else { MessageField::some(SystemTime::now().into()) };
        let _g = self.m3_5.autos.mu.lock().unwrap();
        let Ok(list) = self.load_automations() else { return };
        for a in &list {
            if a.last_session_id != s.id && a.target_session_id != s.id {
                continue;
            }
            let Ok(mut runs) = self.load_runs(&a.automation_id) else { continue };
            let open = runs.iter_mut().find(|r| {
                r.session_id == s.id
                    && r.ended_at.as_option().is_none()
                    && (r.outcome == Outcome::OUTCOME_STARTED || r.outcome == Outcome::OUTCOME_DEFERRED)
            });
            let Some(r) = open else { continue };
            r.ended_at = at.clone();
            if let Some(f) = &f {
                r.failure = f.kind;
                r.failure_message = f.message.clone();
            }
            if let Err(e) = self.keep_runs(&a.automation_id, runs) {
                self.warn(
                    "keeping an automation's run",
                    &[("automation", a.automation_id.clone()), ("err", crate::go_text(&e))],
                );
            }
        }
    }

    /// `AutomationRuns`: automation id's run history, newest first; a run
    /// whose session is no longer here says so.
    pub(crate) fn automation_runs(&self, id: &str) -> Result<ListAutomationRunsResponse> {
        let runs = {
            let _g = self.m3_5.autos.mu.lock().unwrap();
            let list = self.load_automations()?;
            if !list.iter().any(|a| a.automation_id == id) {
                return Err(cerr(
                    ErrorCode::NotFound,
                    format!("no automation {} on this machine", aide_base::goquote::quote(id)),
                ));
            }
            self.load_runs(id)?
        };
        let mut runs = trim_runs(runs, self.m3_5.autos.clock());
        let mut gone: HashMap<String, bool> = HashMap::new();
        for r in &mut runs {
            if r.session_id.is_empty() {
                continue;
            }
            let g =
                *gone.entry(r.session_id.clone()).or_insert_with(|| matches!(self.st.session(&r.session_id), Ok(None)));
            r.session_gone = g;
        }
        Ok(ListAutomationRunsResponse { runs, ..Default::default() })
    }
}
