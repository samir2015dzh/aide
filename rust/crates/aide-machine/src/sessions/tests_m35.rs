//! M3.5's tests with M1.6's harness (a child of tests_m16, for it):
//! questions_test.go, automations_test.go and hookforge_test.go's
//! refusals. notify_test.go's and notify_239_test.go's are notify.rs's.

use std::sync::atomic::AtomicI64;

use aide_proto::aide::machine::v1::automation_run::Outcome;
use aide_proto::aide::machine::v1::automation_schedule::Kind as SchedKind;
use aide_proto::aide::machine::v1::{
    Automation, AutomationSchedule, ListAutomationsRequest, RunAutomationRequest, SaveAutomationRequest,
};
use aide_proto::aide::session::v1::{
    Answer, AnswerQuestionRequest, QuestionResolution, QuestionResolved, SessionStatus,
};
use jiff::tz::TimeZone;

use super::*;
use crate::automations::next_automation_run;

pub(super) const WAITING: SessionStatus = SessionStatus::SESSION_STATUS_WAITING_INPUT;

impl Harness {
    pub(super) async fn start_q(&self, prompt: &str, timeout: Option<u32>) -> String {
        let req = StartSessionRequest {
            project_id: "demo".into(),
            agent: "fake".into(),
            prompt: prompt.into(),
            question_timeout_seconds: timeout,
            ..Default::default()
        };
        self.s().start(&self.p, &req).await.unwrap().session_id
    }

    pub(super) fn resolved(&self, id: &str) -> Vec<QuestionResolved> {
        self.events(id)
            .iter()
            .filter_map(|e| match &e.kind {
                Some(Kind::QuestionResolved(r)) => Some((**r).clone()),
                _ => None,
            })
            .collect()
    }

    /// `sendNow`.
    pub(super) async fn send_now(&self, id: &str, text: &str) {
        self.s().send(&self.p, id, text, &[]).await.unwrap();
    }

    /// `turns`: the turns completed, and the statuses gone through.
    pub(super) fn turns(&self, id: &str) -> (Vec<TurnCompleted>, Vec<EnumValue<SessionStatus>>) {
        let ev = self.events(id);
        (ev.iter().filter_map(turn_of).cloned().collect(), ev.iter().filter_map(status_of).collect())
    }

    pub(super) fn audit_text(&self) -> String {
        let mut out = String::new();
        if let Ok(rd) = std::fs::read_dir(self._dir.path().join("audit")) {
            for e in rd.flatten() {
                out += &std::fs::read_to_string(e.path()).unwrap_or_default();
            }
        }
        out
    }
}

fn answer(sel: &[&str], text: &str) -> Answer {
    Answer { selected: sel.iter().map(|s| s.to_string()).collect(), text: text.into(), ..Default::default() }
}

fn ask_req(id: &str, answers: Vec<Answer>) -> AnswerQuestionRequest {
    AnswerQuestionRequest { session_id: id.into(), answers, ..Default::default() }
}

fn as_time(t: &buffa_types::google::protobuf::Timestamp) -> SystemTime {
    SystemTime::try_from(t.clone()).unwrap()
}

/// TestQuestionIsAnswered: the agent's question pauses the turn; the
/// answer resumes it.
#[tokio::test]
async fn question_is_answered() {
    let h = harness(Limits::default_limits());
    let id = h.start("say hi\nask Color|Which color?|Red,Blue\nsay done").await;
    let sess = h.wait(&id, WAITING).await;
    let q = sess.progress.pending_question.as_option().expect("a pending question");
    assert!(
        q.items.len() == 1
            && q.items[0].header == "Color"
            && q.items[0].options.len() == 2
            && q.expires_at.as_option().is_some()
            && as_time(&q.expires_at).duration_since(as_time(&q.asked_at)).unwrap()
                == crate::questions::DEFAULT_QUESTION_TIMEOUT,
        "pending question: {q:?}"
    );
    for bad in [answer(&["Green"], ""), answer(&[], "")] {
        let e = h.s().answer_question(&h.p, &ask_req(&id, vec![bad.clone()])).await.unwrap_err();
        assert_eq!(e.code, ErrorCode::InvalidArgument, "answer {bad:?}: {e:?}");
    }
    let at = h.events(&id).last().map_or(0, |e| e.seq);
    h.mark.lock().unwrap().insert(id.clone(), at);
    h.s().answer_question(&h.p, &ask_req(&id, vec![answer(&["blue"], "")])).await.unwrap();
    let sess = h.wait(&id, IDLE).await;
    h.said(&id, "answer: Blue").await;
    let tc = h.last_turn(&id);
    assert!(
        tc.result == "done" && tc.turn == 1 && sess.progress.pending_question.as_option().is_none(),
        "turn {tc:?}, pending {:?}",
        sess.progress.pending_question
    );
    let r = h.resolved(&id);
    assert!(
        r.len() == 1
            && r[0].resolution == QuestionResolution::QUESTION_RESOLUTION_ANSWERED
            && r[0].by == "c_test"
            && r[0].answers[0].selected[0] == "Blue",
        "resolved: {r:?}"
    );
    let e = h.s().answer_question(&h.p, &ask_req(&id, vec![answer(&[], "x")])).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::FailedPrecondition, "answer with no question: {e:?}");
}

/// TestMessageAnswersTheQuestion: a message sent while the agent waits is
/// the answer (an option it names, or free text); the owner may answer
/// too.
#[tokio::test]
async fn message_answers_the_question() {
    let h = harness(Limits::default_limits());
    let id = h.start("ask Color|Which color?|Red,Blue\nask Size|Which size?|S,M").await;
    h.wait(&id, WAITING).await;
    h.send_now(&id, "red").await;
    h.said(&id, "answer: Red").await;
    h.wait(&id, WAITING).await;
    h.s().answer_question(&Principal::owner(), &ask_req(&id, vec![answer(&[], "extra large")])).await.unwrap();
    h.said(&id, "answer: extra large").await;
    h.wait(&id, IDLE).await;
    let r = h.resolved(&id);
    assert!(r.len() == 2 && r[1].by == "owner", "resolved: {r:?}");
    let (completed, _) = h.turns(&id);
    assert_eq!(completed.len(), 1, "the answers are no turns of their own: {completed:?}");
}

