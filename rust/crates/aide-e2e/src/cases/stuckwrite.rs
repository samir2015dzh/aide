use aide_e2e::machines::alive;
use aide_e2e::*;

/// More than a pipe holds, less than an argument may be.
fn big() -> String {
    "x".repeat(100 << 10)
}

/// The process id a fake agent wrote before it stopped reading, and that it
/// ends within 30 s.
#[track_caller]
fn pid_of(t: &T, file: &str) -> i32 {
    let mut pid = 0;
    eventually(t, secs(30), &format!("the agent started ({file})"), || {
        pid = std::fs::read_to_string(file).ok().and_then(|x| x.trim().parse().ok()).unwrap_or(0);
        pid > 0
    });
    pid
}

/// 工单 #239 P-01: a coding agent that stops reading its input while a
/// message larger than the pipe holds is written to it can still be
/// interrupted, starting and in a turn: the agent is ended and the session is
/// idle again. The write used to keep the agent from being stopped, and its
/// start from ending, for good.
pub fn TestP01InterruptAgentNotReadingInput(t: &T) {
    let dir = t.temp_dir();
    let claude = join(&[&dir, "claude"]);
    // stuck-start: it reads nothing. stuck-turn: it takes the first message
    // and then reads nothing. Otherwise it answers each message.
    let script = r#"#!/bin/sh
case "$1" in
--version) echo "2.1.312 (Claude Code)"; exit 0;;
auth) echo '{"loggedIn": true}'; exit 0;;
esac
[ "$2" = /usage ] && exit 0
D=DIR
id=fake-session
while [ $# -gt 0 ]; do case "$1" in --session-id|--resume) id=$2;; esac; shift; done
if [ -e $D/stuck-start ]; then rm $D/stuck-start; echo $$ > $D/pid.tmp; mv $D/pid.tmp $D/pid-start; exec sleep 600; fi
init() { echo '{"type":"system","subtype":"init","session_id":"'$id'","model":"claude-fake"}'; }
if [ -e $D/stuck-turn ]; then
	rm $D/stuck-turn
	read l; init; read l
	echo '{"type":"assistant","message":{"content":[{"type":"text","text":"working"}]}}'
	echo $$ > $D/pid.tmp; mv $D/pid.tmp $D/pid-turn; exec sleep 600
fi
while read l; do
	case "$l" in
	*'"subtype":"initialize"'*) init;;
	*'"type":"user"'*)
		echo '{"type":"user","message":{"role":"user","content":"x"},"isReplay":true}'
		echo '{"type":"result","subtype":"success","result":"done","usage":{"input_tokens":1,"output_tokens":1}}';;
	esac
done
"#;
    write_script(t, &claude, &script.replace("DIR", &dir));
    let w = OwnerMac::new(t, &[format!("AIDE_CLAUDE_BIN={claude}")]);
    let file = |name: &str| join(&[&dir, name]);

    // Interrupted while starting: the first prompt does not fit the pipe.
    write(t, &file("stuck-start"), "");
    let (s, r) = w.start_session(MINUTE, &["--agent", "claude", "--prompt", &big()]);
    if r.code != 0 {
        fatal!(t, "start: {r:?}");
    }
    let id = s.session_id.as_str();
    let is = |status: &str, what: &str| eventually(t, secs(30), what, || w.get(id).status == status);
    let interrupt = |what: &str| {
        w.cli(MINUTE, &["session", "interrupt", id]).must(t, what, 0, &[]);
    };
    let pid = pid_of(t, &file("pid-start"));
    interrupt("interrupt while starting");
    is("idle", "idle after the interrupt while starting");
    eventually(t, secs(30), "the starting agent ended", || !alive(pid));

    // Interrupted in a turn while a message is written to it.
    write(t, &file("stuck-turn"), "");
    w.cli(MINUTE, &["session", "send", id, "--message", "go"]).must(t, "send", 0, &[]);
    let pid = pid_of(t, &file("pid-turn"));
    is("running", "turn running");
    let args = ["session", "send", id, "--message", &big()];
    let sender = start(t, "sender", &w.cli_env, &w.program("aide"), &args);
    // Gives the message time to reach the agent's full input; the test passes
    // either way once fixed, only it would not catch the bug.
    std::thread::sleep(secs(1));
    interrupt("interrupt in a turn");
    eventually(t, secs(30), "the agent of the turn ended", || !alive(pid));
    let code = sender.wait(t, secs(30));
    if code != 0 {
        fatal!(t, "the message written to the stuck agent: exit {code}\n{}", sender.output());
    }
    is("idle", "idle after the interrupt in a turn");
    // The session goes on with a new agent.
    let (s, r) = w.send(MINUTE, id, "again");
    if r.code != 0 || s.result != "done" {
        fatal!(t, "after the interrupts: {r:?}");
    }
}

