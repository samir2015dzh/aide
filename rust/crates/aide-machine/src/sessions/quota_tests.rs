//! A session the quota ended: when it resets, the resume that waits for
//! it, a switch of accounts, and the warm-up's own turn: quotareset_test.go,
//! quotaresume_test.go and quotawarm_test.go's TestQuotaWarmTurn.

use aide_proto::aide::machine::v1::{
    ClaudeUsage, QuotaRecoveryPolicy, SetQuotaRecoveryPolicyRequest, TriggerQuotaRecoveryRequest, UsageWindow,
};
use aide_proto::aide::session::v1::{Failure, FailureKind, ListSessionsRequest, ResetSource};
use buffa::MessageField;

use super::*;
use crate::checks::timestamp;
use crate::rooms::time_of;

const HIT: &str = "fail you've hit your limit";

/// A harness whose sessions are the owner's, as the apps and the machine
/// itself ask.
fn owned() -> Harness {
    let mut h = harness(Limits::default_limits());
    h.p = Principal::owner();
    h
}

fn window(key: &str, used: f64, resets: SystemTime) -> UsageWindow {
    UsageWindow {
        key: key.into(),
        utilization: used,
        resets_at: MessageField::some(timestamp(resets)),
        ..Default::default()
    }
}

/// t to the second, as Go's `Truncate(time.Second)`.
fn to_second(t: SystemTime) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(t.duration_since(SystemTime::UNIX_EPOCH).unwrap().as_secs())
}

impl Harness {
    fn quota_waits(&self, id: &str) -> bool {
        self.n.m4_1.qr.lock().unwrap().resume_at.contains_key(id)
    }

    fn turn_count(&self, id: &str) -> u32 {
        self.s().get(&self.p, id).unwrap().progress.turn_count
    }

    /// The session waits for its quota's reset.
    async fn wait_reset(&self, id: &str) {
        let req =
            TriggerQuotaRecoveryRequest { session_id: id.into(), mode: "wait_reset".into(), ..Default::default() };
        self.n.trigger_quota_recovery(&self.p, &req).await.unwrap();
        assert!(self.quota_waits(id), "no resume waits");
    }

    fn quota_policy(&self, p: QuotaRecoveryPolicy) {
        let p = QuotaRecoveryPolicy { agent: "fake".into(), ..p };
        let req = SetQuotaRecoveryPolicyRequest { policy: MessageField::some(p), ..Default::default() };
        self.n.set_quota_recovery_policy(&req).unwrap();
    }

    fn fake_usage(&self, windows: Vec<UsageWindow>) {
        self.n.acc().agent_usage.insert("fake".into(), ClaudeUsage { windows, ..Default::default() });
    }
}

/// TestQuotaResumeTimer (工单 #297 #4): the resume after a quota reset goes
/// by the wall clock (the computer slept), is kept over a restart, goes
/// away with a message, an interrupt or an archive, counts again from none
/// once a turn went through, and waits for the window that ran out.
#[tokio::test]
async fn quota_resume_timer() {
    let h = owned();
    let n = &h.n;
    let wall = Arc::new(StdMutex::new(SystemTime::now()));
    {
        let mut qr = n.m4_1.qr.lock().unwrap();
        let w = wall.clone();
        qr.now = Some(Arc::new(move || *w.lock().unwrap()));
        qr.look = Some(Duration::from_millis(20));
    }
    let sleep = |d: Duration| *wall.lock().unwrap() += d;
    // The reset is reckoned from the real time: by a clock left ahead by
    // sleep it would be due at once.
    let wait = async |id: &str| {
        *wall.lock().unwrap() = SystemTime::now();
        h.wait_reset(id).await;
    };

    let id = h.start(HIT).await;
    h.wait(&id, IDLE).await;
    wait(&id).await;

    // Kept: a restart has it wait again.
    n.stop_quota_resumes();
    {
        let mut qr = n.m4_1.qr.lock().unwrap();
        qr.resume_at.clear();
        qr.resume_turn.clear();
        qr.resume_count.clear();
    }
    n.load_quota_resumes();
    assert!(h.quota_waits(&id), "the resume is gone after a restart");
    // The reset is 15 minutes away; a look finds nothing due.
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(h.turn_count(&id), 1, "resumed before the reset");
    // The computer slept past it: its timer did not see the time go by,
    // the wall clock did.
    sleep(BIG);
    wait_for("the resume by the wall clock", || h.turn_count(&id) >= 2).await;
    h.wait(&id, IDLE).await;
    let counted = n.m4_1.qr.lock().unwrap().resume_count.get(&id).copied();
    assert!(!h.quota_waits(&id) && counted.is_none(), "after a turn that went through: count {counted:?}");

    // A message, an interrupt, an archive: nothing waits any more.
    wait(&id).await;
    h.send(&id, "say by hand").await;
    assert!(!h.quota_waits(&id), "a message left the resume waiting");
    h.wait(&id, IDLE).await;
    wait(&id).await;
    h.s().interrupt_session(&h.p, &id).unwrap();
    assert!(!h.quota_waits(&id), "an interrupt left the resume waiting");
    // A resume for a turn since gone by is not sent.
    let at = *wall.lock().unwrap();
    n.schedule_quota_resume(&id, at, h.turn_count(&id) - 1, None);
    sleep(Duration::from_secs(60));
    wait_for("the resume for an earlier turn to go", || !h.quota_waits(&id)).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(h.turn_count(&id), 3, "a resume for an earlier turn");
    wait(&id).await;
    h.s().archive(&h.p, &id).await.unwrap();
    assert!(!h.quota_waits(&id), "an archive left the resume waiting");

    // The week's window ran out: not the five hours' reset.
    let now = SystemTime::now();
    h.fake_usage(vec![window("five_hour", 40.0, now + BIG), window("seven_day", 100.0, now + 72 * BIG)]);
    let at = n.next_quota_reset_time("fake", 0);
    assert!(at >= now + 72 * BIG, "resumes at {at:?}, before the week's reset");
}

