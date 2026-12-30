use aide_e2e::*;

/// A coding agent that never answers (a stand-in for Claude Code stuck while
/// an MCP server starts) is stopped as stalled. The failure and the machine's
/// log say what it was running and what it printed last, and nothing it
/// started outlives it.
pub fn TestStallSaysWhatTheAgentWasDoing(t: &T) {
    if cfg!(windows) {
        t.skip("Windows lists no programs");
    }
    let marker = format!("aide-stall-{}", now_millis());
    let claude = join(&[&t.temp_dir(), "claude"]);
    let script = format!(
        r#"#!/bin/sh
case "$1" in
--version) echo "2.1.312 (Claude Code)"; exit 0;;
auth) echo '{{"loggedIn": true}}'; exit 0;;
esac
# The plan's usage, read in the background (工单 #86): answered at once, as Claude Code's own /usage is.
[ "$2" = /usage ] && exit 0
echo "connecting to MCP server slow-mcp" >&2
/bin/sh -c 'sleep 600; :' {marker} &
wait
"#
    );
    write_script(t, &claude, &script);
    let env = vec![format!("AIDE_CLAUDE_BIN={claude}")];
    let w = OwnerMac::with(t, Setup { env, args: strings(&["--idle-timeout", "2s"]), ..Setup::default() });
    let (s, r) = w.start_session(2 * MINUTE, &["--agent", "claude", "--wait", "--prompt", "hello"]);
    let failure = s.last_failure.unwrap_or_default();
    if r.code != 7 || failure.kind != "stalled" {
        fatal!(t, "stall: {r:?}");
    }
    let running = format!("; running: sleep 600, sh -c sleep 600; : {marker}");
    for want in ["no output from the agent for 2s", &running, "; stderr: connecting to MCP server slow-mcp"] {
        if !failure.message.contains(want) {
            fatal!(t, "failure without {want:?}: {}", failure.message);
        }
    }
    let log = w.owner().output();
    for want in [r#"msg="agent started""#, r#"msg="stopping a stalled turn""#, &marker, r#"msg="turn failed""#] {
        if !log.contains(want) {
            fatal!(t, "machine log without {want:?}:\n{log}");
        }
    }
    eventually(t, secs(10), "the agent's programs gone", || {
        let found = std::process::Command::new("pgrep").args(["-f", &marker]).output();
        !found.or_fatal(t, "pgrep").status.success()
    });
}