/// 工单 #239, P-01's kind: an ACP agent, and Codex, that answer the start's
/// handshake and then read nothing while a first prompt larger than the pipe
/// holds is written to them can still be interrupted: the agent is ended and
/// the session is idle again, and goes on with the next message. The write
/// used to keep the start from ending for good.
pub fn TestP01InterruptStartOfACPAndCodexAgentNotReadingInput(t: &T) {
    let dir = t.temp_dir();
    // stuck-<agent>: it answers the handshake, then reads nothing. Otherwise
    // it is the fake agent.
    let acp = r#"#!/bin/sh
D=DIR
if [ -e $D/stuck-gemini ] && [ "$1" != --version ]; then
	read l; echo '{"jsonrpc":"2.0","id":'ID',"result":{"protocolVersion":1,"agentCapabilities":{}}}'
	read l || exit 0
	case "$l" in *'"session/new"'*) ;; *) exit 1;; esac
	rm $D/stuck-gemini
	echo '{"jsonrpc":"2.0","id":'ID',"result":{"sessionId":"stuck"}}'
	echo $$ > $D/pid.tmp; mv $D/pid.tmp $D/pid-gemini; exec sleep 600
fi
exec FAKE "$@"
"#;
    let codex = r#"#!/bin/sh
case "$1" in
--version) echo "codex-cli 0.164.0"; exit 0;;
login) echo "Logged in using ChatGPT"; exit 0;;
esac
D=DIR
if [ -e $D/stuck-codex ]; then
	read l; echo '{"id":'ID',"result":{}}'
	read l; read l || exit 0
	case "$l" in *'"thread/start"'*) ;; *) exit 1;; esac
	rm $D/stuck-codex
	echo '{"id":'ID',"result":{"thread":{"id":"stuck"}}}'
	echo $$ > $D/pid.tmp; mv $D/pid.tmp $D/pid-codex; exec sleep 600
fi
exec FAKE "$@"
"#;
    let file = |name: &str| join(&[&dir, name]);
    for (name, script, fake) in [("gemini", acp, "fakeacp"), ("codex", codex, "fakecodex")] {
        let id_of = r#"$(printf '%s' "$l" | sed 's/.*"id":\([0-9]*\).*/\1/')"#;
        let script = script.replace("DIR", &dir).replace("ID", id_of).replace("FAKE", &program(&bin_dir(t), fake));
        write_script(t, &file(name), &script);
    }
    let env = [
        format!("AIDE_GEMINI_BIN={}", file("gemini")),
        format!("FAKE_ACP_STATE={}", t.temp_dir()),
        format!("AIDE_CODEX_BIN={}", file("codex")),
    ];
    let w = OwnerMac::for_agents(t, &env, &["gemini", "codex"]);
    for (agent, again) in [("gemini", "say again"), ("codex", "again")] {
        t.run(agent, |t| {
            write(t, &file(&format!("stuck-{agent}")), "");
            let (s, r) = w.start_session(MINUTE, &["--agent", agent, "--prompt", &big()]);
            if r.code != 0 {
                fatal!(t, "start: {r:?}");
            }
            let id = s.session_id.as_str();
            let pid = pid_of(t, &file(&format!("pid-{agent}")));
            w.cli(MINUTE, &["session", "interrupt", id]).must(t, "interrupt while starting", 0, &[]);
            eventually(t, secs(30), "the starting agent ended", || !alive(pid));
            eventually(t, secs(30), "idle after the interrupt", || w.get(id).status == "idle");
            let (s, r) = w.send(MINUTE, id, again);
            if r.code != 0 || s.status != "idle" || !s.result.ends_with("again") {
                fatal!(t, "after the interrupt: {r:?}");
            }
        });
    }
}