/// TestSwitchAccountLeavesATurnUnderWay (工单 #297 #23): switching the
/// account of a session whose turn is under way is refused, and the turn
/// goes on; an idle session's is not refused for it.
#[tokio::test]
async fn switch_account_leaves_a_turn_under_way() {
    let h = harness(Limits::default_limits());
    h.quota_policy(QuotaRecoveryPolicy {
        auto_switch_account: true,
        auto_switch_risk_acknowledged: true,
        ..Default::default()
    });
    let id = h.start("say working\nsleep 60s").await;
    h.wait(&id, RUNNING).await;
    let req =
        TriggerQuotaRecoveryRequest { session_id: id.clone(), mode: "switch_account".into(), ..Default::default() };
    let e = h.n.trigger_quota_recovery(&h.p, &req).await.unwrap_err();
    assert_eq!(aide_peer::reason::of(&e), "turn_in_progress", "switching a running session's account: {e}");
    assert_eq!(h.s().get(&h.p, &id).unwrap().status, RUNNING, "the turn was cut off");
    h.s().interrupt_session(&h.p, &id).unwrap();
    h.wait(&id, IDLE).await;
    if let Err(e) = h.n.trigger_quota_recovery(&h.p, &req).await {
        assert_ne!(aide_peer::reason::of(&e), "turn_in_progress", "an idle session refused: {e}");
    }
}

/// TestAutoResumeTurnedOnLater (工单 #293): auto-resume turned on after the
/// quota stopped a session schedules that session's resume as well; one
/// that went on since, or that failed otherwise, is not resumed, and
/// turning it on again schedules none twice.
#[tokio::test]
async fn auto_resume_turned_on_later() {
    let h = owned();
    let stopped = h.start(HIT).await;
    h.wait(&stopped, IDLE).await;
    let other = h.start("fail something else broke").await;
    h.wait(&other, IDLE).await;
    let went_on = h.start(HIT).await;
    h.wait(&went_on, IDLE).await;
    h.send(&went_on, "say by hand").await;
    h.wait(&went_on, IDLE).await;
    assert!(!h.quota_waits(&stopped), "scheduled while auto-resume was off");
    let set = |on: bool| {
        h.quota_policy(QuotaRecoveryPolicy {
            auto_resume_on_reset: on,
            ..crate::quotarecovery::default_policy("fake")
        });
    };
    set(true);
    assert!(h.quota_waits(&stopped), "the one the quota stopped does not wait");
    assert!(!h.quota_waits(&other), "one that failed otherwise waits");
    assert!(!h.quota_waits(&went_on), "one that went on waits");
    let s = h.s().get(&h.p, &stopped).unwrap();
    assert!(s.quota_resume_at.is_set(), "the session does not say when it resumes");
    let at = || h.n.m4_1.qr.lock().unwrap().resume_at.get(&stopped).copied();
    let first = at();
    set(false);
    set(true);
    assert_eq!(at(), first, "rescheduled");
}

