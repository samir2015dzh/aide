use aide_e2e::http::{Answer, serve};
use aide_e2e::worlds::{busy_endpoint, claude_cache, usage_totals};
use aide_e2e::*;

/// A stand-in Claude Code, signed in; cases are further ones of its script's
/// `case "$1"`.
fn claude(t: &T, version: &str, cases: &str) -> String {
    let bin = join(&[&t.temp_dir(), "claude"]);
    let script = format!(
        r#"#!/bin/sh
case "$1" in
--version) echo "{version} (Claude Code)"; exit 0;;
auth) echo '{{"loggedIn": true}}'; exit 0;;
{cases}
esac
exit 1
"#
    );
    write_script(t, &bin, &script);
    format!("AIDE_CLAUDE_BIN={bin}")
}

/// When the Claude plan usage cannot be read, `aide usage` says what lay
/// behind it (work order #35): the endpoint's HTTP status and its error, and
/// not just "api_error"; the account's token appears nowhere, not in the
/// output and not in aided's log.
pub fn TestClaudeUsageSaysWhy(t: &T) {
    t.unix_only("the stand-in Claude Code is a shell script");
    const TOKEN: &str = "sk-ant-oat01-E2EUSAGETOKEN0123456789abcdefghij";
    let home = t.temp_dir();
    let creds = json!({"claudeAiOauth": {"accessToken": TOKEN, "refreshToken": "sk-ant-ort01-E2EREFRESH",
        "expiresAt": now_millis() + 24 * 3600 * 1000, "scopes": ["user:inference"]}});
    write(t, &join(&[&home, ".claude", ".credentials.json"]), creds.to_string());
    let endpoint = serve(t, |_| Answer {
        headers: vec![("Content-Type".into(), "application/json".into())],
        ..Answer::of(
            401,
            r#"{"type":"error","error":{"type":"authentication_error","message":"OAuth token has expired."}}"#,
        )
    });
    let env = [claude(t, "2.1.312", ""), format!("HOME={home}"), format!("AIDE_CLAUDE_USAGE_URL={endpoint}")];
    let w = OwnerMac::new(t, &env);

    // What each source said, in order (工单 #104): Claude Code's cache first,
    // the endpoint last, whose failure is the reason.
    let mut r = Out::default();
    eventually(t, MINUTE, "aide usage says why it cannot read", || {
        r = w.cli(secs(30), &["usage"]);
        r.stdout.contains("read-fail: api_error (Claude Code cache: no config file of Claude Code's here; ")
            && r.stdout.contains("; usage endpoint: HTTP 401: authentication_error: OAuth token has expired.)")
    });
    let j = w.cli(secs(30), &["usage", "-o", "json"]);
    if !j.stdout.contains(r#"usage endpoint: HTTP 401: authentication_error: OAuth token has expired.""#) {
        fatal!(t, "json: {}", j.both());
    }
    let log = w.owner().output();
    if !log.contains("HTTP 401") {
        fatal!(t, "aided's log does not say why:\n{log}");
    }
    for out in [r.both(), j.both(), log] {
        if out.contains(TOKEN) || out.contains("E2EREFRESH") {
            fatal!(t, "the token leaked:\n{out}");
        }
    }
}

/// The plan usage Claude Code here last read and keeps in its config is the
/// reading when it is fresh (work order #104), as `aide usage` shows it, with
/// where it came from, though Claude Code's /usage, asked without a terminal,
/// answers with only that call's own totals, and the endpoint would fail.
pub fn TestClaudeUsageFromClaudeCodeCache(t: &T) {
    t.unix_only("the stand-in Claude Code is a shell script");
    let home = t.temp_dir();
    write(t, &join(&[&home, ".claude.json"]), claude_cache("00000000-0000-4000-8000-0000000000aa", 31., 64.));
    let usage = format!("-p) printf '%s\\n' '{}'; exit 0;;", usage_totals());
    let env = [
        claude(t, "2.1.330", &usage),
        format!("HOME={home}"),
        "CLAUDE_CONFIG_DIR=".into(),
        format!("AIDE_CLAUDE_USAGE_URL={}", busy_endpoint(t)),
    ];
    let w = OwnerMac::new(t, &env);

    let mut j = Out::default();
    eventually(t, MINUTE, "aide usage shows Claude Code's cached reading", || {
        j = w.cli(secs(30), &["usage", "-o", "json"]);
        j.stdout.contains(r#""source": "claude_code_cache""#)
    });
    for want in [r#""key": "five_hour""#, r#""utilization": 31"#, r#""key": "seven_day""#, r#""utilization": 64"#] {
        if !j.stdout.contains(want) {
            fatal!(t, "json lacks {want}: {}", j.stdout);
        }
    }
    if j.stdout.contains(r#""stale": true"#) || j.stdout.contains("seven_day_opus") {
        fatal!(t, "json: {}", j.stdout);
    }
    let r = w.cli(secs(30), &["usage"]);
    if !r.stdout.contains("five_hour") || !r.stdout.contains("31%") {
        fatal!(t, "aide usage: {}", r.both());
    }
}