/// TestUnansweredQuestion: nobody answering in time, the agent is told to
/// go on on its own; timeout 0: nobody will answer, so the agent is told
/// at once.
#[tokio::test]
async fn unanswered_question() {
    let h = harness(Limits::default_limits());
    let id = h.start_q("ask Color|Which color?|Red,Blue", Some(1)).await;
    h.wait(&id, WAITING).await;
    h.wait(&id, IDLE).await;
    let tc = h.last_turn(&id);
    assert!(tc.result.starts_with("declined: No one answered within 1s"), "turn: {tc:?}");
    let r = h.resolved(&id);
    assert!(r.len() == 1 && r[0].resolution == QuestionResolution::QUESTION_RESOLUTION_TIMED_OUT, "resolved: {r:?}");

    let id = h.start_q("ask Color|Which color?|Red,Blue", Some(0)).await;
    h.wait(&id, IDLE).await;
    let tc = h.last_turn(&id);
    assert!(tc.result.starts_with("declined: No one can answer questions"), "turn: {tc:?}");
    let (_, st) = h.turns(&id);
    assert!(!st.contains(&EnumValue::from(WAITING)), "waited although nobody answers: {st:?}");

    let id = h.start("ask Color|Which color?|Red,Blue").await;
    h.wait(&id, WAITING).await;
    let req = AnswerQuestionRequest { session_id: id.clone(), decline: true, ..Default::default() };
    h.s().answer_question(&h.p, &req).await.unwrap();
    h.wait(&id, IDLE).await;
    let tc = h.last_turn(&id);
    assert!(tc.result.starts_with("declined: The user declined to answer"), "turn: {tc:?}");
}

/// TestWaitingIsNotAStall: waiting for an answer is not a stall, nor time
/// spent on the turn.
#[tokio::test]
async fn waiting_is_not_a_stall() {
    let h = harness(limits(|l| {
        l.max_concurrent = 4;
        l.first_output_timeout = BIG;
        l.idle_timeout = Duration::from_millis(200);
        l.tool_timeout = BIG;
        l.turn_timeout = Duration::from_millis(400);
        l.idle_process_ttl = BIG;
    }));
    let id = h.start("ask Color|Which color?|Red,Blue\nsay done").await;
    h.wait(&id, WAITING).await;
    tokio::time::sleep(Duration::from_millis(700)).await;
    let s = h.s().get(&h.p, &id).unwrap();
    assert!(s.status == WAITING, "stopped while waiting: {:?}\n{}", s.status, h.dump(&id));
    h.send_now(&id, "Blue").await;
    h.wait(&id, IDLE).await;
    let tc = h.last_turn(&id);
    assert!(!tc.is_error && tc.result == "done", "turn: {tc:?}");
}

/// TestSecretAnswerIsNotRecorded: a secret answer reaches the agent but is
/// not recorded.
#[tokio::test]
async fn secret_answer_is_not_recorded() {
    let h = harness(Limits::default_limits());
    let id = h.start("ask-secret Token|Paste the deploy token").await;
    let sess = h.wait(&id, WAITING).await;
    assert!(sess.progress.pending_question.items[0].secret, "not marked secret");
    h.send_now(&id, "hunter2").await;
    h.said(&id, "answer: hunter2").await;
    let r = h.resolved(&id);
    assert!(r.len() == 1 && r[0].answers[0].text == "[secret]", "resolved: {r:?}");
}

/// TestInterruptWithdrawsQuestion: interrupting a waiting session
/// withdraws its question; the session stays.
#[tokio::test]
async fn interrupt_withdraws_question() {
    let h = harness(Limits::default_limits());
    let id = h.start("ask Color|Which color?|Red,Blue").await;
    h.wait(&id, WAITING).await;
    h.s().interrupt_session(&h.p, &id).unwrap();
    h.wait(&id, IDLE).await;
    let r = h.resolved(&id);
    assert!(r.len() == 1 && r[0].resolution == QuestionResolution::QUESTION_RESOLUTION_CANCELLED, "resolved: {r:?}");
}

/// TestHerActsOnEverySession: Her's grant (docs/her-team.md §6.1)
/// answers, stops, archives and unarchives a session another agent
/// started; an agent that only sees every task does none of it; renaming
/// and deleting stay the owner's.
#[tokio::test]
async fn her_acts_on_every_session() {
    let h = harness(Limits::default_limits());
    let all = |id: &str, her: &str| {
        Principal::client(
            id,
            Grant {
                grant_id: format!("g_{id}"),
                client_id: id.into(),
                machine_ids: vec!["*".into()],
                project_ids: vec!["*".into()],
                agents: vec!["*".into()],
                task_visibility: TaskVisibility::TASK_VISIBILITY_ALL.into(),
                her_machine_id: her.into(),
                ..Default::default()
            },
        )
    };
    let (other, her) = (all("c_other", ""), all("c_her", "m_her"));
    let id = h.start("ask Color|Which color?|Red,Blue\nsleep 30s\nsay done").await;
    h.wait(&id, WAITING).await;
    let req = ask_req(&id, vec![answer(&["Red"], "")]);
    let e = h.s().answer_question(&other, &req).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::PermissionDenied, "another agent answers: {e:?}");
    let e = h.s().interrupt_session(&other, &id).unwrap_err();
    assert_eq!(e.code, ErrorCode::PermissionDenied, "another agent stops it: {e:?}");
    h.s().answer_question(&her, &req).await.unwrap();
    h.said(&id, "answer: Red").await;
    let r = h.resolved(&id);
    assert!(r.len() == 1 && r[0].by == "c_her", "resolved: {r:?}");
    h.s().interrupt_session(&her, &id).unwrap();
    h.wait(&id, IDLE).await;
    let e = h.s().archive(&other, &id).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::PermissionDenied, "another agent archives it: {e:?}");
    let s = h.s().archive(&her, &id).await.unwrap();
    assert_eq!(s.status, ARCHIVED, "Her archives it");
    let s = h.s().unarchive(&her, &id).await.unwrap();
    assert_eq!(s.status, IDLE, "Her unarchives it");
    let e = h.s().rename(&her, &id, "hers now").await.unwrap_err();
    assert_eq!(e.code, ErrorCode::PermissionDenied, "Her renames it: {e:?}");
    let e = h.s().delete(&her, &id).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::PermissionDenied, "Her deletes it: {e:?}");
}

// automations_test.go

fn zone(name: &str) -> TimeZone {
    TimeZone::get(name).unwrap()
}

/// A wall-clock time in loc.
fn at(loc: &TimeZone, y: i16, mo: i8, d: i8, h: i8, mi: i8) -> SystemTime {
    at_s(loc, y, mo, d, h, mi, 0)
}

