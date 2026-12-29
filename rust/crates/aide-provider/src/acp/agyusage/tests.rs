//! agyusage_test.go: Antigravity's plan usage against Go's fakeacp.

use std::time::{Duration, SystemTime};

use super::*;
use crate::Provider as _;
use crate::acp::antigravity::tests::agy;
use crate::acp::tests::{real, tmp};

/// `agyUsageAnswer`: /usage's answer as Antigravity's server writes it
/// (usage.py), its line breaks as the fake takes them (\n).
const AGY_USAGE_ANSWER: &str = r"### Session Usage\n- **Session total:** data not available yet\n\n### Quota Limits\n- **Gemini Models**\n  - **Weekly Limit Remaining:** 91% remaining (resets Oct 02, 2026, 08:22 UTC)\n  - **5-hour Limit Remaining:** 40% remaining\n- **Claude and GPT models**\n  *(Shared across models)*\n  - **Weekly Limit Remaining:** 100% remaining\n  - **Burst:** 1,000 units remaining\n  - **Daily Limit Remaining:** Disabled";

/// A signed-in account's folder, and the fake's environment for it.
fn signed_in(home: &str, state: &str, version: &str, usage: &str) -> Vec<String> {
    let acp = format!("{home}/antigravity-acp");
    std::fs::create_dir_all(format!("{acp}/conversations")).unwrap();
    std::fs::write(format!("{acp}/settings.json"), r#"{"auth":{"type":"oauth-personal"}}"#).unwrap();
    vec![
        format!("FAKE_ACP_STATE={state}"),
        format!("FAKE_ACP_AGY_STORE={home}"),
        format!("FAKE_ACP_USAGE={usage}"),
        format!("FAKE_ACP_AGENT_VERSION={version}"),
    ]
}

fn usage_check() -> Check {
    Check::default().ask_usage().on_purpose()
}

/// `TestAntigravityPlanUsage` (工单 #185): a check on purpose that asks
/// plan usage, signed in, reads it from the server's /usage, and leaves
/// none of that session's files in the server's folder, others' untouched.
/// Not asked: no session at all.
#[tokio::test]
async fn antigravity_plan_usage() {
    let (h, s) = (tmp(), tmp());
    let home = real(&h);
    let p = agy(&home, &signed_in(&home, &real(&s), "1.5.2", AGY_USAGE_ANSWER));
    let acp = format!("{home}/antigravity-acp");
    let other = format!("{acp}/conversations/11111111-2222-4333-8444-555555555555.db");
    std::fs::write(&other, "the owner's").unwrap();
    let i = p.discover(Check::default().ask_usage()).await;
    assert!(i.plan_usage.is_none(), "asked though not on purpose: {:?}", i.plan_usage);
    let u = p.discover(usage_check()).await.plan_usage.expect("its usage");
    assert!(u.unavailable.is_empty() && u.plan == "Google AI Pro", "usage: {u:?}");
    let reset = SystemTime::UNIX_EPOCH + Duration::from_secs(1_790_929_320); // 2026-10-02 08:22 UTC
    let want = [
        ("seven_day", 9.0, Some(reset), "Gemini Models"),
        ("five_hour", 60.0, None, "Gemini Models"),
        ("seven_day", 0.0, None, "Claude and GPT models"),
    ];
    assert_eq!(u.windows.len(), want.len(), "windows: {:?}", u.windows);
    for (g, (key, util, at, label)) in u.windows.iter().zip(want) {
        assert!(g.key == key && g.utilization == util && g.resets_at == at && g.label == label, "window: {g:?}");
    }
    let left: Vec<String> = std::fs::read_dir(format!("{acp}/conversations"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(left, ["11111111-2222-4333-8444-555555555555.db"], "the server's conversations after");
    assert_eq!(std::fs::read_dir(format!("{acp}/brain")).map_or(0, |d| d.count()), 0, "its brain folder after");
    // Signed out: not asked.
    std::fs::write(format!("{acp}/settings.json"), r#"{"auth":{"type":""}}"#).unwrap();
    let i = p.discover(usage_check()).await;
    assert!(i.plan_usage.is_none(), "asked though signed out: {:?}", i.plan_usage);
}

/// `TestParseAgyUsage`.
#[test]
fn parse_agy_usage_answers() {
    for (text, n, none) in [
        ("### Quota Limits\n- No quota limits reported.", 0, true),
        ("### Quota Limits\n- Not applicable for current authentication method.", 0, true),
        ("### Quota Limits\n- Unable to retrieve quota status (503)", 0, false),
        ("### Session Usage\n- **Session total:** 1 tokens", 0, false),
        ("### Quota Limits\n- **Models**\n  - **Weekly Limit Remaining:** 5% remaining\r", 1, false),
    ] {
        let (ws, why, got) = parse_agy_usage(text);
        assert!(ws.len() == n && got == none && (n > 0 || !why.is_empty()), "{text:?}: {ws:?} {why:?} {got}");
    }
}

/// An older server is not asked: nothing started for it, no session.
#[tokio::test]
async fn antigravity_usage_older_version() {
    let (h, s, l) = (tmp(), tmp(), tmp());
    let home = real(&h);
    let log = format!("{}/methods", real(&l));
    let mut env = signed_in(&home, &real(&s), "1.4.9", AGY_USAGE_ANSWER);
    env.push(format!("FAKE_ACP_LOG={log}"));
    let p = agy(&home, &env);
    let u = p.discover(usage_check()).await.plan_usage.expect("its usage");
    assert!(u.unavailable == USAGE_NONE && u.detail.contains("1.4.9"), "usage: {u:?}");
    // Its check's handshake and its models', no more.
    assert_eq!(
        std::fs::read_to_string(&log).unwrap(),
        "initialize\ninitialize\n",
        "started it again for an older server"
    );
}

/// A server of a new enough version that names no /usage all the same:
/// it is not sent (it would be a prompt, answered by the model), and its
/// session is gone all the same.
#[tokio::test]
async fn antigravity_usage_older_server() {
    let (h, s, l) = (tmp(), tmp(), tmp());
    let home = real(&h);
    let log = format!("{}/methods", real(&l));
    let mut env = signed_in(&home, &real(&s), "1.6.0", "");
    env.push(format!("FAKE_ACP_LOG={log}"));
    let mut p = agy(&home, &env);
    p.usage_offers_wait = Some(Duration::from_millis(300));
    let u = p.discover(usage_check()).await.plan_usage.expect("its usage");
    assert!(u.unavailable == USAGE_NONE && u.windows.is_empty(), "usage: {u:?}");
    let methods = std::fs::read_to_string(&log).unwrap_or_default();
    assert!(!methods.contains("session/prompt"), "prompted an older server: {methods}");
    let left = std::fs::read_dir(format!("{home}/antigravity-acp/conversations")).unwrap().count();
    assert_eq!(left, 0, "its session's files left");
}

/// ReadAccount (工单 #294): Antigravity's sign-in in the folder named, and
/// its usage asked with that folder; another agent's nothing.
#[tokio::test]
async fn antigravity_read_account() {
    let (h, s, a) = (tmp(), tmp(), tmp());
    let (home, account) = (real(&h), real(&a));
    let p = agy(&home, &signed_in(&account, &real(&s), "1.5.2", AGY_USAGE_ANSWER));
    let r = p.read_account(Check::default(), "", "1.5.2", false).await;
    assert!(!r.signed_in && !r.told && r.usage.is_none(), "the home folder, none: {r:?}");
    let r = p.read_account(Check::default(), &account, "1.5.2", true).await;
    assert!(r.signed_in && r.told, "the account's: {r:?}");
    let u = r.usage.expect("its usage");
    assert!(u.unavailable.is_empty() && u.windows.len() == 3, "its usage: {u:?}");
    let other = crate::acp::Provider {
        agent: crate::acp::Agent { name: "gemini".into(), ..Default::default() },
        binary: crate::acp::tests::fake_bin(),
        ..Default::default()
    };
    let r = other.read_account(Check::default(), &account, "", true).await;
    assert!(!r.signed_in && !r.told && r.usage.is_none(), "another agent: {r:?}");
}

#[test]
fn window_keys_and_versions() {
    assert_eq!(agy_window_key("Weekly Limit Remaining"), "seven_day");
    assert_eq!(agy_window_key("5-hour Limit Remaining"), "five_hour");
    assert_eq!(agy_window_key("Daily Limit Remaining"), "window_1440m");
    assert_eq!(agy_window_key("Burst: Units!"), "agy_burst_units");
    assert!(semver_valid("v1.5.2") && semver_valid("v1") && semver_valid("v1.5.2-rc.1+b") && !semver_valid("v1.5-rc"));
    assert!(!semver_valid("v01.2.3") && !semver_valid("1.2.3") && !semver_valid("v"));
    use std::cmp::Ordering::*;
    for (a, b, want) in [
        ("v1.5.2", "v1.5.2", Equal),
        ("v1.5.10", "v1.5.2", Greater),
        ("v1.5.2-rc.1", "v1.5.2", Less),
        ("v1.5.2-rc.2", "v1.5.2-rc.10", Less),
        ("v1.5.2-rc", "v1.5.2-1", Greater),
        ("v2", "v1.9.9", Greater),
    ] {
        assert_eq!(semver_compare(a, b), want, "{a} {b}");
    }
    assert_eq!(
        parse_reset("Oct 02, 2026, 08:22 UTC"),
        Some(SystemTime::UNIX_EPOCH + Duration::from_secs(1_790_929_320))
    );
    assert_eq!(parse_reset("Oct 2, 2026, 08:22 UTC"), None);
}
