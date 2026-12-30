//! M4.1's tests, after the Go ones (quotareset_test.go, quotawarm_test.go)
//! and the pure parts of cachewarm.go and quotarecovery.go.

use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use aide_proto::aide::machine::v1::{
    AgentModel, AgentStatus, ClaudeUsage, GetQuotaRecoveryPolicyRequest, QuotaRecoveryPolicy, QuotaWarmup,
    SetQuotaRecoveryPolicyRequest, UsageWindow,
};
use aide_proto::aide::session::v1::{Failure, FailureKind, ResetSource};
use buffa::MessageField;

use crate::Machine;
use crate::checks::timestamp;
use crate::machine::test_machine;
use crate::quotareset::{QUOTA_RESET_GUESS, reset_of};
use crate::quotawarm::{QwResult, cheapest_model, least_effort};
use crate::sessionmeta::{GoTime, SessionMeta};

fn t0() -> SystemTime {
    crate::parse_go_time("2026-12-01T09:00:00Z").unwrap()
}

/// t as the wire carries it (to the nanosecond the proto keeps).
fn rt(t: SystemTime) -> SystemTime {
    let f: MessageField<buffa_types::Timestamp> = MessageField::some(timestamp(t));
    crate::rooms::time_of(&f)
}

fn h(n: u64) -> Duration {
    Duration::from_secs(n * 3600)
}

fn m(n: u64) -> Duration {
    Duration::from_secs(n * 60)
}

fn win(key: &str, label: &str, resets: Option<SystemTime>, util: f64) -> UsageWindow {
    UsageWindow {
        key: key.into(),
        label: label.into(),
        utilization: util,
        resets_at: resets.map(|t| MessageField::some(timestamp(t))).unwrap_or_default(),
        ..Default::default()
    }
}