fn at_s(loc: &TimeZone, y: i16, mo: i8, d: i8, h: i8, mi: i8, s: i8) -> SystemTime {
    loc.to_zoned(jiff::civil::date(y, mo, d).at(h, mi, s, 0)).unwrap().timestamp().into()
}

fn utc(y: i16, mo: i8, d: i8, h: i8, mi: i8) -> SystemTime {
    at(&TimeZone::UTC, y, mo, d, h, mi)
}

fn sched(kind: SchedKind, hour: u32, minute: u32, weekday: u32) -> AutomationSchedule {
    AutomationSchedule { kind: kind.into(), hour, minute, weekday, ..Default::default() }
}

fn wall(t: SystemTime, loc: &TimeZone) -> jiff::Zoned {
    jiff::Timestamp::try_from(t).unwrap().to_zoned(loc.clone())
}

/// TestNextAutomationRun: each kind's next run on the machine's wall
/// clock, across the end of a week, and across clocks going forward and
/// back.
#[test]
fn next_automation_run_cases() {
    use SchedKind::*;
    let (sh, ny) = (zone("Asia/Shanghai"), zone("America/New_York"));
    // 2026-11-27 is a Friday.
    let cases: Vec<(&str, AutomationSchedule, SystemTime, &TimeZone, SystemTime)> = vec![
        (
            "hourly later this hour",
            sched(KIND_HOURLY, 0, 30, 0),
            at(&sh, 2026, 11, 27, 9, 10),
            &sh,
            at(&sh, 2026, 11, 27, 9, 30),
        ),
        (
            "hourly at its minute is the next hour",
            sched(KIND_HOURLY, 0, 30, 0),
            at(&sh, 2026, 11, 27, 9, 30),
            &sh,
            at(&sh, 2026, 11, 27, 10, 30),
        ),
        (
            "hourly past midnight",
            sched(KIND_HOURLY, 0, 5, 0),
            at(&sh, 2026, 11, 27, 23, 50),
            &sh,
            at(&sh, 2026, 11, 28, 0, 5),
        ),
        (
            "daily later today",
            sched(KIND_DAILY, 9, 0, 0),
            at(&sh, 2026, 11, 27, 8, 59),
            &sh,
            at(&sh, 2026, 11, 27, 9, 0),
        ),
        ("daily tomorrow", sched(KIND_DAILY, 9, 0, 0), at(&sh, 2026, 11, 27, 9, 0), &sh, at(&sh, 2026, 11, 28, 9, 0)),
        (
            "daily across the year",
            sched(KIND_DAILY, 0, 0, 0),
            at(&sh, 2026, 12, 31, 12, 0),
            &sh,
            at(&sh, 2027, 1, 1, 0, 0),
        ),
        (
            "weekdays Friday to Monday",
            sched(KIND_WEEKDAYS, 9, 0, 0),
            at(&sh, 2026, 11, 27, 10, 0),
            &sh,
            at(&sh, 2026, 11, 30, 9, 0),
        ),
        (
            "weekdays Saturday to Monday",
            sched(KIND_WEEKDAYS, 9, 0, 0),
            at(&sh, 2026, 11, 28, 8, 0),
            &sh,
            at(&sh, 2026, 11, 30, 9, 0),
        ),
        (
            "weekdays later today",
            sched(KIND_WEEKDAYS, 18, 15, 0),
            at(&sh, 2026, 11, 27, 10, 0),
            &sh,
            at(&sh, 2026, 11, 27, 18, 15),
        ),
        (
            "weekly wraps to Sunday",
            sched(KIND_WEEKLY, 8, 0, 0),
            at(&sh, 2026, 11, 27, 10, 0),
            &sh,
            at(&sh, 2026, 11, 29, 8, 0),
        ),
        ("weekly a week on", sched(KIND_WEEKLY, 8, 0, 5), at(&sh, 2026, 11, 27, 8, 0), &sh, at(&sh, 2026, 12, 4, 8, 0)),
        (
            "weekly later today",
            sched(KIND_WEEKLY, 20, 0, 5),
            at(&sh, 2026, 11, 27, 8, 0),
            &sh,
            at(&sh, 2026, 11, 27, 20, 0),
        ),
        // New York goes forward on 2026-03-08 (02:00 → 03:00) and back on
        // 2026-11-01 (02:00 → 01:00).
        (
            "daily on the day clocks go forward",
            sched(KIND_DAILY, 9, 0, 0),
            at(&ny, 2026, 3, 7, 10, 0),
            &ny,
            at(&ny, 2026, 3, 8, 9, 0),
        ),
        (
            "daily in the skipped hour runs once",
            sched(KIND_DAILY, 2, 30, 0),
            at(&ny, 2026, 3, 8, 0, 0),
            &ny,
            utc(2026, 3, 8, 7, 30),
        ),
        (
            "daily on the day clocks go back",
            sched(KIND_DAILY, 9, 0, 0),
            at(&ny, 2026, 10, 31, 10, 0),
            &ny,
            at(&ny, 2026, 11, 1, 9, 0),
        ),
        (
            "hourly across the skipped hour",
            sched(KIND_HOURLY, 0, 30, 0),
            at(&ny, 2026, 3, 8, 1, 45),
            &ny,
            at(&ny, 2026, 3, 8, 3, 30),
        ),
        (
            "hourly in the repeated hour runs again",
            sched(KIND_HOURLY, 0, 30, 0),
            utc(2026, 11, 1, 5, 40),
            &ny,
            utc(2026, 11, 1, 6, 30),
        ),
    ];
    for (name, s, from, loc, want) in cases {
        let got = next_automation_run(&s, from, loc);
        assert_eq!(got, Some(want), "{name}: from {} got {:?}", wall(from, loc), got.map(|g| wall(g, loc)));
    }
    // The weekly kind on each weekday lands on that day.
    let from = at(&sh, 2026, 11, 27, 12, 0);
    for wd in 0..7u32 {
        let got = next_automation_run(&sched(KIND_WEEKLY, 9, 0, wd), from, &sh).unwrap();
        let w = wall(got, &sh);
        assert!(
            w.weekday().to_sunday_zero_offset() as u32 == wd
                && got > from
                && got.duration_since(from).unwrap() <= Duration::from_secs(7 * 24 * 3600),
            "weekly on {wd}: {w}"
        );
    }
}

/// The clock autoHarness's automations run on.
struct TestClock(Arc<AtomicI64>);