/// TestQuotaResetOnTheSession (工单 #293): a session that failed on its
/// quota carries when the quota resets, kept with the failure (its turn's,
/// and the session's last), and when the machine resumes it, while it is
/// scheduled.
#[tokio::test]
async fn quota_reset_on_the_session() {
    let h = owned();
    let n = &h.n;

    // The agent says when: exact.
    let before = SystemTime::now();
    let id = h.start("quota 2h").await;
    let s = h.wait(&id, IDLE).await;
    let f = s.progress.last_failure.clone();
    assert_eq!(f.kind, FailureKind::FAILURE_KIND_QUOTA, "{f:?}");
    assert_eq!(f.reset_source, ResetSource::RESET_SOURCE_AGENT, "{f:?}");
    let at = time_of(&f.resets_at);
    assert!(
        at >= to_second(before + 2 * BIG) && at <= SystemTime::now() + 2 * BIG,
        "resets at {at:?}, two hours after {before:?}"
    );
    assert_eq!(h.last_turn(&id).failure.resets_at, f.resets_at, "the turn's failure");
    // Kept: as the store reads it back.
    let row = n.st.session(&id).unwrap().unwrap();
    assert_eq!(row.progress.last_failure.resets_at, f.resets_at, "stored");
    assert_eq!(row.progress.last_failure.reset_source, ResetSource::RESET_SOURCE_AGENT);
    assert!(!s.quota_resume_at.is_set(), "a resume scheduled with the policy off");

    // The week's window is used up, the agent says nothing: that window's
    // reset.
    let week = to_second(SystemTime::now() + 72 * BIG);
    h.fake_usage(vec![window("five_hour", 40.0, SystemTime::now() + BIG), window("seven_day", 100.0, week)]);
    // With the owner's policy on, the machine schedules the resume.
    h.quota_policy(QuotaRecoveryPolicy { auto_resume_on_reset: true, ..Default::default() });
    let id = h.start(HIT).await;
    let s = h.wait(&id, IDLE).await;
    let f = &s.progress.last_failure;
    assert_eq!(time_of(&f.resets_at), week, "{f:?}");
    assert_eq!(f.reset_source, ResetSource::RESET_SOURCE_USAGE_WINDOW);
    let get = || h.s().get(&h.p, &id).unwrap();
    wait_for("the scheduled resume on the session", || get().quota_resume_at.is_set()).await;
    let at = time_of(&get().quota_resume_at);
    assert!(at >= week && at <= week + Duration::from_secs(60), "resumes at {at:?}, the week resets at {week:?}");
    // Listed so too.
    let (list, _) = h.s().list(&h.p, &ListSessionsRequest::default()).unwrap();
    let x = list.iter().find(|x| x.session_id == id).expect("not listed");
    assert!(x.quota_resume_at.is_set(), "listed without its scheduled resume");
    // A message drops it.
    h.send(&id, "say by hand").await;
    h.wait(&id, IDLE).await;
    assert!(!get().quota_resume_at.is_set(), "still scheduled after a message");
}

/// TestRateLimitRetrySaysWhen (工单 #293 #4): a turn waiting to retry after
/// a rate limit says when it retries.
#[tokio::test]
async fn rate_limit_retry_says_when() {
    let minute = Duration::from_secs(60);
    let h = harness(retry_limits(minute));
    let before = SystemTime::now();
    let id = h.start(&format!("fail-times 1 {CAPACITY}\nsay done")).await;
    h.wait_retry(&id).await;
    let events = h.events(&id);
    let f: &Failure = events
        .iter()
        .filter_map(error_of)
        .rfind(|x| x.message.contains("retrying in"))
        .and_then(|x| x.failure.as_option())
        .expect("the retry note's failure");
    assert_eq!(f.reset_source, ResetSource::RESET_SOURCE_RETRY, "{f:?}");
    let at = time_of(&f.resets_at);
    assert!(
        at >= before + minute - Duration::from_secs(1) && at <= SystemTime::now() + minute,
        "retries at {at:?}, a minute after {before:?}"
    );
    h.s().interrupt_session(&h.p, &id).unwrap();
    h.wait(&id, IDLE).await;
}

/// TestQuotaWarmTurn: the turn itself, through a provider: its prompt,
/// model and effort, nothing kept (ephemeral), no tool allowed.
#[tokio::test]
async fn quota_warm_turn() {
    let rec = Arc::new(Recorder::default());
    let h = harness_with(Limits::default_limits(), vec![("claude", rec.clone())]);
    let res = h.n.quota_warm_turn("claude", "haiku", "").await;
    assert_eq!(res.err, None);
    assert_eq!(rec.count(), 1);
    let spec = rec.spec(0);
    assert!(
        spec.prompt == crate::quotawarm::QUOTA_WARM_PROMPT
            && spec.model == "haiku"
            && spec.ephemeral
            && spec.mcp_servers.is_empty(),
        "its start: {spec:?}"
    );
    let ask = aide_provider::ToolAction { name: "Bash".into(), command: "ls".into(), ..Default::default() };
    assert!(!spec.gate.unwrap().decide(ask).await.allow, "a warm-up allowed a tool");
    assert!(!std::path::Path::new(&spec.work_dir).exists(), "its folder was left behind");
}
