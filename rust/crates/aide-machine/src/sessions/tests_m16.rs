//! M1.6's tests: turns that run, with aide-provider's fake agent
//! (resume, crash, stall, liveness, refused resume,
//! start failures, overflow, idle processes and follow-ups; retry_test,
//! retrystop_test, preparestop_test, draft_test, drafts_test, shown_test,
//! batch273_test's expected outputs), and M3.4's that need git worktrees
//! and snapshots (TestResumeMissingWorktree, diffpage_test's offset).

use std::sync::Mutex as StdMutex;
use std::sync::atomic::Ordering as AtomicOrdering;
use std::time::{Duration, Instant};

use aide_proto::aide::session::v1::{
    AgentDraft, Attachment, GetDiffRequest, MarkSessionSeenRequest, ReadAttachmentRequest, SetSessionDraftRequest,
    SetSessionLaterRequest, StartSessionRequest, StreamEventsRequest, TurnCompleted,
};

use super::*;
use crate::machine::{Config, Providers};
use crate::store::Project;

/// `recorder`: the fake agent, remembering every start; its starts can be
/// held, fail, or hang until they are cut short (Go's recorder and
/// startTrouble).
#[derive(Default)]
pub(crate) struct Recorder {
    starts: StdMutex<Vec<aide_provider::StartSpec>>,
    trouble: StdMutex<Trouble>,
    held: StdMutex<Option<tokio::sync::watch::Receiver<bool>>>,
}

#[derive(Default)]
struct Trouble {
    fails: usize,
    err: Option<aide_provider::Error>,
    hang: bool,
}

impl Recorder {
    pub(crate) fn count(&self) -> usize {
        self.starts.lock().unwrap().len()
    }

    pub(crate) fn spec(&self, i: isize) -> aide_provider::StartSpec {
        let s = self.starts.lock().unwrap();
        let i = if i < 0 { s.len() as isize + i } else { i } as usize;
        s[i].clone()
    }

    /// `set`: its next fails starts fail with err; while hang, a start
    /// waits until it is cut short.
    fn set(&self, fails: usize, err: Option<aide_provider::Error>, hang: bool) {
        *self.trouble.lock().unwrap() = Trouble { fails, err, hang };
    }

    /// `hold`: the starts from now on wait until the sender says true.
    fn hold(&self) -> tokio::sync::watch::Sender<bool> {
        let (tx, rx) = tokio::sync::watch::channel(false);
        *self.held.lock().unwrap() = Some(rx);
        tx
    }
}