impl TestClock {
    fn set(&self, t: SystemTime) {
        let ms = t.duration_since(SystemTime::UNIX_EPOCH).unwrap().as_millis() as i64;
        self.0.store(ms, AtomicOrdering::SeqCst);
    }
    fn get(&self) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_millis(self.0.load(AtomicOrdering::SeqCst) as u64)
    }
}

fn set_clock(n: &Machine, t: SystemTime, loc: Option<TimeZone>) -> TestClock {
    let c = TestClock(Arc::new(AtomicI64::new(0)));
    c.set(t);
    let cell = c.0.clone();
    *n.m3_5.autos.now.lock().unwrap() = Some(Arc::new(move || {
        SystemTime::UNIX_EPOCH + Duration::from_millis(cell.load(AtomicOrdering::SeqCst) as u64)
    }));
    *n.m3_5.autos.loc.lock().unwrap() = loc;
    c
}

/// `autoHarness`: a harness whose automations run on a clock the test
/// sets, its sessions the owner's.
fn auto_harness() -> (Harness, TestClock, TimeZone) {
    let mut h = harness(Limits::default_limits());
    // The audit log, as Open opens it.
    h.n.audit.open(&h._dir.path().join("audit"), Some(h.n.key.clone())).unwrap();
    let sh = zone("Asia/Shanghai");
    // A Monday.
    let clock = set_clock(&h.n, at(&sh, 2026, 11, 30, 8, 0), Some(sh.clone()));
    h.p = Principal::owner();
    (h, clock, sh)
}

fn new_automation(name: &str, prompt: &str, s: Option<AutomationSchedule>) -> Automation {
    Automation {
        name: name.into(),
        project_id: "demo".into(),
        agent: "fake".into(),
        prompt: prompt.into(),
        schedule: s.map(MessageField::some).unwrap_or_default(),
        ..Default::default()
    }
}

impl Harness {
    fn automation(&self, id: &str) -> Automation {
        let res = self.n.automations().unwrap();
        res.automations.into_iter().find(|a| a.automation_id == id).unwrap_or_else(|| panic!("no automation {id}"))
    }

    async fn must_save(&self, a: Automation) -> Automation {
        self.n.save_automation(Some(&a)).await.unwrap()
    }

    async fn enable(&self, mut a: Automation) -> Automation {
        a.enabled = true;
        self.n.save_automation(Some(&a)).await.unwrap()
    }
}

fn next_run(a: &Automation) -> Option<SystemTime> {
    a.next_run_at.as_option().map(as_time)
}

fn outcome(a: &Automation) -> Option<Outcome> {
    a.last_run.as_option().and_then(|r| r.outcome.as_known())
}

