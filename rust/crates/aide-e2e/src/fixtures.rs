//! What the desktop app's specs find on the owner's computer: these prepare
//! it, and have no test of their own here.

use aide_proto::aide::identity::v1::TaskVisibility;
use aide_proto::aide::local::v1 as lv1;

use buffa_types::google::protobuf::Timestamp;

use crate::util::*;
use crate::world::{OwnerMac, SessionJson};

/// Has a new agent write to a session the owner's agent started: held for the
/// owner, for held.spec.ts to release.
#[track_caller]
pub fn held_message(w: &OwnerMac) {
    let args = ["--agent", "gemini", "--title", "等放行", "--prompt", "say 先这样", "--wait"];
    let (SessionJson { session_id: id, .. }, r) = w.start_session(2 * MINUTE, &args);
    if id.is_empty() {
        w.t.fatal(format_args!("no session to write to: {r:?}"));
    }
    let spec = lv1::GrantSpec {
        task_visibility: TaskVisibility::TASK_VISIBILITY_ALL.into(),
        agents: vec!["gemini".into()],
        ..Default::default()
    };
    let helper = w.add_agent("helper", Some(spec));
    let (d, r) = w.send_message(&helper, MINUTE, &["--to", &id, "--message", "say 放行了"]);
    if d["message"]["delivered"] != "held" {
        w.t.fatal(format_args!("not held: {r:?}"));
    }
}

/// Claude Code's .claude.json with the plan usage it cached a minute ago:
/// what is used, in percent, of the five hours (which reset in two) and of the
/// week (with three days left).
pub fn claude_cache(account: &str, five_hour: f64, week: f64) -> String {
    // A Timestamp's JSON is RFC 3339's.
    let resets = |hours: i64| Timestamp { seconds: now_millis() / 1000 + hours * 3600, ..Default::default() };
    let used = |utilization: f64, hours| serde_json::json!({"utilization": utilization, "resets_at": resets(hours)});
    serde_json::json!({
        "oauthAccount": {"accountUuid": account},
        "cachedUsageUtilization": {
            "fetchedAtMs": now_millis() - 60_000,
            "accountUuid": account,
            "utilization": {"five_hour": used(five_hour, 2), "seven_day": used(week, 72)},
        },
    })
    .to_string()
}

/// A machine's environment for the desktop's quotabadge spec (所有者
/// 2026-12-19：会话顶栏额度徽章): Claude Code signed in, its plan usage cached
/// as it keeps it, the week 64% used with three days left of it, a pace at
/// which it runs out before it resets; its sessions run by the stand-in Claude
/// Code. The usage endpoint, never to be asked, answers 429.
#[cfg(unix)]
#[track_caller]
pub fn quota_badge_world(t: &crate::testing::T) -> Vec<String> {
    let endpoint = crate::http::Server::start(t, |_| 429);
    let url = endpoint.url.clone();
    t.cleanup(move || drop(endpoint));
    let dir = t.temp_dir();
    let (home, claude) = (join(&[&dir, "claude-home"]), join(&[&dir, "claude"]));
    write(t, &join(&[&home, "email"]), "home@example.com");
    let cache = claude_cache("00000000-0000-4000-8000-0000000000b0", 20.0, 64.0);
    write(t, &join(&[&home, ".claude.json"]), cache);
    let fake = crate::program::program(&crate::program::bin_dir(t), "fakeclaude");
    let script = format!(
        r#"#!/bin/sh
d="$CLAUDE_CONFIG_DIR"
case "$1 $2" in
"--version ") echo "2.1.330 (Claude Code)";;
"auth status") echo "{{\"loggedIn\":true,\"authMethod\":\"claude.ai\",\"email\":\"$(cat "$d/email")\"}}";;
*) exec {fake} "$@";;
esac
"#
    );
    write_script(t, &claude, &script);
    strings(&[
        &format!("AIDE_CLAUDE_BIN={claude}"),
        &format!("CLAUDE_CONFIG_DIR={home}"),
        &format!("FAKE_CLAUDE_DIR={home}"),
        &format!("AIDE_CLAUDE_USAGE_URL={url}"),
    ])
}
