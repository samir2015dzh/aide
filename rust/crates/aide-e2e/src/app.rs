//! What the tests do with the app over and over: short names for a few of
//! LocalService's calls.

use std::fmt::Debug;
use std::time::Duration;

use aide_proto::aide::local::v1 as lv1;
use aide_proto::aide::session::v1 as sv1;
use connectrpc::{ConnectError, ErrorCode};

use crate::local::Local;
use crate::testing::{OrFatal, T};

impl Local {
    /// The same, its calls failing when they take longer than a time.
    pub fn within(&self, limit: Duration) -> Local {
        let mut l = self.clone();
        let config = l.client.config().clone().with_default_timeout(limit);
        *l.client.config_mut() = config;
        l
    }

    #[track_caller]
    pub fn status(&self, t: &T) -> lv1::GetStatusResponse {
        self.get_status(Default::default()).or_fatal(t, "status")
    }

    /// The machine id as it is listed now.
    pub fn machine(&self, id: &str) -> Option<lv1::Machine> {
        let all = self.list_machines(Default::default()).ok()?.machines;
        all.into_iter().find(|m| m.machine_id == id)
    }

    /// Whether the machine called name is listed as online.
    pub fn online(&self, name: &str) -> bool {
        let all = self.list_machines(Default::default()).unwrap_or_default().machines;
        all.iter().any(|m| m.machine_name == name && m.online)
    }

    /// The session's events, the first 1000; none while it can't say.
    pub fn session_events(&self, id: &str) -> Vec<sv1::SessionEvent> {
        let req = lv1::ListSessionEventsRequest { session_id: id.into(), limit: 1000, ..Default::default() };
        self.list_session_events(req).unwrap_or_default().events
    }

    pub fn start(&self, machine_id: &str, s: sv1::StartSessionRequest) -> Result<sv1::Session, ConnectError> {
        let req = lv1::StartSessionRequest { machine_id: machine_id.into(), session: s.into(), ..Default::default() };
        self.start_session(req).map(|r| r.session.into_option().unwrap_or_default())
    }

    pub fn send(&self, id: &str, text: &str) -> Result<(), ConnectError> {
        let req = lv1::SendMessageRequest { session_id: id.into(), text: text.into(), ..Default::default() };
        self.send_message(req).map(drop)
    }

    /// Answers the first item of a session's question with one option.
    pub fn answer(&self, id: &str, q: &sv1::Question, option: &str) -> Result<(), ConnectError> {
        let item_id = q.items.first().map(|i| i.id.clone()).unwrap_or_default();
        let req = lv1::AnswerQuestionRequest {
            session_id: id.into(),
            question_id: q.question_id.clone(),
            answers: vec![sv1::Answer { item_id, selected: vec![option.into()], ..Default::default() }],
            ..Default::default()
        };
        self.answer_question(req).map(drop)
    }

    pub fn new_project(&self, machine_id: &str, project_id: &str, path: &str) -> Result<(), ConnectError> {
        let req = lv1::AddProjectRequest {
            machine_id: machine_id.into(),
            project_id: project_id.into(),
            path: path.into(),
            ..Default::default()
        };
        self.add_project(req).map(drop)
    }
}

/// What the app asks for to start a session in a project.
pub fn in_project(project_id: &str, agent: &str, prompt: &str) -> sv1::StartSessionRequest {
    sv1::StartSessionRequest {
        project_id: project_id.into(),
        agent: agent.into(),
        prompt: prompt.into(),
        ..Default::default()
    }
}

/// Fails the test unless r was refused with code, in words that have says.
#[track_caller]
pub fn refused<V: Debug>(t: &T, what: &str, r: Result<V, ConnectError>, code: ErrorCode, says: &str) {
    if !r.as_ref().is_err_and(|e| e.code == code && e.message.as_deref().unwrap_or("").contains(says)) {
        t.fatal(format_args!("{what}: {r:?}, want {code:?} with {says:?}"));
    }
}