/// TestAutomationIsCreatedOff: a new automation is off whatever it says,
/// has no next run until turned on, and then runs at the next time its
/// schedule names.
#[tokio::test]
async fn automation_is_created_off() {
    let (h, _, sh) = auto_harness();
    let mut input = new_automation("早报", "say morning", Some(sched(SchedKind::KIND_WEEKDAYS, 9, 0, 0)));
    input.enabled = true;
    let a = h.n.save_automation(Some(&input)).await.unwrap();
    assert!(
        !a.automation_id.is_empty() && !a.enabled && next_run(&a).is_none() && a.created_at.as_option().is_some(),
        "created: {a:?}"
    );
    let mut a = h.enable(a).await;
    assert_eq!(next_run(&a), Some(at(&sh, 2026, 11, 30, 9, 0)));
    a.enabled = false;
    let a = h.n.save_automation(Some(&a)).await.unwrap();
    assert!(next_run(&a).is_none(), "turned off: {a:?}");
    assert!(h.audit_text().contains(r#""automation.create""#), "creating it is not in the audit log");
}

/// TestAutomationValidation: what an automation must have, said so.
#[tokio::test]
async fn automation_validation() {
    let (h, _, _) = auto_harness();
    let ok = || Some(sched(SchedKind::KIND_DAILY, 9, 0, 0));
    let repo = h._dir.path().join("codexonly");
    crate::workspace::tests::test_repo_at(&repo, &[]);
    h.n.st
        .put_project(&Project {
            id: "codexonly".into(),
            path: repo.to_string_lossy().into_owned(),
            agents: vec!["codex".into()],
            ..Default::default()
        })
        .unwrap();
    let with = |id: &str, project: &str, agent: &str| Automation {
        automation_id: id.into(),
        name: "x".into(),
        project_id: project.into(),
        agent: agent.into(),
        prompt: "say hi".into(),
        schedule: MessageField::some(sched(SchedKind::KIND_DAILY, 9, 0, 0)),
        ..Default::default()
    };
    let cases = vec![
        ("no name", new_automation(" ", "say hi", ok()), "name"),
        ("empty prompt", new_automation("x", "  \n", ok()), "prompt is empty"),
        ("no schedule", new_automation("x", "say hi", None), "give a schedule"),
        ("minute 60", new_automation("x", "say hi", Some(sched(SchedKind::KIND_HOURLY, 0, 60, 0))), "minute"),
        ("hour 24", new_automation("x", "say hi", Some(sched(SchedKind::KIND_DAILY, 24, 0, 0))), "hour"),
        ("weekday 7", new_automation("x", "say hi", Some(sched(SchedKind::KIND_WEEKLY, 9, 0, 7))), "weekday"),
        (
            "weekday on daily",
            new_automation("x", "say hi", Some(sched(SchedKind::KIND_DAILY, 9, 0, 3))),
            "only a weekly",
        ),
        ("unknown agent", with("", "demo", "nobody"), "unknown agent"),
        ("no project", with("", "gone", "fake"), "does not exist"),
        ("project not for the agent", with("", "codexonly", "fake"), "not set up for agent"),
        ("no such automation", with("au_x", "demo", "fake"), "no automation"),
    ];
    for (name, a, want) in cases {
        let r = h.n.save_automation(Some(&a)).await;
        assert!(r.as_ref().is_err_and(|e| crate::go_text(e).contains(want)), "{name}: {r:?}, want {want:?}");
    }
    assert!(h.n.automations().unwrap().automations.is_empty(), "kept some");
}

/// TestAutomationSchedulerStartsItsSession: at its time the scheduler
/// starts the session as the owner, titled for it, in its project with its
/// agent, records the run and plans the next; one turned off does not run.
#[tokio::test]
async fn automation_scheduler_starts_its_session() {
    let (h, clock, sh) = auto_harness();
    let daily = || Some(sched(SchedKind::KIND_DAILY, 9, 0, 0));
    let on = h.enable(h.must_save(new_automation("早报", "say morning", daily())).await).await;
    let off = h.must_save(new_automation("off", "say off", daily())).await;

    // 08:30: nothing is due.
    h.n.automation_tick(clock.get() + Duration::from_secs(30 * 60)).await;
    assert_eq!(h.rec.count(), 0, "started before its time");
    clock.set(at_s(&sh, 2026, 11, 30, 9, 0, 1));
    h.n.automation_tick(clock.get()).await;
    let a = h.automation(&on.automation_id);
    let r = a.last_run.as_option().expect("a run").clone();
    assert!(
        r.outcome == Outcome::OUTCOME_STARTED
            && !r.session_id.is_empty()
            && !r.manual
            && a.last_session_id == r.session_id,
        "run: {a:?}"
    );
    assert_eq!(next_run(&a), Some(at(&sh, 2026, 12, 1, 9, 0)));
    let s = h.wait(&r.session_id, IDLE).await;
    assert!(
        s.title == "定时：早报" && s.created_by == "owner" && s.project_id == "demo" && s.agent == "fake",
        "session: {s:?}"
    );
    assert_eq!(h.rec.count(), 1);
    assert!(h.automation(&off.automation_id).last_run.as_option().is_none(), "one turned off ran");
    // The same minute again starts nothing more.
    h.n.automation_tick(clock.get()).await;
    assert_eq!(h.rec.count(), 1, "ran twice");
    let audit = h.audit_text();
    assert!(
        audit.contains(r#""automation.run""#) && audit.contains(&r.session_id),
        "the run is not in the audit log:\n{audit}"
    );
}

/// TestAutomationMissedIsNotCaughtUp: due while the scheduler did not run,
/// a run is recorded missed once, not started, and the next one is planned
/// from now.
#[tokio::test]
async fn automation_missed_is_not_caught_up() {
    let (h, clock, sh) = auto_harness();
    let a = h
        .enable(h.must_save(new_automation("hourly", "say hi", Some(sched(SchedKind::KIND_HOURLY, 0, 15, 0)))).await)
        .await;
    // 08:15, 09:15, 10:15 and 11:15 went by.
    clock.set(at(&sh, 2026, 11, 30, 11, 40));
    h.n.automation_tick(clock.get()).await;
    let got = h.automation(&a.automation_id);
    let r = got.last_run.as_option().unwrap();
    assert!(
        outcome(&got) == Some(Outcome::OUTCOME_MISSED)
            && as_time(&r.at) == at(&sh, 2026, 11, 30, 8, 15)
            && r.session_id.is_empty(),
        "run: {r:?}"
    );
    assert_eq!(r.missed_count, 4, "run: {r:?}");
    assert_eq!(next_run(&got), Some(at(&sh, 2026, 11, 30, 12, 15)));
    assert_eq!(h.rec.count(), 0, "a missed run was caught up");
    // A minute late is still on time.
    clock.set(at(&sh, 2026, 11, 30, 12, 16));
    h.n.automation_tick(clock.get()).await;
    let got = h.automation(&a.automation_id);
    assert_eq!(outcome(&got), Some(Outcome::OUTCOME_STARTED), "run: {:?}", got.last_run);
    h.wait(&got.last_session_id, IDLE).await;
}

/// TestAutomationOneRunAtATime: due while its last session is still at
/// work, a run is skipped, saying so; run now is refused then.
#[tokio::test]
async fn automation_one_run_at_a_time() {
    let (h, clock, sh) = auto_harness();
    let a = h
        .enable(h.must_save(new_automation("slow", "sleep 20s", Some(sched(SchedKind::KIND_HOURLY, 0, 0, 0)))).await)
        .await;
    clock.set(at(&sh, 2026, 11, 30, 9, 0));
    h.n.automation_tick(clock.get()).await;
    let first = h.automation(&a.automation_id).last_run.session_id.clone();
    assert!(!first.is_empty(), "did not start");
    h.wait(&first, RUNNING).await;
    clock.set(at(&sh, 2026, 11, 30, 10, 0));
    h.n.automation_tick(clock.get()).await;
    let got = h.automation(&a.automation_id);
    assert!(
        outcome(&got) == Some(Outcome::OUTCOME_SKIPPED)
            && got.last_run.session_id == first
            && got.last_run.error.contains("still at work")
            && got.last_session_id == first,
        "run: {got:?}"
    );
    assert_eq!(h.rec.count(), 1);
    let e = h.n.run_automation(&a.automation_id).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::FailedPrecondition, "run now while at work: {e:?}");
    h.s().interrupt_session(&Principal::owner(), &first).unwrap();
    h.wait(&first, IDLE).await;
    clock.set(at(&sh, 2026, 11, 30, 11, 0));
    h.n.automation_tick(clock.get()).await;
    let got = h.automation(&a.automation_id);
    assert!(
        outcome(&got) == Some(Outcome::OUTCOME_STARTED) && got.last_session_id != first,
        "after it stopped: {got:?}"
    );
    let _ = h.s().interrupt_session(&h.p, &got.last_session_id);
    h.wait(&got.last_session_id, IDLE).await;
}

/// TestAutomationRunNow: run now works on one turned off, starting its
/// session and recording a manual run; a start that fails records why and
/// is said so, with the code the start gave (工单 #189).
#[tokio::test]
async fn automation_run_now() {
    let (h, _, _) = auto_harness();
    let a = h.must_save(new_automation("试跑", "say hello", Some(sched(SchedKind::KIND_WEEKLY, 9, 0, 1)))).await;
    let res = h.n.run_automation(&a.automation_id).await.unwrap();
    let ra = res.automation.as_option().unwrap();
    assert!(
        !res.session.session_id.is_empty()
            && outcome(ra) == Some(Outcome::OUTCOME_STARTED)
            && ra.last_run.manual
            && !ra.enabled,
        "run now: {res:?}"
    );
    let sid = res.session.session_id.clone();
    h.wait(&sid, IDLE).await;

    h.n.st.delete_project("demo").unwrap();
    let e = h.n.run_automation(&a.automation_id).await.unwrap_err();
    assert!(e.code == ErrorCode::NotFound && crate::go_text(&e).contains("demo"), "run now without its project: {e:?}");
    let got = h.automation(&a.automation_id);
    assert!(
        outcome(&got) == Some(Outcome::OUTCOME_FAILED) && !got.last_run.error.is_empty() && got.last_session_id == sid,
        "failed run: {got:?}"
    );
    let e = h.n.run_automation("au_nope").await.unwrap_err();
    assert_eq!(e.code, ErrorCode::NotFound, "unknown: {e:?}");
    h.n.delete_automation(&a.automation_id).unwrap();
    assert!(h.n.automations().unwrap().automations.is_empty(), "not deleted");
}

/// TestAutomationsAreKept: they, their last runs and their plans are kept
/// across a restart; a run planned before it and due long since is
/// missed.
#[tokio::test]
async fn automations_are_kept() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    crate::workspace::tests::test_repo_at(&repo, &[]);
    let sh = zone("Asia/Shanghai");
    let open = |t: SystemTime| {
        let (n, stop) =
            open_at(&dir.path().join("data"), Limits::default_limits(), Arc::new(Recorder::default()), Vec::new());
        set_clock(&n, t, Some(sh.clone()));
        (n, stop)
    };
    let (n, stop) = open(at(&sh, 2026, 11, 30, 8, 0));
    n.st.put_project(&Project {
        id: "demo".into(),
        path: repo.to_string_lossy().into_owned(),
        default_base_ref: "HEAD".into(),
        ..Default::default()
    })
    .unwrap();
    let mut a = n
        .save_automation(Some(&new_automation("kept", "say hi", Some(sched(SchedKind::KIND_DAILY, 9, 0, 0)))))
        .await
        .unwrap();
    a.enabled = true;
    let a = n.save_automation(Some(&a)).await.unwrap();
    stop.cancel();
    n.close();
    drop(n);

    // aided was down at 09:00.
    let now = at(&sh, 2026, 11, 30, 12, 0);
    let (n, stop) = open(now);
    let res = n.automations().unwrap();
    assert_eq!(res.automations.len(), 1, "after restart: {res:?}");
    let got = &res.automations[0];
    assert!(
        got.name == "kept"
            && got.enabled
            && next_run(got) == next_run(&a)
            && res.time_zone == "Asia/Shanghai"
            && res.utc_offset_seconds == 8 * 3600,
        "kept: {got:?} ({})",
        res.time_zone
    );
    n.automation_tick(now).await;
    let res = n.automations().unwrap();
    let got = &res.automations[0];
    assert!(
        outcome(got) == Some(Outcome::OUTCOME_MISSED) && next_run(got) == Some(at(&sh, 2026, 12, 1, 9, 0)),
        "after the tick: {got:?}"
    );
    stop.cancel();
    n.close();
}

/// TestAutomationsAreTheOwners: the admin service refuses agents.
#[tokio::test]
async fn automations_are_the_owners() {
    let (h, _, _) = auto_harness();
    let agent = test_client();
    let e = h.n.rpc_list_automations(agent.clone(), ListAutomationsRequest::default()).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::PermissionDenied, "list: {e:?}");
    let req = SaveAutomationRequest {
        automation: MessageField::some(new_automation("x", "say hi", Some(sched(SchedKind::KIND_DAILY, 9, 0, 0)))),
        ..Default::default()
    };
    let e = h.n.rpc_save_automation(agent.clone(), req).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::PermissionDenied, "save: {e:?}");
    let req = RunAutomationRequest { automation_id: "au_x".into(), ..Default::default() };
    let e = h.n.rpc_run_automation(agent, req).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::PermissionDenied, "run: {e:?}");
    h.n.rpc_list_automations(Principal::owner(), ListAutomationsRequest::default()).await.unwrap();
}

