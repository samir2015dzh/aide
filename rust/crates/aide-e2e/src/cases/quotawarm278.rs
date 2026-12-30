use std::time::{SystemTime, UNIX_EPOCH};

use aide_e2e::*;

/// Codex's plan usage comes only from its checks, and here its check reads
/// none (工单 #278; the fake answers account/rateLimits/read with no window).
/// With a daily time set, the warm-up does not wait for a reading at that
/// time: it asks Codex again for one itself, says in the status why none came
/// (with what Codex's check said), and sends its daily warm-up all the same,
/// recorded.
pub fn TestQuotaWarmupDailyWithoutAReading(t: &T) {
    t.unix_only("its fake codex is a shell script");
    let (codex, _) = codex_with_threads(t, "0.171.0");
    let w = OwnerMac::with_agents(t, &[format!("AIDE_CODEX_BIN={codex}"), "TZ=UTC".into()], &["codex"]);
    w.wait_agent(secs(30), "codex checked", "codex", |a| a.logged_in);

    // A daily time a minute or two ahead, resets off: only the daily time
    // can send it.
    let now = SystemTime::now().duration_since(UNIX_EPOCH).or_fatal(t, "the time").as_secs();
    let at = now / 60 + if now % 60 >= 45 { 2 } else { 1 };
    let daily = format!("{:02}:{:02}", at / 60 % 24, at % 60);
    let req = lv1::SetAgentQuotaWarmupRequest {
        machine_id: w.machine_id.clone(),
        agent: "codex".into(),
        enabled: true,
        daily_times: vec![daily.clone()],
        ..Default::default()
    };
    w.app().set_agent_quota_warmup(req).or_fatal(t, "the daily warm-up");
    // It waits for a reading, asks Codex for one again, and says why none
    // came, with what Codex's check said.
    let waits = |q: &mv1::QuotaWarmup| q.state == "waiting_reading" && q.reason == "no_usage";
    w.wait_agent(secs(90), "why it waits, said", "codex", |a| {
        let q = &a.quota_warmup;
        waits(q) && !q.detail.is_empty() && q.reread_at.is_set()
    });
    // Its daily time goes all the same.
    let a = w.wait_agent(secs(180), &format!("the daily warm-up at {daily}"), "codex", |a| {
        a.quota_warmup.records.first().is_some_and(|r| r.trigger == "daily")
    });
    let (q, r) = (&a.quota_warmup, &a.quota_warmup.records[0]);
    if !r.ok || r.model.is_empty() || !waits(q) {
        fatal!(t, "after its daily warm-up: {q:?}");
    }
}