#[async_trait::async_trait]
impl aide_provider::Provider for Recorder {
    fn name(&self) -> String {
        "fake".into()
    }
    async fn discover(&self, c: aide_provider::Check) -> aide_provider::Info {
        aide_provider::fake::Provider.discover(c).await
    }
    async fn start(
        &self,
        spec: aide_provider::StartSpec,
    ) -> std::result::Result<aide_provider::Started, aide_provider::Error> {
        let (fail, hang) = {
            let mut t = self.trouble.lock().unwrap();
            let fail = if t.fails > 0 {
                t.fails -= 1;
                t.err.clone()
            } else {
                None
            };
            (fail, t.hang)
        };
        if let Some(e) = fail {
            return Err(e);
        }
        if hang {
            // Until prepare cuts the start short (drops this future).
            std::future::pending::<()>().await;
        }
        self.starts.lock().unwrap().push(spec.clone());
        let held = self.held.lock().unwrap().clone();
        if let Some(mut h) = held {
            let _ = h.wait_for(|v| *v).await;
        }
        aide_provider::fake::Provider.start(spec).await
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// `brokenProvider`: an agent that is not logged in.
struct Broken;

#[async_trait::async_trait]
impl aide_provider::Provider for Broken {
    fn name(&self) -> String {
        "broken".into()
    }
    async fn discover(&self, c: aide_provider::Check) -> aide_provider::Info {
        aide_provider::fake::Provider.discover(c).await
    }
    async fn start(
        &self,
        _spec: aide_provider::StartSpec,
    ) -> std::result::Result<aide_provider::Started, aide_provider::Error> {
        Err(aide_provider::fail(FailureKind::FAILURE_KIND_AUTH, "Not logged in · Please run /login"))
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

pub(crate) struct Harness {
    _dir: tempfile::TempDir,
    pub(crate) n: Arc<Machine>,
    rec: Arc<Recorder>,
    pub(crate) p: Principal,
    stop: tokio_util::sync::CancellationToken,
    /// The last stored event when a message was sent: wait looks only at
    /// statuses after it (the previous turn's idle is stale).
    mark: StdMutex<HashMap<String, u64>>,
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.stop.cancel();
        self.n.close();
    }
}

const BIG: Duration = Duration::from_secs(3600);

fn limits(f: impl FnOnce(&mut Limits)) -> Limits {
    let mut l = Limits::default_limits();
    f(&mut l);
    l
}

/// `newHarness`: a machine with the fake agent (and extra ones), project
/// "demo", the janitor every 20 ms.
pub(crate) fn harness_with(lim: Limits, extra: Vec<(&str, Arc<dyn aide_provider::Provider>)>) -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let rec = Arc::new(Recorder::default());
    let (n, stop) = open_at(dir.path(), lim, rec.clone(), extra);
    let demo = dir.path().join("demo");
    crate::workspace::tests::test_repo_at(&demo, &[]);
    n.st.put_project(&Project {
        id: "demo".into(),
        path: demo.to_string_lossy().into_owned(),
        default_base_ref: "HEAD".into(),
        ..Default::default()
    })
    .unwrap();
    Harness { _dir: dir, n, rec, p: test_client(), stop, mark: StdMutex::new(HashMap::new()) }
}

/// `openAt`: a machine on dir's store with the fake agent (rec) and extra
/// ones, its janitor every 20 ms until the token is cancelled.
fn open_at(
    dir: &std::path::Path,
    mut lim: Limits,
    rec: Arc<Recorder>,
    extra: Vec<(&str, Arc<dyn aide_provider::Provider>)>,
) -> (Arc<Machine>, tokio_util::sync::CancellationToken) {
    if lim.idle_process_ttl.is_zero() {
        lim.idle_process_ttl = BIG;
    }
    let mut ps = Providers::new();
    ps.insert("fake".into(), rec);
    for (k, v) in extra {
        ps.insert(k.into(), v);
    }
    let n = Machine::open_for_test(Config {
        data_dir: dir.to_path_buf(),
        log: Some(Arc::new(|_, _, _| {})),
        providers: ps,
        limits: lim,
        ..Default::default()
    })
    .unwrap()
    .shared();
    *n.sessions.janitor_every.lock().unwrap() = Duration::from_millis(20);
    let stop = tokio_util::sync::CancellationToken::new();
    tokio::spawn(n.sessions.clone().janitor(stop.clone()));
    (n, stop)
}

/// `testClient`: a client allowed everything.
fn test_client() -> Principal {
    let g = aide_identity::pb::Grant {
        grant_id: "g_test".into(),
        client_id: "c_test".into(),
        machine_ids: vec!["*".into()],
        project_ids: vec!["*".into()],
        agents: vec!["*".into()],
        ..Default::default()
    };
    Principal::client("c_test", g)
}

fn harness(lim: Limits) -> Harness {
    harness_with(lim, Vec::new())
}

fn status_of(e: &SessionEvent) -> Option<EnumValue<SessionStatus>> {
    match &e.kind {
        Some(Kind::Status(s)) => Some(s.status),
        _ => None,
    }
}

fn turn_of(e: &SessionEvent) -> Option<&TurnCompleted> {
    match &e.kind {
        Some(Kind::TurnCompleted(t)) => Some(t),
        _ => None,
    }
}

fn error_of(e: &SessionEvent) -> Option<&ErrorEvent> {
    match &e.kind {
        Some(Kind::Error(x)) => Some(x),
        _ => None,
    }
}

/// Waits until ok says true, failing with what after 30 s.
pub(crate) async fn wait_for(what: &str, mut ok: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !ok() {
        assert!(Instant::now() < deadline, "waiting for {what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// The owner puts a session off until a while from now.
fn put_off(n: &Machine, id: &str, by: Duration) {
    let until = MessageField::some((SystemTime::now() + by).into());
    let req = SetSessionLaterRequest { session_id: id.into(), until, ..Default::default() };
    n.sessions.set_later(&Principal::owner(), &req).unwrap();
}

impl Harness {
    /// agent's row, as the owner sees it now.
    pub(super) fn agent_row(&self, agent: &str) -> aide_proto::aide::machine::v1::AgentStatus {
        self.n.status().agents.into_iter().find(|a| a.name == agent).unwrap_or_default()
    }

    /// `agentRunning`: the session's agent process is still kept.
    fn agent_running(&self, id: &str) -> bool {
        self.s().live(id).unwrap().mu.lock().unwrap().sess.is_some()
    }

    fn s(&self) -> &Sessions {
        &self.n.sessions
    }

    pub(crate) async fn start_agent(&self, agent: &str, prompt: &str) -> String {
        let req = StartSessionRequest {
            project_id: "demo".into(),
            agent: agent.into(),
            prompt: prompt.into(),
            ..Default::default()
        };
        self.s().start(&self.p, &req).await.unwrap().session_id
    }

    async fn start(&self, prompt: &str) -> String {
        self.start_agent("fake", prompt).await
    }

    async fn send(&self, id: &str, text: &str) {
        let at = self.events(id).last().map_or(0, |e| e.seq);
        self.mark.lock().unwrap().insert(id.into(), at);
        self.s().send(&self.p, id, text, &[]).await.unwrap();
    }

    /// The stored events (Stream's replay).
    fn events(&self, id: &str) -> Vec<SessionEvent> {
        self.n.st.events(id, 0, 1_000_000).unwrap()
    }

    fn dump(&self, id: &str) -> String {
        self.events(id).iter().map(|e| format!("{e:?}\n")).collect()
    }

    /// `lastStatus`: the last stored status after the mark.
    fn last_status(&self, id: &str) -> EnumValue<SessionStatus> {
        let mark = self.mark.lock().unwrap().get(id).copied().unwrap_or(0);
        let mut st = EnumValue::from(0);
        for e in self.events(id) {
            if let Some(s) = status_of(&e).filter(|_| e.seq > mark) {
                st = s;
            }
        }
        st
    }

    /// `wait`: the session once it reaches status, and its events are
    /// stored.
    async fn wait(&self, id: &str, status: SessionStatus) -> Session {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let sess = self.s().get(&self.p, id).unwrap();
            if sess.status == status && self.last_status(id) == status {
                return sess;
            }
            assert!(
                Instant::now() < deadline,
                "session is {:?}, waiting for {status:?}; events:\n{}",
                sess.status,
                self.dump(id)
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    fn last_turn(&self, id: &str) -> TurnCompleted {
        self.events(id)
            .iter()
            .rev()
            .find_map(turn_of)
            .cloned()
            .unwrap_or_else(|| panic!("no completed turn:\n{}", self.dump(id)))
    }

    /// `stopProcess`: the session's agent process stops, as the idle TTL
    /// does.
    async fn stop_process(&self, id: &str) {
        let l = self.s().live(id).unwrap();
        let ps = l.mu.lock().unwrap().sess.take();
        if let Some(ps) = ps {
            let _ = ps.close().await;
        }
    }

    fn retry_notes(&self, id: &str) -> Vec<String> {
        self.events(id)
            .iter()
            .filter_map(error_of)
            .filter(|x| x.message.contains("retrying in"))
            .map(|x| x.message.clone())
            .collect()
    }

    fn count(&self, id: &str, is: impl Fn(&SessionEvent) -> bool) -> usize {
        self.events(id).iter().filter(|e| is(e)).count()
    }

    /// `saidAll`: what the agent said, in order.
    fn said_all(&self, id: &str) -> Vec<String> {
        self.events(id)
            .iter()
            .filter_map(|e| match &e.kind {
                Some(Kind::AgentMessage(m)) => Some(m.text.clone()),
                _ => None,
            })
            .collect()
    }

    async fn wait_retry(&self, id: &str) {
        wait_for("a retry note", || !self.retry_notes(id).is_empty()).await;
        assert_eq!(self.last_status(id), RUNNING, "waiting to retry");
    }
}

fn is_turn_started(e: &SessionEvent) -> bool {
    matches!(e.kind, Some(Kind::TurnStarted(_)))
}

fn is_turn_completed(e: &SessionEvent) -> bool {
    matches!(e.kind, Some(Kind::TurnCompleted(_)))
}

fn kind_of<P: buffa::ProtoBox<aide_proto::aide::session::v1::Failure>>(
    f: &MessageField<aide_proto::aide::session::v1::Failure, P>,
) -> FailureKind {
    f.as_option().and_then(|f| f.kind.as_known()).unwrap_or(FailureKind::FAILURE_KIND_UNSPECIFIED)
}

fn message_of<P: buffa::ProtoBox<aide_proto::aide::session::v1::Failure>>(
    f: &MessageField<aide_proto::aide::session::v1::Failure, P>,
) -> String {
    f.as_option().map(|f| f.message.clone()).unwrap_or_default()
}

/// TestCrashMidTurnIsResumable: a crash in the middle of a turn keeps the
/// session; the next message resumes the same provider session.
#[tokio::test]
async fn crash_mid_turn_is_resumable() {
    let h = harness(Limits::default_limits());
    let id = h.start("say one").await;
    let r#ref = h.wait(&id, IDLE).await.provider_session_ref;
    h.send(&id, "write half.txt partial work\ncrash").await;
    let sess = h.wait(&id, CRASHED).await;
    let tc = h.last_turn(&id);
    assert!(
        tc.is_error
            && kind_of(&tc.failure) == FailureKind::FAILURE_KIND_AGENT_CRASHED
            && tc.failure.as_option().unwrap().retryable
            && tc.turn == 2,
        "turn: {tc:?}"
    );
    assert_eq!(kind_of(&sess.progress.as_option().unwrap().last_failure), FailureKind::FAILURE_KIND_AGENT_CRASHED);
    h.send(&id, "resumed").await;
    let sess = h.wait(&id, IDLE).await;
    assert_eq!(h.last_turn(&id).result, format!("resumed: {}", r#ref));
    assert!(sess.progress.as_option().unwrap().last_failure.is_unset(), "a successful turn clears the failure");
}

/// TestStalledTurnIsStopped.
#[tokio::test]
async fn stalled_turn_is_stopped() {
    let h = harness(Limits {
        first_output_timeout: BIG,
        idle_timeout: Duration::from_millis(300),
        tool_timeout: BIG,
        ..Default::default()
    });
    let id = h.start("say working\nhang").await;
    h.wait(&id, CRASHED).await;
    let tc = h.last_turn(&id);
    assert!(
        kind_of(&tc.failure) == FailureKind::FAILURE_KIND_STALLED
            && message_of(&tc.failure).contains("no output from the agent"),
        "turn: {tc:?}"
    );
    h.send(&id, "say back").await;
    h.wait(&id, IDLE).await;
    assert_eq!(h.last_turn(&id).result, "back", "session did not continue after a stall");
}

/// TestRetryingAgentIsStoppedAsItsError: an agent that keeps retrying
/// makes no progress: it is stopped after the idle window, reported as
/// what it was stuck on.
#[tokio::test]
async fn retrying_agent_is_stopped_as_its_error() {
    let h = harness(Limits {
        first_output_timeout: BIG,
        idle_timeout: Duration::from_millis(400),
        tool_timeout: BIG,
        ..Default::default()
    });
    let id = h
        .start(
            "say working\nretry-forever Reconnecting... waiting for network: Connection failed: error sending request",
        )
        .await;
    h.wait(&id, CRASHED).await;
    let tc = h.last_turn(&id);
    let m = message_of(&tc.failure);
    assert!(
        kind_of(&tc.failure) == FailureKind::FAILURE_KIND_NETWORK
            && tc.failure.as_option().unwrap().retryable
            && m.contains("no output from the agent")
            && m.contains("waiting for network"),
        "turn: {tc:?}"
    );
}

/// TestLivenessWindows: a silent tool gets the tool window, not the idle
/// window; output that is not an event (thinking) counts as progress too.
#[tokio::test]
async fn liveness_windows() {
    let ms = Duration::from_millis;
    let h = harness(Limits { first_output_timeout: BIG, idle_timeout: ms(300), ..Default::default() });
    let id = h.start("tool-sleep 1s\nchatter 1s\nsay done").await;
    h.wait(&id, IDLE).await;
    let tc = h.last_turn(&id);
    assert!(!tc.is_error && tc.result == "done", "turn: {tc:?}");

    let h =
        harness(Limits { first_output_timeout: BIG, idle_timeout: BIG, tool_timeout: ms(300), ..Default::default() });
    let id = h.start("tool-sleep 30s").await;
    h.wait(&id, CRASHED).await;
    let tc = h.last_turn(&id);
    assert!(
        kind_of(&tc.failure) == FailureKind::FAILURE_KIND_STALLED
            && message_of(&tc.failure).contains("while running Bash: sleep 30s"),
        "turn: {tc:?}"
    );

    let h =
        harness(Limits { first_output_timeout: ms(300), idle_timeout: BIG, tool_timeout: BIG, ..Default::default() });
    let id = h.start("hang").await;
    h.wait(&id, CRASHED).await;
    let tc = h.last_turn(&id);
    assert!(message_of(&tc.failure).contains("after starting"), "turn: {tc:?}");

    let h = harness(Limits {
        first_output_timeout: BIG,
        idle_timeout: BIG,
        tool_timeout: BIG,
        turn_timeout: ms(300),
        ..Default::default()
    });
    let id = h.start("chatter 30s").await;
    h.wait(&id, CRASHED).await;
    let tc = h.last_turn(&id);
    assert_eq!(kind_of(&tc.failure), FailureKind::FAILURE_KIND_TIMEOUT, "turn: {tc:?}");
    assert_eq!(message_of(&tc.failure), "the turn exceeded the 300ms limit");
}

/// TestRefusedResumeInTurnRestartsFresh: a missing transcript reported in
/// the first turn of the resumed process: the turn re-runs once in a fresh
/// provider session, told that the earlier conversation is lost.
#[tokio::test]
async fn refused_resume_in_turn_restarts_fresh() {
    let h = harness(Limits::default_limits());
    let id = h.start("say one").await;
    let r#ref = h.wait(&id, IDLE).await.provider_session_ref;
    h.stop_process(&id).await;
    h.send(&id, "refuse-resume\nnotice\nresumed").await;
    let sess = h.wait(&id, IDLE).await;
    let tc = h.last_turn(&id);
    assert!(!tc.is_error && tc.turn == 2 && tc.result == "resumed: ", "turn: {tc:?}\n{}", h.dump(&id));
    assert_eq!(h.rec.count(), 3);
    assert_eq!(h.rec.spec(1).resume_ref, r#ref);
    assert_eq!(h.rec.spec(2).resume_ref, "");
    assert_eq!(h.rec.spec(2).prompt.matches("[Aide] The earlier conversation").count(), 1);
    assert!(!sess.provider_session_ref.is_empty() && sess.provider_session_ref != r#ref);
    let starts = h.count(&id, is_turn_started);
    let notes =
        h.count(&id, |e| error_of(e).is_some_and(|x| kind_of(&x.failure) == FailureKind::FAILURE_KIND_RESUME_REJECTED));
    assert!(starts == 2 && notes == 1, "turn starts {starts}, refused-resume notes {notes}:\n{}", h.dump(&id));
}

/// TestRefusedResumeAtStartRestartsFresh: Codex and ACP refuse the resume
/// as the process starts.
#[tokio::test]
async fn refused_resume_at_start_restarts_fresh() {
    let h = harness(Limits::default_limits());
    let id = h.start("say one").await;
    h.wait(&id, IDLE).await;
    h.stop_process(&id).await;
    h.send(&id, "resume-start-reject\nnotice").await;
    h.wait(&id, IDLE).await;
    assert_eq!(h.last_turn(&id).result, "notice: yes");
}

/// TestResumeErrorKeepsSession: any other resume failure (login, network)
/// keeps the provider session for a later message.
#[tokio::test]
async fn resume_error_keeps_session() {
    let p = Arc::new(Recorder::default());
    let h = harness_with(Limits::default_limits(), vec![("flaky", p.clone())]);
    let id = h.start_agent("flaky", "say one").await;
    let r#ref = h.wait(&id, IDLE).await.provider_session_ref;
    h.stop_process(&id).await;
    p.set(1, Some(aide_provider::Error::new("API Error: 401 Invalid authentication credentials")), false);
    h.send(&id, "say two").await;
    let sess = h.wait(&id, CRASHED).await;
    assert_eq!(kind_of(&sess.progress.as_option().unwrap().last_failure), FailureKind::FAILURE_KIND_AUTH);
    assert_eq!(sess.provider_session_ref, r#ref);
    h.send(&id, "resumed").await;
    h.wait(&id, IDLE).await;
    assert_eq!(h.last_turn(&id).result, format!("resumed: {}", r#ref));
    assert_eq!(p.spec(-1).prompt, "say two\n\nresumed");
}

/// TestStartFailureKeepsPrompt.
#[tokio::test]
async fn start_failure_keeps_prompt() {
    let p = Arc::new(Recorder::default());
    p.set(1, Some(aide_provider::Error::new("codex initialize: codex exited: exit status 1")), false);
    let h = harness_with(Limits::default_limits(), vec![("flaky", p.clone())]);
    let id = h.start_agent("flaky", "say one").await;
    let f = h.wait(&id, CRASHED).await.progress.as_option().unwrap().last_failure.clone();
    assert_eq!(kind_of(&f), FailureKind::FAILURE_KIND_START_FAILED, "failure: {f:?}");
    h.send(&id, "say two").await;
    h.wait(&id, IDLE).await;
    assert_eq!(p.spec(-1).prompt, "say one\n\nsay two");
    assert_eq!(h.said_all(&id).join(","), "one,two", "{}", h.dump(&id));
}

/// TestStalledStartStops: a start that takes too long is stopped by the
/// watchdog, as stalled, and keeps the prompt for the next message.
#[tokio::test]
async fn stalled_start_stops() {
    let p = Arc::new(Recorder::default());
    p.set(0, None, true);
    let h = harness_with(limits(|l| l.start_timeout = Duration::from_secs(3)), vec![("flaky", p.clone())]);
    let id = h.start_agent("flaky", "say one").await;
    let f = h.wait(&id, CRASHED).await.progress.as_option().unwrap().last_failure.clone();
    assert!(
        kind_of(&f) == FailureKind::FAILURE_KIND_STALLED && message_of(&f).contains("did not finish starting in 3s"),
        "failure: {f:?}"
    );
    p.set(0, None, false);
    h.send(&id, "say two").await;
    h.wait(&id, IDLE).await;
    assert_eq!(p.spec(-1).prompt, "say one\n\nsay two");
}

/// TestInterruptStopsStart: interrupting a start that takes long stops it
/// at once; what it was to run never runs.
#[tokio::test]
async fn interrupt_stops_start() {
    let p = Arc::new(Recorder::default());
    p.set(0, None, true);
    let h = harness_with(Limits::default_limits(), vec![("flaky", p.clone())]);
    let id = h.start_agent("flaky", "say one").await;
    h.wait(&id, PREPARING).await;
    let at = h.events(&id).last().map_or(0, |e| e.seq);
    h.mark.lock().unwrap().insert(id.clone(), at);
    let t = Instant::now();
    h.s().interrupt_session(&h.p, &id).unwrap();
    let f = h.wait(&id, IDLE).await.progress.as_option().unwrap().last_failure.clone();
    assert!(
        kind_of(&f) == FailureKind::FAILURE_KIND_INTERRUPTED && t.elapsed() < Duration::from_secs(5),
        "failure {f:?}"
    );
    p.set(0, None, false);
    h.send(&id, "say two").await;
    h.wait(&id, IDLE).await;
    assert_eq!(p.spec(-1).prompt, "say two");
}

/// TestS05InterruptAsTheStartEnds (preparestop_test): an interrupt while
/// the agent's start is held stops the turn as the start ends; nothing is
/// left to stop the next start.
#[tokio::test]
async fn interrupt_as_the_start_ends() {
    let h = harness(Limits::default_limits());
    let go_on = h.rec.hold();
    let id = h.start("say one").await;
    wait_for("the start", || h.rec.count() == 1).await;
    h.s().interrupt_session(&h.p, &id).unwrap();
    go_on.send_replace(true);
    let sess = h.wait(&id, IDLE).await;
    assert_eq!(kind_of(&sess.progress.as_option().unwrap().last_failure), FailureKind::FAILURE_KIND_INTERRUPTED);
    assert!(h.said_all(&id).is_empty(), "the stopped turn ran:\n{}", h.dump(&id));
    *h.rec.held.lock().unwrap() = None;
    h.send(&id, "say two").await;
    h.wait(&id, IDLE).await;
    assert_eq!(h.last_turn(&id).result, "two");
    assert!(h.s().live(&id).unwrap().mu.lock().unwrap().stop.is_none());
}

/// TestContextOverflowContinuesFresh.
#[tokio::test]
async fn context_overflow_continues_fresh() {
    let h = harness(Limits::default_limits());
    let id = h.start("say one").await;
    h.wait(&id, IDLE).await;
    h.send(&id, "overflow").await;
    let sess = h.wait(&id, IDLE).await;
    let tc = h.last_turn(&id);
    assert!(
        kind_of(&tc.failure) == FailureKind::FAILURE_KIND_CONTEXT_OVERFLOW && sess.provider_session_ref.is_empty(),
        "turn: {tc:?}"
    );
    h.send(&id, "notice\nresumed").await;
    h.wait(&id, IDLE).await;
    assert_eq!(h.last_turn(&id).result, "resumed: ");
    assert!(h.said_all(&id).iter().any(|s| s == "notice: yes"));
}

/// TestFirstTurnStartFailureKeepsSession.
#[tokio::test]
async fn first_turn_start_failure_keeps_session() {
    let h = harness_with(Limits::default_limits(), vec![("broken", Arc::new(Broken))]);
    let id = h.start_agent("broken", "x").await;
    let got = h.wait(&id, CRASHED).await;
    assert_eq!(kind_of(&got.progress.as_option().unwrap().last_failure), FailureKind::FAILURE_KIND_AUTH);
    h.send(&id, "x again").await;
    let got = h.wait(&id, CRASHED).await;
    assert_eq!(kind_of(&got.progress.as_option().unwrap().last_failure), FailureKind::FAILURE_KIND_AUTH);
}

/// TestIdleSessionStaysAndResumes: a session never ends by itself: its
/// idle agent process goes, the session stays idle, and the next message
/// resumes the same conversation.
#[tokio::test]
async fn idle_session_stays_and_resumes() {
    let h = harness(limits(|l| l.idle_process_ttl = Duration::from_millis(50)));
    let id = h.start("say one").await;
    let r#ref = h.wait(&id, IDLE).await.provider_session_ref;
    let l = h.s().live(&id).unwrap();
    wait_for("the idle agent process reclaimed", || l.mu.lock().unwrap().sess.is_none()).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(h.last_status(&id), IDLE);
    h.send(&id, "resumed").await;
    h.wait(&id, IDLE).await;
    assert_eq!(h.last_turn(&id).result, format!("resumed: {}", r#ref));
}

/// TestFastFollowUpsEndIdle: each follow-up ends idle, its own turn's.
#[tokio::test]
async fn follow_ups_end_idle() {
    let h = harness(Limits::default_limits());
    let id = h.start("say hi").await;
    h.wait(&id, IDLE).await;
    for i in 0..3 {
        h.send(&id, &format!("say again {i}")).await;
        h.wait(&id, IDLE).await;
        assert_eq!(h.last_turn(&id).result, format!("again {i}"));
    }
}

const CAPACITY: &str = "Selected model is at capacity. Please try a different model.";

fn retry_limits(delay: Duration) -> Limits {
    limits(|l| l.retry_delay = delay)
}

/// TestRateLimitRetriesInTheSameTurn: a turn stopped by a model at
/// capacity goes on by itself in the same conversation, still the same
/// turn, and ends well.
#[tokio::test]
async fn rate_limit_retries_in_the_same_turn() {
    let h = harness(retry_limits(Duration::from_millis(20)));
    let id = h.start("say one").await;
    let r#ref = h.wait(&id, IDLE).await.provider_session_ref;
    h.send(&id, &format!("say working\nfail-times 2 {CAPACITY}\nsay done")).await;
    let sess = h.wait(&id, IDLE).await;
    let tc = h.last_turn(&id);
    assert!(
        !tc.is_error
            && tc.turn == 2
            && tc.result == "done"
            && sess.progress.as_option().unwrap().last_failure.is_unset()
            && sess.provider_session_ref == r#ref,
        "turn {tc:?}\n{}",
        h.dump(&id)
    );
    let notes = h.retry_notes(&id);
    assert!(
        notes.len() == 2
            && notes[0].starts_with(&format!("{CAPACITY} (retrying in 20ms, 1 of 3)"))
            && notes[1].starts_with(&format!("{CAPACITY} (retrying in 80ms, 2 of 3)")),
        "retry notes: {notes:?}"
    );
    assert_eq!(h.count(&id, is_turn_started), 2);
    assert_eq!(h.count(&id, is_turn_completed), 2);
    // One process for the first two turns, then one resumed per retry.
    assert_eq!(h.rec.count(), 3);
    assert_eq!(h.rec.spec(1).resume_ref, r#ref);
    assert_eq!(h.rec.spec(2).resume_ref, r#ref);
    assert!(h.rec.spec(2).prompt.starts_with("[Aide] Your last reply was stopped by a rate limit"));
    for e in h.events(&id) {
        if let Some(Kind::UserMessage(m)) = &e.kind {
            assert!(!m.text.contains("[Aide]"), "the retry note is shown as a message: {e:?}");
        }
    }
}

/// However short the wait, a retry starts after the error it is for is
/// recorded: told after the turn, the error would read as another failure.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_retry_starts_after_its_error() {
    let h = harness(retry_limits(Duration::from_nanos(1)));
    for _ in 0..15 {
        let id = h.start(&format!("say working\nfail-times 1 {CAPACITY}\nsay done")).await;
        h.wait(&id, IDLE).await;
        let events = h.events(&id);
        let error = events.iter().position(|e| matches!(e.kind, Some(Kind::Error(_))));
        let retry = events.iter().rposition(|e| status_of(e).is_some_and(|s| s == QUEUED));
        assert!(error.is_some() && error < retry, "a retry before its error:\n{}", h.dump(&id));
    }
}

/// TestRateLimitRetriesRunOut: when the retries run out, the turn fails as
/// a rate limit; without a retry delay it fails at once.
#[tokio::test]
async fn rate_limit_retries_run_out() {
    let h = harness(retry_limits(Duration::from_millis(5)));
    let id = h.start(&format!("fail-times 9 {CAPACITY}")).await;
    h.wait(&id, IDLE).await;
    let tc = h.last_turn(&id);
    let f = tc.failure.as_option().unwrap();
    assert!(
        tc.is_error
            && kind_of(&tc.failure) == FailureKind::FAILURE_KIND_RATE_LIMIT
            && f.retryable
            && f.message == CAPACITY
    );
    assert_eq!(h.retry_notes(&id).len(), 3);
    assert_eq!(h.rec.count(), 4);
    assert_eq!(h.count(&id, is_turn_completed), 1);

    let h = harness(retry_limits(Duration::ZERO));
    let id = h.start("fail API Error: 429 Too Many Requests").await;
    h.wait(&id, IDLE).await;
    let tc = h.last_turn(&id);
    assert!(
        kind_of(&tc.failure) == FailureKind::FAILURE_KIND_RATE_LIMIT
            && h.retry_notes(&id).is_empty()
            && h.rec.count() == 1
    );
}

/// TestMessageDuringRetryWaitGoesOnNow.
#[tokio::test]
async fn message_during_retry_wait_goes_on_now() {
    let h = harness(retry_limits(BIG));
    let id = h.start("say one").await;
    h.wait(&id, IDLE).await;
    h.send(&id, &format!("fail-times 1 {CAPACITY}")).await;
    h.wait_retry(&id).await;
    h.send(&id, "say with the message").await;
    h.wait(&id, IDLE).await;
    let tc = h.last_turn(&id);
    assert!(!tc.is_error && tc.turn == 2 && tc.result == "with the message", "turn: {tc:?}\n{}", h.dump(&id));
    let p = h.rec.spec(-1).prompt;
    assert!(p.contains("automatic retry") && p.ends_with("\n\nsay with the message"), "the agent got {p:?}");
    let shown: Vec<String> = h
        .events(&id)
        .iter()
        .filter_map(|e| match &e.kind {
            Some(Kind::UserMessage(m)) => Some(m.text.clone()),
            _ => None,
        })
        .collect();
    assert!(shown.len() == 3 && shown[2] == "say with the message", "messages shown: {shown:?}");
    assert_eq!(h.count(&id, is_turn_started), 2);
}

/// TestInterruptDuringRetryWait: stopped while it waits to retry, the
/// turn ends interrupted and does not retry.
#[tokio::test]
async fn interrupt_during_retry_wait() {
    let h = harness(retry_limits(BIG));
    let id = h.start(&format!("fail-times 1 {CAPACITY}")).await;
    h.wait_retry(&id).await;
    h.s().interrupt_session(&h.p, &id).unwrap();
    h.wait(&id, IDLE).await;
    assert_eq!(kind_of(&h.last_turn(&id).failure), FailureKind::FAILURE_KIND_INTERRUPTED);
    let waiting = h.s().live(&id).unwrap().mu.lock().unwrap().retry_timer.is_some();
    assert!(!waiting && h.rec.count() == 1, "still waiting to retry: {waiting}, {} starts", h.rec.count());
    h.send(&id, "say next").await;
    h.wait(&id, IDLE).await;
    let tc = h.last_turn(&id);
    assert!(!tc.is_error && tc.result == "next" && h.retry_notes(&id).len() == 1, "next turn: {tc:?}");
}

const DROPPED: &str = r#"request failed: Post "https://api.example.com/v1/messages": EOF"#;

/// TestNetworkRetriesInTheSameTurn (工单 #182).
#[tokio::test]
async fn network_retries_in_the_same_turn() {
    let h = harness(retry_limits(Duration::from_millis(20)));
    let id = h.start("say one").await;
    let r#ref = h.wait(&id, IDLE).await.provider_session_ref;
    h.send(&id, &format!("say working\nfail-times 2 {DROPPED}\nsay done")).await;
    let sess = h.wait(&id, IDLE).await;
    let tc = h.last_turn(&id);
    assert!(!tc.is_error && tc.turn == 2 && tc.result == "done" && sess.provider_session_ref == r#ref, "turn {tc:?}");
    let notes = h.retry_notes(&id);
    assert!(
        notes.len() == 2 && notes[0].starts_with(&format!("{DROPPED} (retrying in 20ms, 1 of 3)")),
        "notes: {notes:?}"
    );
    let p = h.rec.spec(-1).prompt;
    assert!(p.contains("network error") && p.contains("automatic retry"), "the retry told the agent: {p:?}");
}

/// TestNetworkFailureRecyclesProcess (工单 #182).
#[tokio::test]
async fn network_failure_recycles_process() {
    let h = harness(retry_limits(Duration::from_millis(1)));
    let id = h.start("say one").await;
    let r#ref = h.wait(&id, IDLE).await.provider_session_ref;
    h.send(&id, &format!("fail-times 9 {DROPPED}")).await;
    h.wait(&id, IDLE).await;
    let tc = h.last_turn(&id);
    assert!(tc.is_error && kind_of(&tc.failure) == FailureKind::FAILURE_KIND_NETWORK && h.retry_notes(&id).len() == 3);
    let starts = h.rec.count();
    h.send(&id, "say back").await;
    h.wait(&id, IDLE).await;
    assert_eq!(h.rec.count(), starts + 1);
    assert_eq!(h.rec.spec(-1).resume_ref, r#ref);
    assert_eq!(h.last_turn(&id).result, "back");
}

/// TestS04InterruptedRetryEndsTheTurn (retrystop_test): a retry queued to
/// start, interrupted, ends the turn it restarts, with its TurnCompleted.
#[tokio::test]
async fn interrupted_retry_ends_the_turn() {
    let h = harness(retry_limits(Duration::from_millis(1)));
    let id = h.start("say one").await;
    h.wait(&id, IDLE).await;
    let go_on = h.rec.hold();
    h.send(&id, &format!("fail-times 1 {CAPACITY}\nsay done")).await;
    wait_for("the retry's start", || h.rec.count() == 2).await;
    h.s().interrupt_session(&h.p, &id).unwrap();
    go_on.send_replace(true);
    h.wait(&id, IDLE).await;
    let tc = h.last_turn(&id);
    assert!(
        tc.turn == 2 && kind_of(&tc.failure) == FailureKind::FAILURE_KIND_INTERRUPTED,
        "turn: {tc:?}\n{}",
        h.dump(&id)
    );
    assert_eq!(h.count(&id, is_turn_completed), 2);
}

/// `follow`: a session's events as a stream gives them, drafts too when
/// partial, until the harness goes.
fn follow(h: &Harness, id: &str, partial: bool) -> tokio::sync::mpsc::Receiver<Result<SessionEvent>> {
    let (tx, rx) = crate::services_m15::Sender::channel();
    let (s, p) = (h.n.sessions.clone(), h.p.clone());
    let req = StreamEventsRequest { session_id: id.into(), follow: true, partial, ..Default::default() };
    let stop = h.stop.clone();
    tokio::spawn(async move {
        tokio::select! {
            _ = s.stream(&p, &req, &tx) => {}
            _ = stop.cancelled() => {}
        }
    });
    rx
}

/// `screen`: what a client shows of a stream: the stored events, and the
/// draft after them.
#[derive(Default)]
struct Screen {
    stored: Vec<SessionEvent>,
    draft: String,
    drafts: Vec<AgentDraft>,
}

impl Screen {
    fn apply(&mut self, e: &SessionEvent) {
        if let Some(Kind::AgentDraft(d)) = &e.kind {
            self.drafts.push((**d).clone());
            if d.whole {
                self.draft = d.text.clone();
            } else {
                self.draft.push_str(&d.text);
            }
            return;
        }
        self.stored.push(e.clone());
        self.draft.clear();
    }

    /// `until`: applies a stream's events until ok says so.
    async fn until(
        &mut self,
        rx: &mut tokio::sync::mpsc::Receiver<Result<SessionEvent>>,
        what: &str,
        mut ok: impl FnMut(&Screen, &SessionEvent) -> bool,
    ) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        loop {
            let e = match tokio::time::timeout_at(deadline, rx.recv()).await {
                Ok(Some(Ok(e))) => e,
                other => panic!(
                    "waiting for {what}: {:?}; draft {:?}, {} stored",
                    other.map(|o| o.map(|r| r.map(|_| ()))),
                    self.draft,
                    self.stored.len()
                ),
            };
            self.apply(&e);
            if ok(self, &e) {
                return;
            }
        }
    }
}

fn messages(evs: &[SessionEvent]) -> Vec<String> {
    evs.iter()
        .filter_map(|e| match &e.kind {
            Some(Kind::AgentMessage(m)) => Some(m.text.clone()),
            _ => None,
        })
        .collect()
}

/// TestDraftsReachPartialStreamsOnly: a reply shows as it is written to
/// the streams that ask for drafts, and only there; the stored events are
/// what they would be without drafts.
#[tokio::test]
async fn drafts_reach_partial_streams_only() {
    let h = harness(Limits::default_limits());
    let id = h.start("sleep 300ms\ndraft He|llo |wor|ld|, a|nd |more\nsleep 300ms\nsay Hello world, and more").await;
    let (mut partial, mut plain) = (follow(&h, &id, true), follow(&h, &id, false));
    let (mut p, mut q) = (Screen::default(), Screen::default());
    let mut saw_draft = String::new();
    p.until(&mut partial, "the turn's end", |s, e| {
        if matches!(e.kind, Some(Kind::AgentDraft(_))) {
            saw_draft = s.draft.clone();
        }
        is_turn_completed(e)
    })
    .await;
    q.until(&mut plain, "the turn's end", |_, e| is_turn_completed(e)).await;
    assert_eq!(saw_draft, "Hello world, and more", "the draft grew to less than the whole reply");
    assert!(
        (2..=4).contains(&p.drafts.len()) && p.drafts[0].whole && !p.drafts[1].whole,
        "drafts: {:?} (paced at 100 ms, whole first, then additions)",
        p.drafts
    );
    assert!(q.drafts.is_empty(), "a stream that did not ask got drafts: {:?}", q.drafts);
    let stored = h.events(&id);
    assert!(!stored.iter().any(|e| matches!(e.kind, Some(Kind::AgentDraft(_)))), "a draft was stored");
    assert_eq!(messages(&stored), ["Hello world, and more"]);
    assert_eq!(p.stored.len(), q.stored.len(), "both streams show the same stored events");
}

/// TestDraftJoinsMidReply: a stream that starts in the middle of a reply
/// gets the draft so far.
#[tokio::test]
async fn draft_joins_mid_reply() {
    let h = harness(Limits::default_limits());
    let id = h.start("sleep 300ms\ndraft Hal|f way\nsleep 1s\nsay Half way there").await;
    let mut first = follow(&h, &id, true);
    let mut a = Screen::default();
    a.until(&mut first, "the draft", |s, _| s.draft == "Half way").await;
    let mut b = Screen::default();
    b.until(&mut follow(&h, &id, true), "the draft", |_, e| matches!(e.kind, Some(Kind::AgentDraft(_)))).await;
    let d = &b.drafts[0];
    assert!(d.whole && d.text == "Half way", "joined mid-reply with {d:?}");
    a.until(&mut first, "the turn's end", |_, e| is_turn_completed(e)).await;
    let got = messages(&a.stored);
    assert!(
        got.last().map(String::as_str) == Some("Half way there") && a.draft.is_empty(),
        "{got:?}, draft {:?}",
        a.draft
    );
}

/// TestUnfinishedDraftIsStored: a reply the agent never finished stays as
/// far as it got: when the turn is interrupted, and when the agent moves
/// on to a tool.
#[tokio::test]
async fn unfinished_draft_is_stored() {
    let h = harness(Limits::default_limits());
    let id = h.start("sleep 300ms\ndraft Half a rep|ly\nsleep 30s").await;
    let mut s = Screen::default();
    s.until(&mut follow(&h, &id, true), "the draft", |s, _| s.draft == "Half a reply").await;
    h.s().interrupt_session(&h.p, &id).unwrap();
    h.wait(&id, IDLE).await;
    assert_eq!(messages(&h.events(&id)), ["Half a reply"], "an interrupted reply is stored as shown");

    h.send(&id, "draft Before |the tool\nshell ls\nsay done").await;
    h.wait(&id, IDLE).await;
    let mark = h.mark.lock().unwrap()[&id];
    let kinds: Vec<String> = h
        .events(&id)
        .iter()
        .filter(|e| e.seq > mark)
        .filter_map(|e| match &e.kind {
            Some(Kind::AgentMessage(m)) => Some(format!("message:{}", m.text)),
            Some(Kind::ToolCall(_)) => Some("tool".into()),
            _ => None,
        })
        .collect();
    assert_eq!(
        kinds.join(","),
        "message:Before the tool,tool,message:done",
        "the draft is stored before the tool call"
    );
}

/// TestDraftGoesOnAfterStoredEvent: when a stored event comes in the
/// middle of a reply (an agent warning), the reply goes on: the draft is
/// sent whole again after it.
#[tokio::test]
async fn draft_goes_on_after_stored_event() {
    let h = harness(Limits::default_limits());
    let id = h.start("sleep 300ms\ndraft Hel\nsleep 300ms\nwarn retrying\ndraft lo\nsleep 300ms\nsay Hello").await;
    let mut s = Screen::default();
    let mut shown = String::new();
    s.until(&mut follow(&h, &id, true), "the turn's end", |s, e| {
        if matches!(e.kind, Some(Kind::AgentDraft(_))) {
            shown = s.draft.clone();
        }
        is_turn_completed(e)
    })
    .await;
    assert_eq!(shown, "Hello", "after the warning the draft showed less than the whole reply");
}

fn at_of(s: &Session) -> (i64, i32) {
    let t = s.draft.as_option().unwrap().updated_at.as_option().unwrap();
    (t.seconds, t.nanos)
}

/// TestSessionDraft (工单 #296): the owner's draft of a session's next
/// message is kept with the session, later for each write, for the
/// owner's devices alone; not activity; refused of an agent's session,
/// past 64 KiB, and of an archived one. (Watch's part: tests_m37.rs.)
#[tokio::test]
async fn session_draft() {
    let mut h = harness(Limits::default_limits());
    let owner = Principal::owner();
    let agent = std::mem::replace(&mut h.p, owner.clone()); // the harness starts and waits as the owner
    let id = h.start("say hi").await;
    let was = h.wait(&id, IDLE).await;
    assert!(was.draft.is_unset(), "a draft before any: {:?}", was.draft);
    let set = |p: &Principal, text: &str| {
        h.s().set_draft(p, &SetSessionDraftRequest { session_id: id.clone(), text: text.into(), ..Default::default() })
    };
    let s1 = set(&owner, "写到一半的").unwrap();
    assert!(
        s1.draft.as_option().is_some_and(|d| d.text == "写到一半的" && d.updated_at.is_set()),
        "set: {:?}",
        s1.draft
    );
    assert_eq!(s1.updated_at, was.updated_at, "a draft moved updated_at");
    // The same words again write nothing; other words are a later write,
    // whatever the clock.
    let same = set(&owner, "写到一半的").unwrap();
    assert_eq!(at_of(&same), at_of(&s1), "the same words moved its time");
    let s2 = set(&owner, "写到一半的，续上").unwrap();
    assert!(at_of(&s2) > at_of(&s1), "a later write reads {:?}, before {:?}", at_of(&s2), at_of(&s1));
    // Read back from the machine, as another device would.
    assert_eq!(h.s().get(&owner, &id).unwrap().draft.as_option().unwrap().text, "写到一半的，续上");
    let m = h.s().load_session_meta(&id);
    assert_eq!(m.draft.as_ref().map(|d| d.text.as_str()), Some("写到一半的，续上"), "stored");
    // Sent: "" keeps its time, so a device that held the words takes that
    // it went.
    let s3 = set(&owner, "").unwrap();
    assert!(
        s3.draft.as_option().is_some_and(|d| d.text.is_empty()) && at_of(&s3) > at_of(&s2),
        "cleared: {:?}",
        s3.draft
    );

    // Never an agent's: it neither writes nor reads the owner's words.
    set(&owner, "私下的话").unwrap();
    assert_eq!(set(&agent, "x").unwrap_err().code, ErrorCode::PermissionDenied, "an agent writes");
    let shown = crate::drafts::owners_only(
        &agent,
        Session {
            session_id: id.clone(),
            draft: MessageField::some(aide_proto::aide::session::v1::SessionDraft {
                text: "私下的话".into(),
                ..Default::default()
            }),
            ..Default::default()
        },
    );
    assert!(shown.draft.is_unset(), "an agent reads: {:?}", shown.draft);
    let agents = h
        .s()
        .start(
            &agent,
            &StartSessionRequest {
                project_id: "demo".into(),
                agent: "fake".into(),
                prompt: "say mine".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap()
        .session_id;
    h.wait(&agents, IDLE).await;
    let e = h
        .s()
        .set_draft(&owner, &SetSessionDraftRequest { session_id: agents, text: "x".into(), ..Default::default() })
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::PermissionDenied, "an agent's session");
    let e = set(&owner, &"字".repeat(crate::drafts::MAX_DRAFT / 3 + 1)).unwrap_err();
    assert_eq!(e.code, ErrorCode::InvalidArgument, "too long");

    // Archived: read-only.
    h.s().archive(&owner, &id).await.unwrap();
    assert_eq!(set(&owner, "late").unwrap_err().code, ErrorCode::FailedPrecondition, "archived");
}

fn png() -> Vec<u8> {
    let mut b = b"\x89PNG\r\n\x1a\n".to_vec();
    b.extend_from_slice(b"\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x06\0\0\0\x1f\x15\xc4\x89");
    b
}

fn sha_of(b: &[u8]) -> String {
    use sha2::Digest as _;
    sha2::Sha256::digest(b).iter().map(|x| format!("{x:02x}")).collect()
}

/// TestReadAttachment (工单 #156/#158): a session gives back what a user
/// message attached and the pictures its replies showed (kept when the
/// turn ends), by SHA-256, and nothing else.
#[tokio::test]
async fn read_attachment() {
    let h = harness(Limits::default_limits());
    let pic = png();
    let req = StartSessionRequest {
        project_id: "demo".into(),
        agent: "fake".into(),
        prompt: "images".into(),
        attachments: vec![
            Attachment { name: "shot.png".into(), data: pic.clone(), ..Default::default() },
            Attachment { name: "notes.txt".into(), data: b"notes".to_vec(), ..Default::default() },
        ],
        ..Default::default()
    };
    let id = h.s().start(&h.p, &req).await.unwrap().session_id;
    h.wait(&id, IDLE).await;
    let read = |p: &Principal, sha: &str, path: &str| {
        h.s().read_attachment(
            p,
            &ReadAttachmentRequest {
                session_id: id.clone(),
                sha256: sha.into(),
                path: path.into(),
                ..Default::default()
            },
        )
    };
    let not_found = |r: Result<aide_proto::aide::session::v1::ReadAttachmentResponse>| {
        assert_eq!(r.map(|r| r.name).unwrap_err().code, ErrorCode::NotFound);
    };
    let res = read(&h.p, &sha_of(&pic), "").unwrap();
    assert!(res.data == pic && res.name == "shot.png" && res.media_type == "image/png");
    assert_eq!(read(&h.p, &sha_of(b"notes"), "").unwrap().data, b"notes");
    not_found(read(&h.p, &sha_of(b"never sent"), ""));
    assert_eq!(read(&h.p, "../../etc/passwd", "").unwrap_err().code, ErrorCode::InvalidArgument);

    // The pictures a reply shows are kept when the turn ends: only inside
    // the session's workspace, the same file once, never a web address,
    // never a file that is not a picture.
    let dir = std::path::PathBuf::from(h.s().ws_path(&id));
    let p = |name: &str| dir.join(name).to_string_lossy().into_owned();
    let (shot, secret, other, escape) = (p("screen.png"), p("secret.txt"), p("other.png"), p("escape.png"));
    let outside_dir = tempfile::tempdir().unwrap();
    let outside = outside_dir.path().join("host-secret.png").to_string_lossy().into_owned();
    std::fs::write(&shot, &pic).unwrap();
    std::fs::write(&secret, b"the secret is 42").unwrap();
    std::fs::write(&other, &pic).unwrap();
    std::fs::write(&outside, &pic).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, &escape).unwrap();
    let later = p("later.png");
    h.send(
        &id,
        &format!(
            "say look ![screen]({shot}) again ![same]({shot}) ![s]({secret}) ![out]({outside}) ![esc]({escape}) ![w](https://example.com/x.png) ![later]({later})"
        ),
    )
    .await;
    h.wait(&id, IDLE).await;
    let tc = h.last_turn(&id);
    assert_eq!(tc.shown.len(), 1, "shown: {:?}", tc.shown);
    let s0 = &tc.shown[0];
    assert!(s0.path == shot && s0.sha256 == sha_of(&pic) && s0.name == "screen.png" && s0.image, "shown: {s0:?}");
    // Kept as the turn left it: changed on disk, it is still there.
    std::fs::write(&shot, b"\x89PNG\r\n\x1a\nchanged").unwrap();
    assert_eq!(read(&h.p, &s0.sha256, "").unwrap().data, pic);
    assert_eq!(read(&h.p, "", &shot).unwrap().data, pic);
    assert_eq!(read(&h.p, "", &shot.replace('/', "%2F")).unwrap().data, pic);

    // A picture a reply showed that no turn kept: the owner only, as it is
    // now.
    std::fs::write(&later, &pic).unwrap();
    not_found(read(&h.p, "", &later));
    let owner = Principal::owner();
    let res = read(&owner, "", &later).unwrap();
    assert!(res.data == pic && res.sha256 == sha_of(&pic));
    // Never a file outside the workspace, a symlink escape, a file no
    // reply showed, nor one that is not a picture.
    not_found(read(&owner, "", &outside));
    not_found(read(&owner, "", &escape));
    not_found(read(&owner, "", &other));
    not_found(read(&owner, "", &secret));

    // Another session's files are not this one's.
    let id2 = h.start("say hi").await;
    h.wait(&id2, IDLE).await;
    let e = h
        .s()
        .read_attachment(&h.p, &ReadAttachmentRequest { session_id: id2, sha256: sha_of(&pic), ..Default::default() })
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::NotFound);
}

/// TestReadLinkedPage (工单 #295): a web page a reply handed over as a
/// link is read back by its path, as it is now, for the owner's preview.
#[tokio::test]
async fn read_linked_page() {
    let h = harness(Limits::default_limits());
    let owner = Principal::owner();
    let id = h.start("say hi").await;
    h.wait(&id, IDLE).await;
    let dir = std::path::PathBuf::from(h.s().ws_path(&id));
    std::fs::create_dir_all(dir.join("out")).unwrap();
    let page = dir.join("out/report.html");
    std::fs::write(&page, "<h1>周报</h1>").unwrap();
    std::fs::write(dir.join("out/unlinked.html"), "<p>x</p>").unwrap();
    std::fs::write(dir.join("notes.txt"), "secret").unwrap();
    std::fs::write(dir.join("big.html"), vec![b'a'; crate::shown::MAX_SHOWN_PICTURE as usize + 1]).unwrap();
    let outside_dir = tempfile::tempdir().unwrap();
    let outside = outside_dir.path().join("host.html").to_string_lossy().into_owned();
    std::fs::write(&outside, "<p>host</p>").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, dir.join("escape.html")).unwrap();
    h.send(
        &id,
        &format!(
            "say 好了：[周报](out/report.html)、[笔记](notes.txt)、[大](big.html)、[外]({outside})、[逃](escape.html)"
        ),
    )
    .await;
    h.wait(&id, IDLE).await;
    let read = |p: &Principal, path: &str| {
        h.s().read_attachment(
            p,
            &ReadAttachmentRequest { session_id: id.clone(), path: path.into(), ..Default::default() },
        )
    };
    let res = read(&owner, "out/report.html").unwrap();
    assert!(res.data == "<h1>周报</h1>".as_bytes() && res.media_type == "text/html" && res.name == "report.html");
    std::fs::write(&page, "<h1>周报 v2</h1>").unwrap();
    assert_eq!(read(&owner, "out/report.html").unwrap().data, "<h1>周报 v2</h1>".as_bytes());
    for p in ["out/unlinked.html", "notes.txt", "big.html", outside.as_str(), "escape.html"] {
        assert_eq!(read(&owner, p).unwrap_err().code, ErrorCode::NotFound, "{p}");
    }
    assert_eq!(read(&h.p, "out/report.html").unwrap_err().code, ErrorCode::NotFound, "an agent reads a page");
}

/// TestExpectedOutputs (batch273_test): at each turn's end the expected
/// outputs are checked and the result kept with the session.
#[tokio::test]
async fn expected_outputs_are_checked_at_the_turn_end() {
    use aide_proto::aide::session::v1::output_check::State;
    let h = harness(Limits::default_limits());
    let req = StartSessionRequest {
        project_id: "demo".into(),
        agent: "fake".into(),
        prompt: "write out/a.md made".into(),
        expected_outputs: vec!["out/a.md".into(), "out/b.md".into()],
        ..Default::default()
    };
    let id = h.s().start(&h.p, &req).await.unwrap().session_id;
    h.wait(&id, IDLE).await;
    wait_for("the check", || h.s().get(&h.p, &id).unwrap().output_check.is_set()).await;
    let oc = h.s().get(&h.p, &id).unwrap().output_check.as_option().cloned().unwrap();
    assert!(
        oc.state == State::STATE_MISSING && oc.missing == ["out/b.md"] && oc.turn == 1 && oc.checked_at.is_set(),
        "{oc:?}"
    );
    h.send(&id, "write out/b.md made too").await;
    h.wait(&id, IDLE).await;
    wait_for("the second check", || {
        h.s().get(&h.p, &id).unwrap().output_check.as_option().is_some_and(|c| c.turn == 2)
    })
    .await;
    let oc = h.s().get(&h.p, &id).unwrap().output_check.as_option().cloned().unwrap();
    assert!(oc.state == State::STATE_COMPLETE && oc.missing.is_empty(), "{oc:?}");
}

/// TestMissingOutputs.
#[test]
fn missing_outputs() {
    let d = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(d.path().join("a")).unwrap();
    std::fs::write(d.path().join("a/x.md"), "x").unwrap();
    let exp = vec!["a/x.md".to_string(), "a/y.md".to_string()];
    assert_eq!(crate::outputs::missing_outputs(&d.path().to_string_lossy(), &exp), ["a/y.md"]);
    assert_eq!(crate::outputs::missing_outputs("", &exp), exp);
}

/// Closing stops the agents and waits for the starts being prepared.
#[tokio::test]
async fn closing_stops_the_agents() {
    let h = harness(Limits::default_limits());
    let id = h.start("say one").await;
    h.wait(&id, IDLE).await;
    let ps = h.s().live(&id).unwrap().mu.lock().unwrap().sess.clone().expect("an agent process");
    h.s().close_processes().await;
    assert!(ps.done().is_done(), "the agent still runs");
    assert!(h.s().closing.load(AtomicOrdering::SeqCst));
    assert!(h.s().live(&id).unwrap().mu.lock().unwrap().sess.is_none());
}

/// `said`: waits until the agent said text.
impl Harness {
    async fn said(&self, id: &str, text: &str) {
        wait_for(text, || self.said_all(id).iter().any(|s| s == text)).await;
    }
}

/// TestAttachmentsAreSavedAndShown: attached files are saved outside the
/// worktree and listed in the prompt; images (only real ones) are also
/// given to the agent as images, and are not in the worktree's diff.
#[tokio::test]
async fn attachments_are_saved_and_shown() {
    let h = harness(Limits::default_limits());
    let att = |name: &str, data: &[u8]| Attachment { name: name.into(), data: data.to_vec(), ..Default::default() };
    let req = StartSessionRequest {
        project_id: "demo".into(),
        agent: "fake".into(),
        prompt: "images".into(),
        attachments: vec![
            att("shot.png", &png()),
            att("../../notes.txt", b"the secret is 42\n"),
            att("fake.png", b"not an image"),
            att("notes.txt", b"second notes"),
        ],
        ..Default::default()
    };
    let id = h.s().start(&h.p, &req).await.unwrap().session_id;
    h.wait(&id, IDLE).await;
    assert_eq!(h.last_turn(&id).result, "images: shot.png");
    let um = h
        .events(&id)
        .iter()
        .rev()
        .find_map(|e| match &e.kind {
            Some(Kind::UserMessage(u)) => Some((**u).clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(um.attachments.len(), 4, "attachments: {:?}", um.attachments);
    let dir = format!("{}{}", h.s().attachments_dir(&id), std::path::MAIN_SEPARATOR);
    for (i, (f, name)) in um.attachments.iter().zip(["shot.png", "notes.txt", "fake.png", "notes-2.txt"]).enumerate() {
        assert!(
            f.name == name && um.text.contains(&f.path) && f.image == (i == 0),
            "attachment {i}: {f:?}\n{}",
            um.text
        );
        assert!(f.path.starts_with(&dir), "saved at {}", f.path);
    }
    assert_eq!(std::fs::read(&um.attachments[1].path).unwrap(), b"the secret is 42\n");
    assert_eq!(um.attachments[1].media_type, "text/plain");
    assert_eq!(um.text.matches("shown as an image").count(), 1, "prompt: {}", um.text);
    let d = h.s().diff(&h.p, &GetDiffRequest { session_id: id.clone(), ..Default::default() }).await;
    assert!(d.as_ref().is_ok_and(|d| d.diff.is_empty()), "attachments must not be in the worktree diff: {d:?}");

    // The other files go to the agent too, each by name.
    h.s().send(&h.p, &id, "files", &[att("song.mp3", b"ID3fake"), att("pic.png", &png())]).await.unwrap();
    wait_for("the second turn", || h.events(&id).iter().filter_map(turn_of).any(|t| t.turn == 2)).await;
    h.wait(&id, IDLE).await;
    let tc = h.last_turn(&id);
    assert!(tc.turn == 2 && tc.result == "files: song.mp3", "files the agent got: {tc:?}");

    // With a message, steered into a running turn, and with no text.
    h.send(&id, "say one\nsleep 2s\nimages").await;
    h.said(&id, "one").await;
    h.s().send(&h.p, &id, "", &[att("more.png", &png())]).await.unwrap();
    h.wait(&id, IDLE).await;
    let tc = h.last_turn(&id);
    assert!(tc.turn == 3 && tc.result == "images: more.png", "turn: {tc:?}\n{}", h.dump(&id));
}

/// TestSL01MessageWhileFinishingStartsNoRetry (工单 #239 S-L01): a
/// message that comes while a turn waiting to retry is being finished does
/// not start the retry: the turn ends once, and the retry never runs.
#[tokio::test]
async fn message_while_finishing_starts_no_retry() {
    let h = harness(retry_limits(BIG));
    let id = h.start(&format!("fail-times 1 {CAPACITY}")).await;
    h.wait_retry(&id).await;
    let l = h.s().live(&id).unwrap();
    // As stop_turn leaves it, before its finish_turn runs.
    l.mu.lock().unwrap().finishing = true;
    h.send(&id, "say late").await;
    let f = aide_provider::Failure {
        kind: FailureKind::FAILURE_KIND_INTERRUPTED,
        message: "interrupted".into(),
        ..Default::default()
    };
    let e = aide_provider::Event {
        kind: aide_provider::EventKind::TurnCompleted,
        is_error: true,
        text: f.message.clone(),
        failure: Some(f),
        ..Default::default()
    };
    h.s().finish_turn(&l, e, IDLE).await;
    h.wait(&id, IDLE).await;
    let n = h.count(&id, is_turn_completed);
    assert!(
        n == 1 && h.rec.count() == 1 && h.last_status(&id) == IDLE,
        "{n} turns completed, {} starts:\n{}",
        h.rec.count(),
        h.dump(&id)
    );
}

/// TestS04RetryThatCannotStartEndsTheTurn (工单 #239 S-04): a turn that
/// went on by itself after a rate limit and whose agent then fails to start
/// ends, failed, with its TurnCompleted, no longer in progress.
#[tokio::test]
async fn retry_that_cannot_start_ends_the_turn() {
    let p = Arc::new(Recorder::default());
    let h = harness_with(retry_limits(Duration::from_millis(300)), vec![("flaky", p.clone())]);
    let id = h.start_agent("flaky", &format!("fail-times 1 {CAPACITY}")).await;
    h.wait_retry(&id).await;
    p.set(1, Some(aide_provider::Error::new("the agent's binary is gone")), false);
    let sess = h.wait(&id, CRASHED).await;
    let tc = h.last_turn(&id);
    assert!(tc.turn == 1 && tc.is_error && h.count(&id, is_turn_completed) == 1, "turn: {tc:?}\n{}", h.dump(&id));
    let pr = sess.progress.as_option().unwrap();
    assert!(pr.turn_started_at.is_unset() && pr.turn_count == 1, "progress: {pr:?}");
    h.send(&id, "say next").await;
    h.wait(&id, IDLE).await;
    let tc = h.last_turn(&id);
    assert!(!tc.is_error && tc.turn == 2 && tc.result == "next", "next turn: {tc:?}");
}

/// TestActiveSessionsCountTurnsInProgress.
#[tokio::test]
async fn active_sessions_count_turns_in_progress() {
    let h = harness(Limits::default_limits());
    let id = h.start("sleep 2s\nsay done").await;
    wait_for("a running turn counted", || h.s().active_by_project().get("demo") == Some(&1)).await;
    h.wait(&id, IDLE).await;
    assert_eq!(h.s().active_by_project().get("demo").copied().unwrap_or(0), 0, "an idle session is counted");
}

/// TestRestartKeepsSessionsLater (工单 #285 ②): read back after a restart,
/// a session is no earlier a state than the one the owner's devices held
/// before it, events after its last stored row included; so what the
/// owner then sees of it is taken by them. (sessionstate is
/// the clients'; here what its verdicts rest on: the turns seen.)
#[tokio::test]
async fn restart_keeps_sessions_later() {
    fn later_or_same(a: &Session, b: &Session) -> bool {
        let (pa, pb) = (a.progress.as_option().unwrap(), b.progress.as_option().unwrap());
        if pa.last_event_seq != pb.last_event_seq {
            return pa.last_event_seq > pb.last_event_seq;
        }
        let (ta, tb) = (a.updated_at.as_option().unwrap(), b.updated_at.as_option().unwrap());
        (ta.seconds, ta.nanos) >= (tb.seconds, tb.nanos)
    }
    let dir = tempfile::tempdir().unwrap();
    let demo = dir.path().join("demo");
    crate::workspace::tests::test_repo_at(&demo, &[]);
    let owner = Principal::owner();
    let (n, stop) = open_at(dir.path(), Limits::default_limits(), Arc::new(Recorder::default()), Vec::new());
    n.st.put_project(&Project { id: "demo".into(), path: demo.to_string_lossy().into_owned(), ..Default::default() })
        .unwrap();
    let req = StartSessionRequest {
        project_id: "demo".into(),
        agent: "fake".into(),
        prompt: "say one".into(),
        ..Default::default()
    };
    let id = n.sessions.start(&test_client(), &req).await.unwrap().session_id;
    wait_for("an idle session", || n.sessions.live(&id).unwrap().mu.lock().unwrap().row.status == IDLE).await;
    // Said after the turn, as an agent's output between turns: an event
    // with no row stored after it.
    let l = n.sessions.live(&id).unwrap();
    n.sessions.emit(
        &l,
        SessionEvent {
            kind: Some(Kind::Error(Box::new(ErrorEvent {
                message: "said between turns".into(),
                ..Default::default()
            }))),
            ..Default::default()
        },
    );
    n.sessions.sync(WriteOp::default()).await.unwrap();
    let held = n.sessions.get(&owner, &id).unwrap();
    assert!(
        held.seen.as_option().map_or(0, |s| s.turns) < held.progress.as_option().unwrap().turn_count,
        "held: done, unseen"
    );
    stop.cancel();
    n.shutdown().await;
    drop(l);
    drop(n);

    let (n, stop) = open_at(dir.path(), Limits::default_limits(), Arc::new(Recorder::default()), Vec::new());
    n.sessions.recover().unwrap();
    let back = n.sessions.get(&owner, &id).unwrap();
    assert!(later_or_same(&back, &held), "read back earlier than held: {:?} / {:?}", back.progress, held.progress);
    assert_eq!(back.progress.as_option().unwrap().last_event_at, held.progress.as_option().unwrap().last_event_at);
    let opened = n
        .sessions
        .mark_seen(&owner, &MarkSessionSeenRequest { session_id: id.clone(), opened: true, ..Default::default() })
        .await
        .unwrap();
    assert!(later_or_same(&opened, &held), "opened after the restart: {:?}", opened.progress);
    assert_eq!(opened.seen.as_option().unwrap().turns, 1, "done, seen");
    stop.cancel();
    n.shutdown().await;
}

/// TestResumeMissingWorktree: a session whose worktree is gone (removed,
/// or its folder deleted under git) gets it back from its branch at the
/// next message, its conversation resumed and its metadata kept.
#[tokio::test]
async fn resume_missing_worktree() {
    for fallback in [false, true] {
        for stale in [false, true] {
            let name = format!("fallback={fallback}/stale={stale}");
            let h = harness(Limits::default_limits());
            let proj = h.n.st.project("demo").unwrap().unwrap();
            if fallback {
                crate::workspace::tests::git_out(&proj.path, &["config", "extensions.worktreeConfig", "true"]);
            }
            let id = h.start("write previous.txt keep this work\nsay first").await;
            let r = h.wait(&id, IDLE).await.provider_session_ref;
            h.stop_process(&id).await;
            let row = h.n.st.session(&id).unwrap().unwrap();
            let rev = |b: &str| crate::workspace::tests::git_out(&proj.path, &["rev-parse", b]).trim().to_string();
            let branch_head = rev(&row.branch);
            if stale {
                std::fs::remove_dir_all(h.s().ws_path(&id)).unwrap();
            } else {
                h.s().ws().remove(&crate::workspace::Ctx::none(), &proj.path, &id).await.unwrap();
            }
            h.send(&id, "resumed").await;
            h.wait(&id, IDLE).await;
            assert_eq!(h.last_turn(&id).result, format!("resumed: {r}"), "{name}: conversation not resumed");
            let b = std::fs::read_to_string(std::path::Path::new(&h.s().ws_path(&id)).join("previous.txt"));
            assert!(b.as_ref().is_ok_and(|b| b.contains("keep this work")), "{name}: previous turn lost: {b:?}");
            let after = h.n.st.session(&id).unwrap().unwrap();
            assert!(
                after.base_commit == row.base_commit && after.branch == row.branch && after.progress.turn_count == 2,
                "{name}: session metadata changed: {} {} {}",
                after.base_commit,
                after.branch,
                after.progress.turn_count
            );
            assert_eq!(rev(&row.branch), branch_head, "{name}: session branch moved");
        }
    }
}

/// TestDiffFromAnOffset: asked from an offset, the diff goes on from
/// there: the pages a viewer loads one after another are the whole diff.
#[tokio::test]
async fn diff_from_an_offset() {
    let h = harness(Limits::default_limits());
    let id = h.start("write notes.txt 第一行\\n第二行\nsay done").await;
    h.wait(&id, IDLE).await;
    let whole = h.s().diff(&h.p, &GetDiffRequest { session_id: id.clone(), ..Default::default() }).await.unwrap();
    assert!(whole.diff.contains("+第二行") && !whole.truncated, "whole diff: {whole:?}");
    let rest =
        h.s().diff(&h.p, &GetDiffRequest { session_id: id.clone(), offset: 10, ..Default::default() }).await.unwrap();
    assert_eq!(rest.diff, whole.diff[10..], "from offset 10");
}

fn handoff_harness() -> Harness {
    harness_with(
        Limits::default_limits(),
        vec![("codex", Arc::new(aide_provider::fake::Provider) as Arc<dyn aide_provider::Provider>)],
    )
}

impl Harness {
    /// `handoff`: id handed to codex, its first turn there waited for. A
    /// goal is given: the one made from the source's first prompt would be
    /// run again by the fake agent, and hide work that did not come over.
    async fn handoff(&self, id: &str) -> aide_proto::aide::session::v1::HandoffSessionResponse {
        let req = aide_proto::aide::session::v1::HandoffSessionRequest {
            session_id: id.into(),
            target_agent: "codex".into(),
            summary: buffa::MessageField::some(aide_proto::aide::session::v1::HandoffSummary {
                goal: "go on".into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let res = self.s().handoff(&self.p, &req).await.unwrap();
        assert_eq!(res.source_session.status, ARCHIVED, "the source after the handoff");
        self.wait(&res.target_session.session_id, IDLE).await;
        res
    }

    fn row(&self, id: &str) -> crate::store::SessionRow {
        let l = self.s().live(id).unwrap_or_else(|| panic!("session {id} is not live"));
        crate::writer::clone_row(&l.mu.lock().unwrap().row)
    }
}

/// `fileIs`: a file of dir; "" is that there is none.
fn file_is(dir: &str, name: &str, want: &str) {
    let b = std::fs::read_to_string(std::path::Path::new(dir).join(name));
    let got = b.as_deref().unwrap_or("").replace("\r\n", "\n");
    assert!(got == want && (want.is_empty() == b.is_err()), "{name} is {got:?} ({b:?}), want {want:?}");
}

const ARCHIVED: SessionStatus = SessionStatus::SESSION_STATUS_ARCHIVED;

/// TestHandoffKeepsCommittedWork (工单 #313): the target goes on from the
/// files the source's turns left, committed to its branch as each ended,
/// and is told of them; its own changes are counted from there.
#[tokio::test]
async fn handoff_keeps_committed_work() {
    let h = handoff_harness();
    let src = h.start("write made.txt hello").await;
    h.wait(&src, IDLE).await;
    h.send(&src, "write a.txt changed").await;
    h.wait(&src, IDLE).await;
    let last = h.last_turn(&src).commit;

    let res = h.handoff(&src).await;
    let to = h.row(&res.target_session.session_id);
    file_is(&to.worktree, "made.txt", "hello\n");
    file_is(&to.worktree, "a.txt", "changed\n");
    assert_eq!(to.base_commit, last, "the target starts at the source's last commit");
    assert!(!h.s().ws_exists(&src), "the source's worktree is kept, though every change in it is committed");
    assert_eq!(res.summary.key_files, ["a.txt", "made.txt"]);
    let ws = &res.summary.workspace_state;
    for want in [crate::workspace::short(&last), "Changed by that session (2):\nM a.txt\nA made.txt"] {
        assert!(ws.contains(want), "the note does not say {want:?}:\n{ws}");
    }
    assert!(!ws.contains("Not committed"), "the note tells of uncommitted changes:\n{ws}");

    h.send(&to.id, "write own.txt mine").await;
    h.wait(&to.id, IDLE).await;
    let d = h.s().diff(&h.p, &GetDiffRequest { session_id: to.id.clone(), ..Default::default() }).await.unwrap();
    assert_eq!(d.stat.files_changed, 1, "the target's own diff: {:?}", d.stat);
}

/// TestHandoffKeepsUncommittedWork: changes no turn committed (made by
/// hand after it) come over too, and the source keeps them.
#[tokio::test]
async fn handoff_keeps_uncommitted_work() {
    let h = handoff_harness();
    let src = h.start("write made.txt hello").await;
    h.wait(&src, IDLE).await;
    let wt = h.s().ws_path(&src);
    let at = |f: &str| std::path::Path::new(&wt).join(f);
    std::fs::write(at("made.txt"), "by hand\n").unwrap();
    std::fs::write(at("new.txt"), "new\n").unwrap();
    std::fs::remove_file(at("a.txt")).unwrap();

    let res = h.handoff(&src).await;
    let to = h.s().ws_path(&res.target_session.session_id);
    file_is(&to, "made.txt", "by hand\n");
    file_is(&to, "new.txt", "new\n");
    file_is(&to, "a.txt", "");
    file_is(&wt, "new.txt", "new\n");
    let want = "Not committed yet (3):\nD a.txt\nM made.txt\n?? new.txt";
    let ws = &res.summary.workspace_state;
    assert!(ws.contains(want), "the note does not say {want:?}:\n{ws}");
}

/// TestHandoffKeepsTheStoppedTurnsWork: a turn under way is stopped, and
/// what it had written comes over: the handoff waits until the turn's end
/// has committed it.
#[tokio::test]
async fn handoff_keeps_the_stopped_turns_work() {
    let h = handoff_harness();
    let src = h.start("write half.txt done so far\nhang").await;
    let half = std::path::Path::new(&h.s().ws_path(&src)).join("half.txt");
    wait_for("the turn's file", || half.exists()).await;
    let res = h.handoff(&src).await;
    file_is(&h.s().ws_path(&res.target_session.session_id), "half.txt", "done so far\n");
    let f = h.last_turn(&src).failure;
    assert_eq!(f.kind, FailureKind::FAILURE_KIND_INTERRUPTED, "the source's turn ended with {f:?}");
}

/// TestHandoffOfAnArchivedSession: an archived source has no worktree any
/// more: its last snapshot stands in.
#[tokio::test]
async fn handoff_of_an_archived_session() {
    let h = handoff_harness();
    let src = h.start("write made.txt hello").await;
    h.wait(&src, IDLE).await;
    h.send(&src, "say no edits in this one").await;
    h.wait(&src, IDLE).await;
    h.s().archive(&h.p, &src).await.unwrap();
    assert!(!h.s().ws_exists(&src), "the worktree is still there");
    // The project's own folder is nobody's work here.
    let proj = h.n.st.project("demo").unwrap().unwrap();
    std::fs::write(std::path::Path::new(&proj.path).join("owners.txt"), "x\n").unwrap();
    let res = h.handoff(&src).await;
    file_is(&h.s().ws_path(&res.target_session.session_id), "made.txt", "hello\n");
    let s = &res.summary.workspace_state;
    assert!(s.contains("A made.txt") && !s.contains("owners.txt"), "the note:\n{s}");
}

/// TestHandoffKeepsTheBase: a source that changed nothing hands on the
/// commit it was started at, not the project's default.
#[tokio::test]
async fn handoff_keeps_the_base() {
    let h = handoff_harness();
    let proj = h.n.st.project("demo").unwrap().unwrap();
    let g = |args: &[&str]| crate::workspace::tests::git_out(&proj.path, args);
    g(&["checkout", "-q", "-b", "side"]);
    std::fs::write(std::path::Path::new(&proj.path).join("side.txt"), "side\n").unwrap();
    g(&["add", "."]);
    g(&["commit", "-q", "-m", "side"]);
    g(&["checkout", "-q", "-"]);
    let req = StartSessionRequest {
        project_id: "demo".into(),
        agent: "fake".into(),
        prompt: "say hi".into(),
        base_ref: "side".into(),
        ..Default::default()
    };
    let id = h.s().start(&h.p, &req).await.unwrap().session_id;
    h.wait(&id, IDLE).await;
    let res = h.handoff(&id).await;
    file_is(&h.s().ws_path(&res.target_session.session_id), "side.txt", "side\n");
    let s = &res.summary.workspace_state;
    assert!(s.contains("changed no files"), "the note:\n{s}");
}

/// TestHandoffInPlace: a source that works in place hands on its folder.
#[tokio::test]
async fn handoff_in_place() {
    let h = handoff_harness();
    let mut proj = h.n.st.project("demo").unwrap().unwrap();
    proj.workspace = aide_identity::pb::Workspace::WORKSPACE_IN_PLACE.into();
    h.n.st.put_project(&proj).unwrap();
    let src = h.start("write made.txt hello").await;
    h.wait(&src, IDLE).await;
    let res = h.handoff(&src).await;
    let to = h.row(&res.target_session.session_id);
    assert!(
        to.workspace == aide_identity::pb::Workspace::WORKSPACE_IN_PLACE && to.worktree == proj.path,
        "the target works in {} ({:?}), want in place in {}",
        to.worktree,
        to.workspace,
        proj.path
    );
    file_is(&proj.path, "made.txt", "hello\n");
    let s = &res.summary.workspace_state;
    assert!(s.contains("?? made.txt"), "the note:\n{s}");
}

/// TestHandoffTellsTheLatestHistory: the note's history is the end of the
/// conversation, however long it is.
#[tokio::test]
async fn handoff_tells_the_latest_history() {
    let h = handoff_harness();
    let src = h.start("say first").await;
    h.wait(&src, IDLE).await;
    let l = h.s().live(&src).unwrap();
    for _ in 0..600 {
        let ev = SessionEvent {
            kind: Some(Kind::AgentMessage(Box::new(aide_proto::aide::session::v1::AgentMessage {
                text: "working".into(),
                ..Default::default()
            }))),
            ..Default::default()
        };
        h.s().emit(&l, ev);
    }
    h.send(&src, "say the latest").await;
    h.wait(&src, IDLE).await;
    let s = h.handoff(&src).await.summary;
    assert!(
        s.history_summary.contains("say the latest"),
        "the history does not reach the last turn:\n{}",
        s.history_summary
    );
}

/// TestHandoffWaitsForTheTurn: a turn that does not stop is not handed off
/// half-done.
#[tokio::test]
async fn handoff_waits_for_the_turn() {
    let h = handoff_harness();
    let src = h.start("say one").await;
    h.wait(&src, IDLE).await;
    let l = h.s().live(&src).unwrap();
    l.mu.lock().unwrap().warming = true; // it never ends
    let req = aide_proto::aide::session::v1::HandoffSessionRequest {
        session_id: src.clone(),
        target_agent: "codex".into(),
        ..Default::default()
    };
    let res = h.s().handoff_until(&h.p, &req, Instant::now() + Duration::from_millis(300)).await;
    assert!(res.is_err(), "handed off: {:?}", res.map(|r| r.target_session));
    l.mu.lock().unwrap().warming = false;
}

// Restarting.

/// `noRestartProvider`: the fake agent saying it can neither restart nor
/// resume.
struct NoRestart;

#[async_trait::async_trait]
impl aide_provider::Provider for NoRestart {
    fn name(&self) -> String {
        "norestart".into()
    }
    async fn discover(&self, check: aide_provider::Check) -> aide_provider::Info {
        aide_provider::fake::Provider.discover(check).await
    }
    async fn start(
        &self,
        spec: aide_provider::StartSpec,
    ) -> std::result::Result<aide_provider::Started, aide_provider::Error> {
        aide_provider::fake::Provider.start(spec).await
    }
    fn observed_capabilities(&self) -> Option<(aide_provider::Capabilities, u32)> {
        Some((aide_provider::Capabilities::default(), 0))
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// TestRestartSessionPIDChangeAndContextPreserved (工单 #258): a real
/// subprocess (a fake pi): restart ends the old engine process and starts
/// one with another PID, the session's id, workspace and history kept; an
/// engine that can't is refused explicitly.
#[cfg(unix)]
#[tokio::test]
async fn restart_changes_the_pid_and_keeps_the_context() {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("pi");
    let script = r#"#!/bin/sh
if [ "$1" = "--version" ]; then echo "pi 0.9.1"; exit 0; fi
if [ "$1" = "--list-models" ]; then echo "anthropic/claude-sonnet-4-5"; exit 0; fi
while IFS= read -r line; do
  case "$line" in
    *'"type":"get_state"'*)
      echo '{"type":"response","command":"get_state","success":true,"data":{"sessionId":"pi-restart-1","sessionFile":"pi-restart-1.jsonl"}}'
      ;;
    *'"type":"prompt"'*)
      echo '{"type":"message_update","assistantMessageEvent":{"type":"text_delta","delta":"reply-ok"}}'
      echo '{"type":"agent_end"}'
      ;;
  esac
done
"#;
    aide_base::gofile::write_file(&bin, script.as_bytes(), 0o755).unwrap();
    let pi: Arc<dyn aide_provider::Provider> =
        Arc::new(aide_provider::pi::Provider::with_binary(bin.to_string_lossy().into_owned()));
    let h = harness_with(Limits::default_limits(), vec![("pi", pi)]);
    let sess = h.start_agent("pi", "turn one").await;
    h.wait(&sess, IDLE).await;
    let res = h.s().restart(&h.p, &sess).await.unwrap();
    assert!(
        res.previous_pid != 0 && res.new_pid != 0 && res.previous_pid != res.new_pid,
        "expected distinct non-zero PIDs across restart, got prev={} new={}",
        res.previous_pid,
        res.new_pid
    );
    assert!(res.session.session_id == sess && res.session.project_id == "demo", "{:?}", res.session);
    h.send(&sess, "turn two after restart").await;
    h.wait(&sess, IDLE).await;
    let (mut turn1, mut restarted, mut turn2) = (false, false, false);
    for ev in h.events(&sess) {
        match &ev.kind {
            Some(Kind::UserMessage(u)) => {
                turn1 |= u.text.contains("turn one");
                turn2 |= u.text.contains("turn two after restart");
            }
            Some(Kind::SessionRestarted(r)) => {
                restarted |= r.previous_pid == res.previous_pid && r.new_pid == res.new_pid;
            }
            _ => {}
        }
    }
    assert!(turn1 && restarted && turn2, "turn1={turn1} restarted={restarted} turn2={turn2}\n{}", h.dump(&sess));

    // An engine that can't is refused, not restarted silently.
    let h2 = harness_with(
        Limits::default_limits(),
        vec![("norestart", Arc::new(NoRestart) as Arc<dyn aide_provider::Provider>)],
    );
    let id = h2.start_agent("norestart", "say hi").await;
    h2.wait(&id, IDLE).await;
    let e = h2.s().restart(&h2.p, &id).await.unwrap_err();
    assert_eq!(
        (e.code, aide_peer::reason::of(&e)),
        (ErrorCode::FailedPrecondition, "restart_unsupported".into()),
        "{e:?}"
    );
}

/// `archivingApp`: the fake agent with an app of its own that keeps
/// whether each conversation is archived.
#[derive(Default)]
struct ArchivingApp {
    app: StdMutex<HashMap<String, bool>>,
}

impl ArchivingApp {
    fn set(&self, r: &str, v: bool) {
        self.app.lock().unwrap().insert(r.into(), v);
    }
    fn is(&self, r: &str) -> bool {
        self.app.lock().unwrap().get(r).copied().unwrap_or(false)
    }
}

#[async_trait::async_trait]
impl aide_provider::Provider for ArchivingApp {
    fn name(&self) -> String {
        "fake".into()
    }
    async fn discover(&self, check: aide_provider::Check) -> aide_provider::Info {
        aide_provider::fake::Provider.discover(check).await
    }
    async fn start(
        &self,
        spec: aide_provider::StartSpec,
    ) -> std::result::Result<aide_provider::Started, aide_provider::Error> {
        aide_provider::fake::Provider.start(spec).await
    }
    fn as_archiver(&self) -> Option<&dyn aide_provider::Archiver> {
        Some(self)
    }
    fn as_archive_reader(&self) -> Option<&dyn aide_provider::ArchiveReader> {
        Some(self)
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

#[async_trait::async_trait]
impl aide_provider::Archiver for ArchivingApp {
    async fn archive(
        &self,
        r: &str,
        archived: bool,
        _env: Option<Vec<String>>,
    ) -> std::result::Result<(), aide_provider::Error> {
        self.set(r, archived);
        Ok(())
    }
}

impl aide_provider::ArchiveReader for ArchivingApp {
    fn archived(&self, refs: &[String]) -> Option<HashMap<String, bool>> {
        Some(refs.iter().map(|r| (r.clone(), self.is(r))).collect())
    }
}

/// TestArchiveSync (工单 #67 rule 6): archived in Aide is archived in the
/// agent's own app; archived or unarchived there by the owner, Aide
/// follows at its next look; the first look only learns; what was seen is
/// kept.
#[tokio::test]
async fn archive_sync() {
    let app = Arc::new(ArchivingApp::default());
    let h = harness_with(Limits::default_limits(), vec![("fake", app.clone() as Arc<dyn aide_provider::Provider>)]);
    let owner = Principal::owner();
    let id = h.start("hello").await;
    h.wait(&id, IDLE).await;
    let mut r = String::new();
    wait_for("the provider ref", || {
        r = h.n.st.session(&id).ok().flatten().map(|s| s.provider_ref).unwrap_or_default();
        !r.is_empty()
    })
    .await;
    let status = || h.s().get(&owner, &id).unwrap().status;
    h.s().sync_archives().await; // the first look: learns, changes nothing
    assert_ne!(status(), ARCHIVED, "archived at the first look");
    // Archived in Aide: archived in the app too, and the next look leaves it so.
    h.s().archive(&owner, &id).await.unwrap();
    assert!(app.is(&r), "not archived in the app");
    h.s().sync_archives().await;
    assert_eq!(status(), ARCHIVED, "after a look");
    // Unarchived in the app by the owner: Aide follows.
    app.set(&r, false);
    h.s().sync_archives().await;
    assert_ne!(status(), ARCHIVED, "not unarchived after the app");
    // Archived in the app: Aide follows again.
    app.set(&r, true);
    h.s().sync_archives().await;
    assert_eq!(status(), ARCHIVED, "not archived after the app");
    assert!(std::path::Path::new(&h.s().archive_seen_path()).exists(), "what was seen is not kept");
}

/// TestSessionRescueAndProviderErrorRecycle's rescue (agy_integration_test,
/// M3.4), with the fake agent for Antigravity's: the rescued session works
/// in a worktree of its own with the original's committed files, its
/// package's secrets redacted and within budget, and says where it came
/// from, with the file the original's worktree had not committed.
#[tokio::test]
async fn session_rescue() {
    let mut h = harness(Limits::default_limits());
    h.p = Principal::owner();
    let secret = "sk-ant-api03-secretsecretsecretsecret123456";
    let s1 = h.start(&format!("write saved.txt step1\nsay finished step 1 with {secret}")).await;
    h.wait(&s1, IDLE).await;
    let orig_wt = h.s().ws_path(&s1);
    // An uncommitted file in s1's worktree before rescuing.
    std::fs::write(std::path::Path::new(&orig_wt).join("wip.txt"), "half-written\n").unwrap();
    let req = aide_proto::aide::session::v1::RescueSessionRequest {
        session_id: s1.clone(),
        idempotency_key: "rescue-key-1".into(),
        ..Default::default()
    };
    let starts = h.rec.starts.lock().unwrap().len();
    let rescued = h.s().rescue(&h.p, &req).await.unwrap();
    assert_eq!(rescued.rescued_from_session_id, s1);
    h.wait(&rescued.session_id, IDLE).await;
    let new_wt = h.s().ws_path(&rescued.session_id);
    assert_ne!(new_wt, orig_wt, "the rescued session's worktree is its own");
    file_is(&new_wt, "saved.txt", "step1\n");
    file_is(&new_wt, "wip.txt", "half-written\n");
    let spec = h.rec.starts.lock().unwrap()[starts].clone();
    assert!(!spec.prompt.contains(secret), "secret leaked into rescue prompt:\n{}", spec.prompt);
    assert!(
        spec.prompt.len() <= crate::rescue::MAX_RESCUE_BRIEF_BYTES + crate::kickoff::MAX_KICKOFF_PACK_BYTES + 256,
        "rescue prompt exceeded budget: {} bytes",
        spec.prompt.len()
    );
    let saw = h.events(&rescued.session_id).iter().any(|e| match &e.kind {
        Some(Kind::SessionRescued(r)) => r.from_session_id == s1,
        _ => false,
    });
    assert!(saw, "missing SessionRescued event on the rescued session:\n{}", h.dump(&rescued.session_id));
    // Asked again with the same key: the same session.
    assert_eq!(h.s().rescue(&h.p, &req).await.unwrap().session_id, rescued.session_id);
}

/// TestRollbackRefused: to the last turn, while a turn runs, and in
/// place, refused; to the base, every turn's file gone; the in-place
/// folder untouched.
#[tokio::test]
async fn rollback_refused() {
    let h = harness(Limits::default_limits());
    let rollback = async |id: &str, turn: u32| {
        let req =
            aide_proto::aide::session::v1::RollbackSessionRequest { session_id: id.into(), turn, ..Default::default() };
        h.s().rollback(&h.p, &req).await
    };
    let id = h.start("write n.txt one\nsay 1").await;
    h.wait(&id, IDLE).await;
    let e = rollback(&id, 1).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::InvalidArgument, "to the last turn: {e:?}");
    h.send(&id, "sleep 10s").await;
    h.wait(&id, SessionStatus::SESSION_STATUS_RUNNING).await;
    let e = rollback(&id, 0).await.unwrap_err();
    assert!(
        e.code == ErrorCode::FailedPrecondition && crate::text(&e).contains("interrupt it first"),
        "while running: {e:?}"
    );
    h.s().interrupt_session(&h.p, &id).unwrap();
    h.wait(&id, IDLE).await;
    rollback(&id, 0).await.expect("to the base");
    file_is(&h.s().ws_path(&id), "n.txt", "");

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_string_lossy().into_owned();
    h.n.st
        .put_project(&Project {
            id: "notes".into(),
            path: path.clone(),
            workspace: aide_identity::pb::Workspace::WORKSPACE_IN_PLACE.into(),
            ..Default::default()
        })
        .unwrap();
    let req = StartSessionRequest {
        project_id: "notes".into(),
        agent: "fake".into(),
        prompt: "write x.txt x\nsay x".into(),
        ..Default::default()
    };
    let ip = h.s().start(&h.p, &req).await.unwrap().session_id;
    h.wait(&ip, IDLE).await;
    h.send(&ip, "say y").await;
    h.wait(&ip, IDLE).await;
    let e = rollback(&ip, 1).await.unwrap_err();
    assert!(e.code == ErrorCode::FailedPrecondition && crate::text(&e).contains("works in place"), "in place: {e:?}");
    file_is(&path, "x.txt", "x\n");
}
// M3.7
#[path = "tests_m37.rs"]
mod m37;

// M3.5: questions_test, automations_test, hookforge_test's refusals.
#[path = "tests_m35.rs"]
mod m35;

// M3.3: continue_test, fork_test, checkpoints_test, rollbackplan_test,
// inplacediff_test, diffbinary_test and TestRollbackSnapshotReadErrors.
#[path = "tests_m33.rs"]
mod m33;

// M3.1: rooms_test, rooms_123_124_test, rooms_202_test, rooms_audit_test,
// roommove_test, roomresend_test, roomkeys_test and rooms_159_test's table.
#[path = "tests_m31.rs"]
mod m31;

// M2.6, the machine's side: pausedagents, hiddenagents, agentcategory, agentclient.
#[path = "tests_m26m.rs"]
mod m26m;

// A message sent while the agent works.
#[path = "steer_tests.rs"]
mod steer_tests;

// Sends and streams over a bad connection.
#[path = "weaknet_tests.rs"]
mod weaknet_tests;

// What races a send, an archive or a start.
#[path = "races_tests.rs"]
mod races_tests;

// What waits as aided restarts.
#[path = "restarted_tests.rs"]
mod restarted_tests;

// DSH's own sessions, through a stand-in for its plugin.
#[path = "dsh_tests.rs"]
mod dsh_tests;
pub(crate) use dsh_tests::{dsh_home_is, start_fake_bridge};

// The quota's reset and what waits for it.
#[path = "quota_tests.rs"]
mod quota_tests;

// What sessions run with: models, efforts, modes and defaults.
#[path = "settings_tests.rs"]
mod settings_tests;

// Coding agents' accounts and their plan usage.
#[path = "accounts_tests.rs"]
mod accounts_tests;

// Signing coding agents in from Aide, and their tests and updates.
#[cfg(unix)]
#[path = "logins_tests.rs"]
mod logins_tests;