/// TestAutomationSaveRefusesWhatItsStartWould: a mode, effort, macro or
/// session reference every run's start would refuse is refused as it is
/// saved, not taken and then failed on at each run.
#[tokio::test]
async fn automation_save_refuses_what_its_start_would() {
    let (h, _, _) = auto_harness();
    let with = |mode: &str, effort: &str, prompt: &str| Automation {
        name: "x".into(),
        project_id: "demo".into(),
        agent: "fake".into(),
        mode: mode.into(),
        effort: effort.into(),
        prompt: prompt.into(),
        schedule: MessageField::some(sched(SchedKind::KIND_DAILY, 9, 0, 0)),
        ..Default::default()
    };
    let cases = [
        ("a mode the agent does not have", with("no-such-mode", "", "say hi"), "no session modes"),
        ("an effort the agent does not take", with("", "high", "say hi"), "no reasoning effort"),
        ("an unknown macro", with("", "", "!nosuchmacro do it"), "unknown macro"),
        ("a session that is not there", with("", "", "go on from #s_nothere"), "s_nothere"),
    ];
    for (name, a, want) in cases {
        let r = h.n.save_automation(Some(&a)).await;
        assert!(
            r.as_ref().is_err_and(|e| (e.code == ErrorCode::InvalidArgument || e.code == ErrorCode::NotFound)
                && crate::go_text(e).contains(want)),
            "{name}: {r:?}, want {want:?}"
        );
    }
    let mut a = h.must_save(with("", "", "!plan the work")).await;
    a.mode = "no-such-mode".into();
    let e = h.n.save_automation(Some(&a)).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::InvalidArgument, "changed to a mode it does not have: {e:?}");
    assert_eq!(h.automation(&a.automation_id).mode, "", "kept the change");
}

/// TestAutomationZoneFollowsTheComputer: the machine's zone changed while
/// aided runs (stood in for by $TZ, read as /etc/localtime's link is) is
/// the one the list names, with its offset, and the one the scheduler
/// plans by.
#[tokio::test]
async fn automation_zone_follows_the_computer() {
    let (h, clock, _) = auto_harness();
    *h.n.m3_5.autos.loc.lock().unwrap() = None; // the computer's
    clock.set(utc(2026, 11, 30, 0, 0));
    let before = std::env::var_os("TZ");
    for (z, offset) in [("Europe/Berlin", 3600), ("Asia/Shanghai", 8 * 3600), ("America/New_York", -5 * 3600)] {
        // SAFETY: the tests that read TZ are the automations' (this one
        // alone uses the computer's zone).
        unsafe { std::env::set_var("TZ", z) };
        let res = h.n.automations().unwrap();
        assert!(
            res.time_zone == z && res.utc_offset_seconds == offset,
            "in {z} the list says {} {}",
            res.time_zone,
            res.utc_offset_seconds
        );
        let a = h
            .enable(
                h.must_save(new_automation(
                    &format!("daily {z}"),
                    "say hi",
                    Some(sched(SchedKind::KIND_DAILY, 9, 0, 0)),
                ))
                .await,
            )
            .await;
        let got = wall(next_run(&a).unwrap(), &zone(z));
        assert!(got.hour() == 9 && got.minute() == 0, "in {z} daily 09:00 is planned at {got}");
    }
    match before {
        // SAFETY: as above.
        Some(v) => unsafe { std::env::set_var("TZ", v) },
        None => unsafe { std::env::remove_var("TZ") },
    }
}