// TestResetOf (工单 #293).
#[test]
fn reset_of_failures() {
    let at = crate::parse_go_time("2026-12-17T10:00:00Z").unwrap();
    let quota = FailureKind::FAILURE_KIND_QUOTA;
    let rate = FailureKind::FAILURE_KIND_RATE_LIMIT;
    let w = |k: &str, u: f64, d: i64| {
        let t = if d >= 0 { at + Duration::from_secs(d as u64) } else { at - Duration::from_secs((-d) as u64) };
        win(k, "", Some(t), u)
    };
    let usage = |w: Vec<UsageWindow>| Some(ClaudeUsage { windows: w, ..Default::default() });
    let f = |k: FailureKind, s: u32| Failure { kind: k.into(), retry_after_seconds: s, ..Default::default() };
    use ResetSource::*;
    type Case = (&'static str, Failure, Option<ClaudeUsage>, Option<(Duration, ResetSource)>);
    let cases: Vec<Case> = vec![
        (
            "the agent said when",
            f(quota, 7200),
            usage(vec![w("five_hour", 100.0, 3600)]),
            Some((h(2), RESET_SOURCE_AGENT)),
        ),
        ("a rate limit that said when", f(rate, 60), None, Some((m(1), RESET_SOURCE_AGENT))),
        ("a rate limit that said nothing", f(rate, 0), usage(vec![w("five_hour", 100.0, 3600)]), None),
        ("not a limit", f(FailureKind::FAILURE_KIND_NETWORK, 60), None, None),
        (
            "the window used up",
            f(quota, 0),
            usage(vec![w("five_hour", 40.0, 3600), w("seven_day", 100.0, 72 * 3600)]),
            Some((h(72), RESET_SOURCE_USAGE_WINDOW)),
        ),
        (
            "two used up: the later",
            f(quota, 0),
            usage(vec![w("five_hour", 100.0, 3600), w("seven_day", 100.0, 72 * 3600)]),
            Some((h(72), RESET_SOURCE_USAGE_WINDOW)),
        ),
        (
            "none known used up: the first, estimated",
            f(quota, 0),
            usage(vec![w("seven_day", 90.0, 72 * 3600), w("five_hour", 95.0, 3600)]),
            Some((h(1), RESET_SOURCE_ESTIMATE)),
        ),
        (
            "a window past its reset",
            f(quota, 0),
            usage(vec![w("five_hour", 100.0, -60)]),
            Some((QUOTA_RESET_GUESS, RESET_SOURCE_ESTIMATE)),
        ),
        ("nothing known", f(quota, 0), None, Some((QUOTA_RESET_GUESS, RESET_SOURCE_ESTIMATE))),
    ];
    for (name, f, u, want) in cases {
        let got = reset_of(&f, at, u.as_ref());
        assert_eq!(got, want.map(|(d, s)| (at + d, s)), "{name}");
    }
}

// What a failure is given of its reset, from the usage the machine read.
#[test]
fn stamp_reset_from_the_usage() {
    let (_d, n) = test_machine();
    let at = SystemTime::now();
    n.acc().agent_usage.insert(
        "codex".into(),
        ClaudeUsage { windows: vec![win("primary", "", Some(at + h(2)), 100.0)], ..Default::default() },
    );
    let mut f = Failure { kind: FailureKind::FAILURE_KIND_QUOTA.into(), ..Default::default() };
    n.stamp_reset("codex", &mut f, at);
    assert_eq!(crate::rooms::time_of(&f.resets_at), rt(at + h(2)));
    assert_eq!(f.reset_source, ResetSource::RESET_SOURCE_USAGE_WINDOW);
    // One that has it keeps it.
    let kept = f.resets_at.clone();
    n.acc().agent_usage.clear();
    n.stamp_reset("codex", &mut f, at);
    assert_eq!(f.resets_at, kept);
}

#[test]
fn cache_status() {
    let now = t0();
    let meta = |ctx: u64, at: Option<SystemTime>| SessionMeta {
        prev_context_tokens: ctx,
        last_cache_at: GoTime(at),
        ..Default::default()
    };
    let cs = crate::cachewarm::live_cache_status(0, &meta(0, None), now);
    assert_eq!(cs.warmth, "unknown");
    assert!(!cs.unavailable_reason.is_empty());
    assert_eq!(crate::cachewarm::live_cache_status(1000, &meta(0, Some(now)), now).warmth, "under_threshold");
    assert_eq!(crate::cachewarm::live_cache_status(9000, &meta(0, None), now).warmth, "unknown");
    let at = now - Duration::from_secs(30);
    let cs = crate::cachewarm::live_cache_status(0, &meta(9000, Some(at)), now);
    assert_eq!((cs.warmth.as_str(), cs.context_tokens, cs.ttl_seconds), ("hot", 9000, 300));
    assert_eq!(crate::rooms::time_of(&cs.expires_at), rt(at + Duration::from_secs(300)));
    assert_eq!(crate::cachewarm::live_cache_status(9000, &meta(0, Some(now - m(2))), now).warmth, "warm");
    assert_eq!(crate::cachewarm::live_cache_status(9000, &meta(0, Some(now - m(6))), now).warmth, "cold");
}

#[test]
fn forecast() {
    let now = t0();
    // Used up: exhausted now.
    let (r, eta, before, pace) = crate::quotarecovery::forecast_window("five_hour", 100.0, None, &[], now);
    assert_eq!((r, eta, before, pace), (0.0, Some(now), true, "exhausted"));
    // Nothing used, nothing known: idle; some used, the window's average.
    assert_eq!(crate::quotarecovery::forecast_window("five_hour", 0.0, None, &[], now).3, "idle");
    assert_eq!(crate::quotarecovery::forecast_window("x", 10.0, None, &[], now).3, "early");
    // 50 points in the 2.5 hours since it began: 20 an hour, used up in
    // 2.5 hours more, before its reset 2.5 hours away? Not before: equal.
    let (r, eta, before, pace) = crate::quotarecovery::forecast_window("five_hour", 50.0, Some(now + m(150)), &[], now);
    assert_eq!(r, 20.0);
    assert!(eta.is_some() && !before && pace == "ok", "{eta:?} {before} {pace}");
    // 90 used: tight.
    assert_eq!(crate::quotarecovery::forecast_window("five_hour", 90.0, Some(now + h(1)), &[], now).3, "tight");
}

// The owner's recovery policy: kept per agent, off by default, a switch of
// accounts only with its risk acknowledged; a window with what it used says
// how fast, and when it is used up.
// TestQuotaRecoveryPolicyDefaultsAndRiskGate.
#[tokio::test]
async fn recovery_policy() {
    let (_d, n) = test_machine();
    let req = GetQuotaRecoveryPolicyRequest { agent: "claude".into(), ..Default::default() };
    let got = n.get_quota_recovery_policy(&req).policies;
    assert!(got.len() == 1 && !got[0].auto_switch_account, "{got:?}");
    let now = SystemTime::now();
    let u = ClaudeUsage { windows: vec![win("five_hour", "5h", Some(now + h(2)), 60.0)], ..Default::default() };
    let w = n.observe_and_annotate_usage("claude", "default", &u, now).windows.remove(0);
    assert!(
        w.burn_rate_per_hour > 0.0 && w.estimated_exhaustion_at.is_set() && !w.pace_status.is_empty(),
        "no burn rate or forecast: {w:?}"
    );
    let p = n.quota_recovery_policy("codex");
    assert!(p.agent == "codex" && !p.auto_resume_on_reset && !p.auto_switch_account);
    let set =
        |p: QuotaRecoveryPolicy| SetQuotaRecoveryPolicyRequest { policy: MessageField::some(p), ..Default::default() };
    let e = n
        .set_quota_recovery_policy(&set(QuotaRecoveryPolicy {
            agent: "codex".into(),
            auto_switch_account: true,
            ..Default::default()
        }))
        .unwrap_err();
    assert_eq!(aide_peer::reason::of(&e), "auto_switch_risk_ack_required");
    let got = n
        .set_quota_recovery_policy(&set(QuotaRecoveryPolicy {
            agent: " codex ".into(),
            auto_switch_account: true,
            auto_switch_risk_acknowledged: true,
            auto_resume_on_reset: true,
            ..Default::default()
        }))
        .unwrap()
        .policy
        .into_option()
        .unwrap();
    assert!(got.agent == "codex" && got.auto_switch_enabled_at.is_set());
    let kept = n.quota_recovery_policy("codex");
    assert!(kept.auto_resume_on_reset && kept.auto_switch_account && kept.auto_switch_enabled_at.is_set());
    assert!(n.set_quota_recovery_policy(&set(QuotaRecoveryPolicy::default())).is_err());
}

// A resume scheduled is kept and outlives a restart; dropped, it is gone.
#[tokio::test]
async fn quota_resumes_kept() {
    let (_d, n) = test_machine();
    let at = SystemTime::now() + h(1);
    n.schedule_quota_resume("s_1", at, 3, None);
    assert_eq!(n.quota_resume_at("s_1").map(rt), Some(rt(at)));
    n.stop_quota_resumes();
    n.m4_1.qr.lock().unwrap().resume_at.clear();
    n.load_quota_resumes();
    assert!(n.quota_resume_at("s_1").is_some(), "not loaded again");
    assert_eq!(n.m4_1.qr.lock().unwrap().resume_turn.get("s_1"), Some(&3));
    n.drop_quota_resume("s_1", true);
    assert!(n.quota_resume_at("s_1").is_none());
    n.m4_1.qr.lock().unwrap().resume_at.clear();
    n.load_quota_resumes();
    assert!(n.quota_resume_at("s_1").is_none(), "a dropped resume came back");
}

// TestCheapestModel.
#[test]
fn cheapest() {
    let am = |id: &str, p: f64| AgentModel { id: id.into(), input_cost_per_million: p, ..Default::default() };
    let ms = vec![am("gpt-6", 0.0), am("gpt-6-mini", 0.0), am("o9", 4.0)];
    assert_eq!(cheapest_model(&ms, "").unwrap().id, "o9", "priced first");
    assert_eq!(cheapest_model(&ms[..2], "").unwrap().id, "gpt-6-mini", "by name without prices");
    assert!(cheapest_model(&ms, "Gemini Models").is_none(), "none of the group");
    assert_eq!(least_effort(&["high".into(), "low".into()]), "low");
    assert_eq!(least_effort(&[]), "");
}

/// warmHarness: the quota warm-up on a clock the test sets, its turns
/// recorded (failing while fail says so).
struct Warm {
    _d: tempfile::TempDir,
    n: Arc<Machine>,
    now: Arc<Mutex<SystemTime>>,
    calls: Arc<Mutex<Vec<(String, String, String)>>>,
    fail: Arc<Mutex<Option<String>>>,
}

impl Warm {
    fn new() -> Warm {
        Warm::with(Default::default())
    }

    /// One whose machine has these coding agents.
    fn with(ps: crate::machine::Providers) -> Warm {
        let (d, n) = crate::machine::test_machine_with(ps);
        let now = Arc::new(Mutex::new(t0()));
        let calls = Arc::new(Mutex::new(Vec::new()));
        let fail: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        {
            let mut qw = n.m4_1.qw.lock().unwrap();
            let c = now.clone();
            qw.now = Some(Arc::new(move || *c.lock().unwrap()));
            qw.tz = Some(jiff::tz::TimeZone::UTC);
            qw.sync = true;
            let (calls, fail) = (calls.clone(), fail.clone());
            qw.run = Some(Arc::new(move |agent, model, effort| {
                calls.lock().unwrap().push((agent, model.clone(), effort));
                let err = fail.lock().unwrap().clone();
                Box::pin(async move {
                    match err {
                        Some(e) => QwResult { model, err: Some(e), ..Default::default() },
                        None => QwResult { model, r#in: 12, out: 3, cost_usd: 0.0001, ..Default::default() },
                    }
                })
            }));
        }
        Warm { _d: d, n, now, calls, fail }
    }

    fn now(&self) -> SystemTime {
        *self.now.lock().unwrap()
    }

    fn set(&self, agent: &str, on: bool, on_reset: bool, times: &[&str]) {
        let c = aide_identity::pb::SetAgentQuotaWarmup {
            agent: agent.into(),
            enabled: on,
            on_reset,
            daily_times: times.iter().map(|t| t.to_string()).collect(),
            ..Default::default()
        };
        self.n.set_quota_warmup(&c).unwrap();
    }

    fn reading(&self, agent: &str, stale: bool, windows: Vec<UsageWindow>) {
        let u =
            ClaudeUsage { windows, stale, fetched_at: MessageField::some(timestamp(self.now())), ..Default::default() };
        let mut acc = self.n.acc();
        if agent == "claude" {
            acc.usage = Some(u);
        } else {
            acc.agent_usage.insert(agent.into(), u);
        }
    }

    async fn tick(&self, at: SystemTime) {
        *self.now.lock().unwrap() = at;
        self.n.quota_warm_tick().await;
    }

    fn count(&self) -> usize {
        self.calls.lock().unwrap().len()
    }

    fn status(&self, agent: &str) -> QuotaWarmup {
        let mut a = vec![AgentStatus { name: agent.into(), ..Default::default() }];
        self.n.quota_warm_in_status(&mut a);
        a[0].quota_warmup.clone().into_option().unwrap_or_default()
    }
}

fn w10(key: &str, label: &str, resets: Option<SystemTime>) -> UsageWindow {
    win(key, label, resets, 10.0)
}

fn at(s: &str) -> SystemTime {
    crate::parse_go_time(s).unwrap()
}

// TestQuotaWarmupSetting.
#[tokio::test]
async fn quota_warmup_setting() {
    let w = Warm::new();
    let bad = |agent: &str, on_reset: bool, times: &[&str]| aide_identity::pb::SetAgentQuotaWarmup {
        agent: agent.into(),
        enabled: true,
        on_reset,
        daily_times: times.iter().map(|t| t.to_string()).collect(),
        ..Default::default()
    };
    for (name, c, want) in [
        ("an agent without it", bad("deepseek", true, &[]), "only Claude Code, Codex and Antigravity"),
        ("not a time", bad("claude", false, &["9am"]), "not a time of day"),
        ("no time and no reset", bad("claude", false, &[]), "say when"),
    ] {
        let e = w.n.set_quota_warmup(&c).unwrap_err();
        assert!(e.contains(want), "{name}: {e}");
    }
    w.set("codex", true, false, &["18:30", "08:05", "08:05"]);
    let s = w.status("codex");
    assert!(s.enabled && !s.on_reset && s.daily_times == ["08:05", "18:30"], "{s:?}");
    // Kept across a restart of aided.
    w.n.load_quota_warmup();
    assert_eq!(w.status("codex").daily_times, ["08:05", "18:30"]);
    // Off: nothing in status but what is set.
    w.set("claude", false, true, &[]);
    let s = w.status("claude");
    assert!(!s.enabled && s.state.is_empty(), "{s:?}");
}

// TestQuotaWarmupWaitsForAReading.
#[tokio::test]
async fn quota_warmup_waits_for_a_reading() {
    let w = Warm::new();
    w.set("claude", true, true, &[]);
    w.tick(w.now()).await;
    assert!(w.status("claude").state == "waiting_reading" && w.count() == 0);
    // A reading whose last refresh failed: its reset is not acted on.
    w.reading("claude", true, vec![w10("five_hour", "", Some(w.now() - m(1)))]);
    w.tick(w.now()).await;
    assert!(w.status("claude").state == "waiting_reading" && w.count() == 0);
    // One that does not say when its windows reset.
    w.reading("claude", false, vec![w10("five_hour", "", None)]);
    w.tick(w.now()).await;
    let s = w.status("claude");
    assert!(s.state == "waiting_reading" && s.reason == "no_resets" && w.count() == 0, "{s:?}");
}

// TestQuotaWarmupAtAReset.
#[tokio::test]
async fn quota_warmup_at_a_reset() {
    let w = Warm::new();
    w.set("claude", true, true, &[]);
    let reset = w.now() + m(30);
    let week = w.now() + h(72);
    w.reading(
        "claude",
        false,
        vec![
            w10("five_hour", "", Some(reset)),
            w10("seven_day", "", Some(week)),
            w10("seven_day_opus", "", Some(w.now() - h(1))),
        ],
    );
    w.tick(w.now()).await;
    let s = w.status("claude");
    assert!(w.count() == 0 && s.state == "watching", "{s:?}");
    assert_eq!(crate::rooms::time_of(&s.next_reset_at), rt(reset));
    // The minute it resets: one turn, Claude Code's cheapest model, recorded.
    w.tick(reset + m(1)).await;
    assert_eq!(*w.calls.lock().unwrap(), [("claude".into(), "haiku".into(), String::new())]);
    let r = w.status("claude").records;
    assert!(
        r.len() == 1
            && r[0].trigger == "reset"
            && r[0].windows == ["five_hour"]
            && r[0].ok
            && r[0].input_tokens == 12
            && r[0].output_tokens == 3
            && r[0].cost_usd != 0.0
            && r[0].model == "haiku",
        "{r:?}"
    );
    assert_eq!(crate::rooms::time_of(&r[0].window_reset_at), rt(reset));
    // Once: the next minutes send nothing more for that reset.
    w.tick(reset + m(2)).await;
    w.tick(reset + h(1)).await;
    assert_eq!(w.count(), 1);
    // Its refresh reads the new window: the next reset is warmed for in turn.
    let next = reset + h(5);
    w.reading("claude", false, vec![w10("five_hour", "", Some(next)), w10("seven_day", "", Some(week))]);
    w.tick(next + Duration::from_secs(30)).await;
    assert_eq!(w.count(), 2);
    // A refresh after a reset that drops the window's reset time still has
    // it warmed, by the reset seen before.
    let after = next + h(5);
    w.reading("claude", false, vec![w10("five_hour", "", Some(after)), w10("seven_day", "", Some(week))]);
    w.tick(after - m(1)).await;
    w.reading("claude", false, vec![w10("five_hour", "", None), w10("seven_day", "", Some(week))]);
    w.tick(after + m(2)).await;
    assert_eq!(w.count(), 3);
}

// TestQuotaWarmupStopsAfterFailures.
#[tokio::test]
async fn quota_warmup_stops_after_failures() {
    let w = Warm::new();
    w.set("claude", true, true, &[]);
    *w.fail.lock().unwrap() = Some("Not logged in".into());
    let reset = w.now() + m(1);
    w.reading("claude", false, vec![w10("five_hour", "", Some(reset))]);
    let t = reset + m(1);
    w.tick(t).await;
    w.tick(t + m(5)).await; // inside its wait: nothing
    assert_eq!(w.count(), 1, "retried at once");
    w.tick(t + m(11)).await;
    w.tick(t + m(22)).await;
    w.tick(t + m(33)).await;
    assert_eq!(w.count(), 3);
    let s = w.status("claude");
    assert!(
        s.state == "stopped" && s.detail.contains("Not logged in") && s.records.len() == 3 && !s.records[0].ok,
        "{s:?}"
    );
    assert!(s.records.iter().all(|r| r.trigger == "reset"));
    // Turned off and on again: it starts afresh, from the next reset.
    *w.fail.lock().unwrap() = None;
    w.set("claude", false, true, &[]);
    w.set("claude", true, true, &[]);
    assert_ne!(w.status("claude").state, "stopped");
    w.tick(t + m(40)).await;
    assert_eq!(w.count(), 3, "warmed for a reset from before it was turned on again");
    let next = t + h(5);
    w.reading("claude", false, vec![w10("five_hour", "", Some(next))]);
    w.tick(next + m(1)).await;
    assert_eq!(w.count(), 4);
}

// TestQuotaWarmupDailyTimes.
#[tokio::test]
async fn quota_warmup_daily_times() {
    let w = Warm::new();
    w.set("claude", true, false, &["09:00"]);
    // Its window ran out an hour ago: at 09:00, a daily warm-up.
    w.reading("claude", false, vec![w10("five_hour", "", Some(w.now() - h(1)))]);
    w.tick(at("2026-12-01T08:59:00Z")).await;
    w.tick(at("2026-12-01T09:00:30Z")).await;
    w.tick(at("2026-12-01T09:05:00Z")).await;
    assert_eq!(w.count(), 1);
    assert_eq!(w.status("claude").records[0].trigger, "daily");
    assert_eq!(w.calls.lock().unwrap()[0].1, "haiku");
    // The next day, its window running at 09:00: nothing.
    w.reading("claude", false, vec![w10("five_hour", "", Some(at("2026-12-02T11:00:00Z")))]);
    w.tick(at("2026-12-02T09:01:00Z")).await;
    assert_eq!(w.count(), 1, "warmed a running window");
    // The day after, asleep at 09:00 and waking at 09:30: the time is past.
    w.reading("claude", false, vec![w10("five_hour", "", Some(at("2026-12-03T01:00:00Z")))]);
    w.tick(at("2026-12-03T09:30:00Z")).await;
    assert_eq!(w.count(), 1, "a missed daily time was caught up");
}

/// Models as a check found them: (id, price in, efforts).
fn found(ms: &[(&str, f64, &[&str])]) -> aide_provider::Info {
    let model = |(id, p, efforts): &(&str, f64, &[&str])| aide_provider::Model {
        id: id.to_string(),
        input_cost_per_million: *p,
        efforts: (!efforts.is_empty()).then(|| efforts.iter().map(|e| e.to_string()).collect()),
        ..Default::default()
    };
    aide_provider::Info { models: ms.iter().map(model).collect(), ..Default::default() }
}

fn call(agent: &str, model: &str, effort: &str) -> (String, String, String) {
    (agent.into(), model.into(), effort.into())
}

/// TestQuotaWarmupCatchesUpOnceAfterSleep.
#[tokio::test]
async fn quota_warmup_catches_up_once_after_sleep() {
    let w = Warm::new();
    w.set("codex", true, true, &[]);
    let info = found(&[("gpt-6", 5.0, &["low", "medium", "high"]), ("gpt-6-mini", 0.5, &["minimal", "low"])]);
    w.n.mu.lock().unwrap().infos.insert("codex".into(), info);
    let reset = w.now() + m(10);
    w.reading("codex", false, vec![w10("five_hour", "", Some(reset))]);
    w.tick(w.now()).await;
    // The computer sleeps past the reset; it wakes two hours on: one
    // catch-up, with the cheapest model at its least effort.
    w.tick(reset + h(2)).await;
    w.tick(reset + h(2) + m(1)).await;
    assert_eq!(*w.calls.lock().unwrap(), [call("codex", "gpt-6-mini", "minimal")], "after sleep");
    assert_eq!(w.status("codex").records[0].trigger, "catch_up");
    // Asleep past the whole window: too old to warm for.
    let reset2 = reset + h(5);
    w.reading("codex", false, vec![w10("five_hour", "", Some(reset2))]);
    w.tick(reset2 + h(6)).await;
    assert_eq!(w.count(), 1, "a window over before it woke was warmed");
}

/// TestQuotaWarmupNotWhenARealTurnStartedIt.
#[tokio::test]
async fn quota_warmup_not_when_a_real_turn_started_it() {
    let w = Warm::new();
    w.set("claude", true, true, &[]);
    let reset = w.now() + m(10);
    w.reading("claude", false, vec![w10("five_hour", "", Some(reset))]);
    w.tick(w.now()).await;
    *w.now.lock().unwrap() = reset + m(1);
    w.n.note_real_turn("claude");
    w.tick(reset + m(2)).await;
    assert_eq!(w.count(), 0, "warmed a window a session started");
    // It says which agent warms.
    w.n.m4_1.qw.lock().unwrap().running = ["antigravity".to_string()].into();
    assert!(w.n.quota_warming("antigravity") && !w.n.quota_warming("claude"));
}

/// TestQuotaWarmupAntigravityGroups.
#[tokio::test]
async fn quota_warmup_antigravity_groups() {
    let w = Warm::new();
    w.set("antigravity", true, true, &[]);
    let info = found(&[
        ("gemini-large", 2.0, &[]),
        ("gemini-flash", 0.3, &["low", "high"]),
        ("claude-large", 3.0, &[]),
        ("claude-mini", 1.0, &[]),
        ("gpt-6-mini", 0.0, &[]),
    ]);
    w.n.mu.lock().unwrap().infos.insert("antigravity".into(), info);
    let reset = w.now() + m(1);
    w.reading(
        "antigravity",
        false,
        vec![
            w10("seven_day", "Gemini Models", Some(reset)),
            w10("five_hour", "Gemini Models", Some(reset)),
            w10("seven_day", "Claude and GPT models", Some(reset)),
        ],
    );
    w.tick(reset + m(1)).await;
    let mut got = w.calls.lock().unwrap().clone();
    got.sort();
    let want = [call("antigravity", "claude-mini", ""), call("antigravity", "gemini-flash", "low")];
    assert_eq!(got, want, "one per group of models, each its cheapest");
    let mut windows: Vec<String> =
        w.status("antigravity").records.iter().flat_map(|r| r.windows.iter().map(|x| x.to_string())).collect();
    windows.sort();
    let want = ["Claude and GPT models · seven_day", "Gemini Models · five_hour", "Gemini Models · seven_day"];
    assert_eq!(windows, want);
}

/// TestQuotaWarmupDailyWithoutAFreshReading (工单 #278): a reading whose
/// refresh failed holds back no daily time; a group whose window its own
/// warm-up started is held back while that window may run; resets still
/// wait for a fresh one.
#[tokio::test]
async fn quota_warmup_daily_without_a_fresh_reading() {
    let w = Warm::new();
    w.set("claude", true, true, &["09:00", "11:00"]);
    w.reading("claude", true, vec![w10("five_hour", "", Some(w.now() - h(3)))]);
    w.tick(at("2026-12-01T08:50:00Z")).await;
    let s = w.status("claude");
    assert!(
        s.state == "waiting_reading" && s.reason == "not_reread" && w.count() == 0,
        "a stale reading's old reset was acted on, or not said: {s:?}"
    );
    w.tick(at("2026-12-01T09:00:30Z")).await;
    assert_eq!(w.count(), 1, "a stale reading held back the daily time");
    assert_eq!(w.status("claude").records[0].trigger, "daily");
    // 11:00: the window its 09:00 warm-up started runs till 14:00.
    w.tick(at("2026-12-01T11:01:00Z")).await;
    assert_eq!(w.count(), 1, "warmed a window its own warm-up started");
    // The next day, still stale: 09:00 goes again (that window is over).
    w.tick(at("2026-12-02T09:01:00Z")).await;
    assert_eq!(w.count(), 2, "the next day's time");
    // The status still says it waits for a reading, and why.
    let s = w.status("claude");
    assert!(s.state == "waiting_reading" && s.reason == "not_reread", "after a daily warm-up: {s:?}");
    // One whose last refresh failed says what failed, as it was.
    w.n.acc().usage.as_mut().unwrap().detail = "claude -p /usage: timed out".into();
    w.tick(at("2026-12-02T09:30:00Z")).await;
    let s = w.status("claude");
    assert!(s.reason == "refresh_failed" && s.detail == "claude -p /usage: timed out", "{s:?}");
}

/// TestQuotaWarmupDailyByTheLastGroups: with no reading at all, a daily
/// time sends one warm-up, the agent's cheapest model; by the groups of
/// models of a stale reading, one each.
#[tokio::test]
async fn quota_warmup_daily_by_the_last_groups() {
    let w = Warm::new();
    let info = found(&[("gemini-flash", 0.3, &[]), ("claude-mini", 1.0, &[])]);
    w.n.mu.lock().unwrap().infos.insert("antigravity".into(), info);
    w.set("antigravity", true, false, &["09:00"]);
    w.tick(at("2026-12-01T09:00:30Z")).await;
    assert_eq!(w.count(), 1, "no reading");
    let s = w.status("antigravity");
    assert!(s.state == "waiting_reading" && s.reason == "no_reading", "no reading, not said: {s:?}");
    let nine = Some(at("2026-12-01T09:00:00Z"));
    w.reading(
        "antigravity",
        true,
        vec![w10("five_hour", "Gemini Models", nine), w10("five_hour", "Claude and GPT models", nine)],
    );
    w.tick(at("2026-12-02T09:00:30Z")).await;
    let mut got: Vec<String> = w.calls.lock().unwrap()[1..].iter().map(|c| c.1.clone()).collect();
    got.sort();
    assert_eq!(got, ["claude-mini", "gemini-flash"], "one per group of the last reading");
}

/// `rereadAgent`: an agent whose check says what info says, counting the
/// checks that asked its plan usage.
#[derive(Default)]
struct RereadAgent {
    info: Mutex<aide_provider::Info>,
    asked: Mutex<usize>,
}

#[async_trait::async_trait]
impl aide_provider::Provider for RereadAgent {
    fn name(&self) -> String {
        "antigravity".into()
    }
    async fn discover(&self, c: aide_provider::Check) -> aide_provider::Info {
        if !c.ask_usage || !c.on_purpose {
            return agy(true, None);
        }
        *self.asked.lock().unwrap() += 1;
        self.info.lock().unwrap().clone()
    }
    async fn start(
        &self,
        _: aide_provider::StartSpec,
    ) -> std::result::Result<aide_provider::Started, aide_provider::Error> {
        Err(aide_provider::Error::new("no sessions here"))
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// Antigravity as a check found it.
fn agy(logged_in: bool, plan_usage: Option<aide_provider::PlanUsage>) -> aide_provider::Info {
    aide_provider::Info { name: "antigravity".into(), available: true, logged_in, plan_usage, ..Default::default() }
}

/// TestQuotaWarmupRereadsAReadingItWaitsFor (工单 #278): Antigravity's
/// reading comes only from its checks; while the warm-up waits for one, it
/// asks one again itself, no more often than its wait (longer after each
/// that brought none), and says why none came.
#[tokio::test]
async fn quota_warmup_rereads_a_reading_it_waits_for() {
    let p = Arc::new(RereadAgent::default());
    let mut ps = crate::machine::Providers::new();
    ps.insert("antigravity".into(), p.clone());
    let w = Warm::with(ps);
    // This machine reads plan usage.
    w.n.m4_2.sources.lock().unwrap().src = Some(Arc::new(crate::tests_m42::FakeUsage::default()));
    w.set("antigravity", true, true, &[]);
    let t0 = w.now();
    w.reading("antigravity", true, vec![w10("five_hour", "Gemini Models", Some(t0 - h(1)))]);
    let asked = || *p.asked.lock().unwrap();

    // Its check fails to answer /usage: the failure shows, as it was said.
    let failed = aide_provider::PlanUsage {
        at: Some(t0),
        unavailable: aide_provider::USAGE_FAILED.into(),
        detail: "antigravity /usage: not started".into(),
        ..Default::default()
    };
    *p.info.lock().unwrap() = agy(true, Some(failed));
    w.tick(t0).await;
    w.tick(t0).await;
    let s = w.status("antigravity");
    assert!(
        asked() == 1 && s.reason == "refresh_failed" && s.detail == "antigravity /usage: not started",
        "after a failed reread ({} asked): {s:?}",
        asked()
    );
    assert_eq!(crate::rooms::time_of(&s.reread_at), rt(t0 + m(30)));
    // Within its wait (doubled after a miss): not asked again.
    w.tick(t0 + m(20)).await;
    assert_eq!(asked(), 1, "asked again within its wait");
    // Not signed in: no reading, and that is said.
    *p.info.lock().unwrap() = agy(false, None);
    w.tick(t0 + m(31)).await;
    w.tick(t0 + m(31)).await;
    let s = w.status("antigravity");
    assert!(asked() == 2 && s.reason == "signed_out", "signed out ({} asked): {s:?}", asked());
    // Signed in again: the next reread brings a reading and it watches.
    let next = t0 + h(3);
    let good = aide_provider::PlanUsage {
        at: Some(t0),
        windows: vec![aide_provider::UsageWindow {
            key: "five_hour".into(),
            label: "Gemini Models".into(),
            utilization: 1.0,
            resets_at: Some(next),
        }],
        ..Default::default()
    };
    *p.info.lock().unwrap() = agy(true, Some(good));
    w.tick(t0 + m(32)).await;
    assert_eq!(asked(), 2, "asked again before its wait (an hour after two misses) was over");
    w.tick(t0 + m(31) + h(1)).await;
    w.tick(t0 + m(31) + h(1)).await;
    let s = w.status("antigravity");
    assert!(asked() == 3 && s.state == "watching", "after a reread that read it ({} asked): {s:?}", asked());
    assert_eq!(crate::rooms::time_of(&s.next_reset_at), rt(next));
}
