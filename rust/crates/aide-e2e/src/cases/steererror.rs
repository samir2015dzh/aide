use aide_e2e::*;

/// A message sent into a running Claude Code turn whose request then fails
/// (工单 #239 P-L01) runs in that turn, as Claude Code goes on to it after
/// the error: the turn ends with the message's result, one turn. The error
/// used to end the turn, and the message's result came after it as a turn
/// nobody started.
pub fn TestPL01SteeredMessageAfterErrorResult(t: &T) {
    t.unix_only("the fake agent is a shell script");
    let claude = join(&[&t.temp_dir(), "claude"]);
    let script = r##"#!/bin/sh
case "$1" in
--version) echo "2.1.335 (Claude Code)"; exit 0;;
auth) echo '{"loggedIn": true}'; exit 0;;
esac
[ "$2" = /usage ] && exit 0
id=fake-session
while [ $# -gt 0 ]; do case "$1" in --session-id|--resume) id=$2;; esac; shift; done
read l
echo '{"type":"system","subtype":"init","session_id":"'$id'","model":"claude-fake"}'
read l
echo '{"type":"user","message":{"role":"user","content":"x"},"isReplay":true}'
echo '{"type":"assistant","message":{"content":[{"type":"text","text":"first"}]}}'
read l
echo '{"type":"result","subtype":"success","is_error":true,"result":"API Error: 500","usage":{"input_tokens":1,"output_tokens":1}}'
echo '{"type":"user","message":{"role":"user","content":"x"},"isReplay":true}'
echo '{"type":"result","subtype":"success","result":"second","usage":{"input_tokens":1,"output_tokens":1}}'
exec sleep 600
"##;
    write_script(t, &claude, script);
    let w = OwnerMac::new(t, &[format!("AIDE_CLAUDE_BIN={claude}")]);
    let (s, r) = w.start_session(MINUTE, &["--agent", "claude", "--prompt", "hi"]);
    if r.code != 0 {
        fatal!(t, "start: {r:?}");
    }
    let id = &s.session_id;
    eventually(t, secs(30), "turn running", || w.get(id).status == "running");
    let r = w.cli(MINUTE, &["session", "send", id, "--message", "more"]);
    if r.code != 0 {
        fatal!(t, "send: {r:?}");
    }
    let r = w.cli(MINUTE, &["session", "wait", id, "-o", "json"]);
    let got = SessionJson::first(&r.stdout);
    if r.code != 0 || got.status != "idle" || got.result != "second" || got.last_failure.is_some() {
        fatal!(t, "the turn: {got:?}\n{}", r.both());
    }
    let ev = w.cli(MINUTE, &["session", "events", id]).stdout;
    let n = ev.matches("done").count();
    if n != 1 || !ev.contains("turn 1 done") {
        fatal!(t, "{n} turns completed:\n{ev}");
    }
}