/// TestAutomationGoneBeforeItsStart: one deleted, turned off or
/// rescheduled after the scheduler found it due, before its session
/// started, does not start one.
#[tokio::test]
async fn automation_gone_before_its_start() {
    let (h, clock, sh) = auto_harness();
    let daily = || Some(sched(SchedKind::KIND_DAILY, 9, 0, 0));
    let deleted = h.enable(h.must_save(new_automation("deleted", "say hi", daily())).await).await;
    let off = h.enable(h.must_save(new_automation("off", "say hi", daily())).await).await;
    let moved = h.enable(h.must_save(new_automation("moved", "say hi", daily())).await).await;
    let kept = h.enable(h.must_save(new_automation("kept", "say hi", daily())).await).await;
    clock.set(at_s(&sh, 2026, 11, 30, 9, 0, 1));
    let due = h.n.due_automations(clock.get());
    assert_eq!(due.len(), 4, "due: {due:?}");
    h.n.delete_automation(&deleted.automation_id).unwrap();
    let mut off = h.automation(&off.automation_id);
    off.enabled = false;
    h.must_save(off.clone()).await;
    let mut moved = h.automation(&moved.automation_id);
    moved.schedule = MessageField::some(sched(SchedKind::KIND_DAILY, 10, 0, 0));
    h.must_save(moved.clone()).await;
    for d in due {
        h.n.start_due(d, clock.get()).await;
    }
    assert!(h.automation(&off.automation_id).last_run.as_option().is_none(), "turned off ran");
    assert!(h.automation(&moved.automation_id).last_run.as_option().is_none(), "rescheduled ran");
    let got = h.automation(&kept.automation_id);
    assert_eq!(outcome(&got), Some(Outcome::OUTCOME_STARTED), "kept: {:?}", got.last_run);
    h.wait(&got.last_session_id, IDLE).await;
    assert_eq!(h.rec.count(), 1);
    assert!(h.n.m3_5.autos.mu.lock().unwrap().is_empty(), "still busy");
}

/// TestAutomationDueWhileARunNowStarts: a run due while run now is
/// starting its session waits for it, then is skipped for that session:
/// not recorded with the session before's, then over by run now's.
#[tokio::test]
async fn automation_due_while_a_run_now_starts() {
    let (h, clock, sh) = auto_harness();
    let a = h
        .enable(h.must_save(new_automation("slow", "sleep 20s", Some(sched(SchedKind::KIND_HOURLY, 0, 0, 0)))).await)
        .await;
    clock.set(at(&sh, 2026, 11, 30, 9, 0));
    h.n.automation_tick(clock.get()).await;
    let first = h.automation(&a.automation_id).last_session_id;
    h.wait(&first, RUNNING).await;
    let _ = h.s().interrupt_session(&h.p, &first);
    h.wait(&first, IDLE).await;

    // 10:00 comes due while run now is starting its session.
    h.n.m3_5.autos.mu.lock().unwrap().insert(a.automation_id.clone());
    clock.set(at(&sh, 2026, 11, 30, 10, 0));
    let before = h.automation(&a.automation_id);
    h.n.automation_tick(clock.get()).await;
    let got = h.automation(&a.automation_id);
    assert!(
        got.last_run == before.last_run && next_run(&got) == Some(clock.get()),
        "judged while run now starts: {got:?}"
    );
    h.n.m3_5.autos.mu.lock().unwrap().remove(&a.automation_id);
    // Its start, done.
    let res = h.n.run_automation(&a.automation_id).await.unwrap();
    let manual = res.session.session_id.clone();
    h.wait(&manual, RUNNING).await;
    clock.set(clock.get() + Duration::from_secs(30));
    h.n.automation_tick(clock.get()).await;
    let got = h.automation(&a.automation_id);
    assert!(
        outcome(&got) == Some(Outcome::OUTCOME_SKIPPED)
            && got.last_run.session_id == manual
            && got.last_session_id == manual,
        "after run now: {got:?}"
    );
    assert_eq!(next_run(&got), Some(at(&sh, 2026, 11, 30, 11, 0)));
    let _ = h.s().interrupt_session(&h.p, &manual);
    h.wait(&manual, IDLE).await;
}

// hookforge_test.go

/// TestForgedHookEventRefused (工单 #297 #1), its refusals: a HookEvent
/// sealed by anyone who can seal to this inbox (an agent of the owner's
/// that knows the hook's id) is refused before it reaches a room. That one
/// the relay says its hook put in the post office lands in the room waits
/// for the rooms (M3.1).
#[tokio::test]
async fn forged_hook_event_refused() {
    use aide_proto::aide::inbox::v1::HookEvent;
    use aide_proto::aide::relay::v1::SealedMessage;
    let h = harness(Limits::default());
    h.n.hook_book().lock().unwrap().hooks.insert(
        "hk_1".into(),
        crate::hooks::HookRecord {
            id: "hk_1".into(),
            room_id: "r_1".into(),
            name: "部署通知".into(),
            kind: "generic".into(),
            url: String::new(),
            created_at: Default::default(),
            secret_at: Default::default(),
            hint: String::new(),
        },
    );
    for sender in ["", "c_muse", "hook:hk_2", "m_other"] {
        let id = format!("msg_01forged{sender}");
        let ev = HookEvent {
            hook_id: "hk_1".into(),
            receipt_id: id.clone(),
            source: "generic".into(),
            text: "上线了".into(),
            ..Default::default()
        };
        let sm = SealedMessage { message_id: id, sender: sender.into(), ..Default::default() };
        assert_eq!(h.n.take_hook_event(&sm, &ev).await, "refused", "a hook event from {sender:?}");
    }
    // Its own, with no room here (M3.1): refused, not kept for later.
    let ev = HookEvent {
        hook_id: "hk_1".into(),
        receipt_id: "msg_01real".into(),
        text: "上线了".into(),
        ..Default::default()
    };
    let sm = SealedMessage { message_id: "msg_01real".into(), sender: "hook:hk_1".into(), ..Default::default() };
    assert_eq!(h.n.take_hook_event(&sm, &ev).await, "refused");
}

/// An automation's runs are listed newest first with what came of each:
/// the ones missed while aided did not run (once, with how many), one that
/// succeeded, one that failed, one at work and one skipped; what the owner
/// says later in a run's session changes nothing, a session deleted is said
/// gone, and the history goes with the automation.
/// TestAutomationRunHistory.
#[tokio::test]
async fn automation_run_history() {
    let (h, clock, sh) = auto_harness();
    let hourly = sched(SchedKind::KIND_HOURLY, 0, 15, 0);
    let a = h.enable(h.must_save(new_automation("hourly", "say hi", Some(hourly))).await).await;
    let id = &a.automation_id;
    let on = |hh, mm| at(&sh, 2026, 11, 30, hh, mm);
    let tick = async |hh, mm| {
        clock.set(on(hh, mm));
        h.n.automation_tick(clock.get()).await;
        h.automation(id).last_session_id.clone()
    };
    let prompt = async |text: &str| {
        let mut a = h.automation(id);
        a.prompt = text.into();
        h.must_save(a).await;
    };
    // 08:15, 09:15, 10:15 and 11:15 went by while aided was not running.
    tick(11, 40).await;
    let ok = tick(12, 15).await;
    h.wait(&ok, IDLE).await;
    prompt("fail no luck").await;
    let failed = tick(13, 15).await;
    h.wait(&failed, IDLE).await;
    prompt("sleep 1m").await;
    let slow = tick(14, 15).await;
    h.wait(&slow, RUNNING).await;
    tick(15, 15).await; // while the slow one is at work

    let runs = || h.n.automation_runs(id).unwrap().runs;
    wait_for("the ended runs' ends", || {
        runs().iter().all(|r| {
            r.session_id.is_empty()
                || r.session_id == slow
                || r.ended_at.is_set()
                || r.outcome != Outcome::OUTCOME_STARTED
        })
    })
    .await;
    let rs = runs();
    assert_eq!(rs.len(), 5, "{rs:?}");
    let (skipped, running, bad, good, missed) = (&rs[0], &rs[1], &rs[2], &rs[3], &rs[4]);
    assert!(
        missed.outcome == Outcome::OUTCOME_MISSED
            && missed.missed_count == 4
            && missed.scheduled_for.as_option().map(as_time) == Some(on(8, 15))
            && !missed.error.is_empty(),
        "missed: {missed:?}"
    );
    let unsaid = FailureKind::FAILURE_KIND_UNSPECIFIED;
    assert!(
        good.outcome == Outcome::OUTCOME_STARTED
            && good.session_id == ok
            && good.scheduled_for.as_option().map(as_time) == Some(on(12, 15))
            && good.ended_at.is_set()
            && good.failure == unsaid,
        "succeeded: {good:?}"
    );
    assert!(bad.session_id == failed && bad.ended_at.is_set() && bad.failure != unsaid, "failed: {bad:?}");
    assert!(running.session_id == slow && running.ended_at.is_unset(), "running: {running:?}");
    assert!(
        skipped.outcome == Outcome::OUTCOME_SKIPPED
            && skipped.session_id == slow
            && skipped.scheduled_for.as_option().map(as_time) == Some(on(15, 15)),
        "skipped: {skipped:?}"
    );

    let turns = h.s().get(&h.p, &ok).unwrap().progress.turn_count;
    h.send(&ok, "fail later").await;
    wait_for("the later turn", || {
        let s = h.s().get(&h.p, &ok).unwrap();
        s.status == IDLE && s.progress.turn_count > turns
    })
    .await;
    assert_eq!(runs()[3].failure, unsaid, "a later turn changed the run");
    h.s().interrupt_session(&h.p, &slow).unwrap();
    h.wait(&slow, IDLE).await;

    h.s().archive(&h.p, &ok).await.unwrap();
    h.s().delete(&h.p, &ok).await.unwrap();
    let rs = runs();
    assert!(rs[3].session_gone, "a deleted session: {:?}", rs[3]);
    assert!(!rs[2].session_gone, "a kept session reads as gone: {:?}", rs[2]);

    h.n.delete_automation(id).unwrap();
    assert_eq!(h.n.automation_runs(id).expect_err("runs of a deleted automation").code, ErrorCode::NotFound);
    assert!(h.n.load_runs(id).unwrap().is_empty(), "history kept");
}

/// 200 runs at most, and none older than 90 days. TestTrimRuns.
#[test]
fn trim_runs_kept() {
    use crate::automationruns::{AUTOMATION_RUNS_KEPT, trim_runs};
    let now = utc(2026, 12, 11, 0, 0);
    let runs = |n: u32, every: u64| -> Vec<aide_proto::aide::machine::v1::AutomationRun> {
        let one = |i: u32| aide_proto::aide::machine::v1::AutomationRun {
            at: MessageField::some(crate::checks::timestamp(now - i * Duration::from_secs(every))),
            ..Default::default()
        };
        (0..n).map(one).collect()
    };
    assert_eq!(trim_runs(runs(300, 3600), now).len(), AUTOMATION_RUNS_KEPT, "of 300 hourly runs");
    assert_eq!(trim_runs(runs(100, 24 * 3600), now).len(), 91, "of 100 daily runs: 90 days");
}

/// 工单 #265: a one-time automation is kept as it was saved, deferring its
/// run while offline included, and its next run is its own time.
/// TestScheduledOnceAndOfflineDeferral.
#[tokio::test]
async fn scheduled_once_and_offline_deferral() {
    let h = harness(Limits::default());
    let once = |t: SystemTime| AutomationSchedule {
        kind: SchedKind::KIND_ONCE.into(),
        run_at: MessageField::some(crate::checks::timestamp(t)),
        ..Default::default()
    };
    let past = SystemTime::now() - Duration::from_secs(120);
    let a = Automation {
        enabled: true,
        defer_when_offline: true,
        ..new_automation("One-shot deferred check", "run deferred check", Some(once(past)))
    };
    let saved = h.must_save(a).await;
    assert!(saved.schedule.kind == SchedKind::KIND_ONCE && saved.defer_when_offline, "{saved:?}");
    let soon = SystemTime::UNIX_EPOCH
        + Duration::from_secs(SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_secs() + 900);
    assert_eq!(next_automation_run(&once(soon), SystemTime::now(), &TimeZone::UTC), Some(soon));
}
