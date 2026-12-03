//go:build unix

package e2e

import (
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"testing"
	"time"

	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
)

// TestP01InterruptAgentNotReadingInput (工单 #239 P-01): a coding agent
// that stops reading its input while a message larger than the pipe holds
// is written to it can still be interrupted, starting and in a turn: the
// agent is ended and the session is idle again. The write used to keep the
// agent from being stopped, and its start from ending, for good.
func TestP01InterruptAgentNotReadingInput(t *testing.T) {
	if testing.Short() {
		t.Skip("e2e")
	}
	dir := t.TempDir()
	claude := filepath.Join(dir, "claude")
	// stuck-start: it reads nothing. stuck-turn: it takes the first message
	// and then reads nothing. Otherwise it answers each message.
	script := `#!/bin/sh
case "$1" in
--version) echo "2.1.312 (Claude Code)"; exit 0;;
auth) echo '{"loggedIn": true}'; exit 0;;
esac
[ "$2" = /usage ] && exit 0
D=` + dir + `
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
`
	if err := os.WriteFile(claude, []byte(script), 0o755); err != nil {
		t.Fatal(err)
	}
	w := newOwnerMac(t, []string{"AIDE_CLAUDE_BIN=" + claude}, &localv1.GrantSpec{})
	status := func(id string) string {
		return jsonDoc(t, w.cli(time.Minute, "session", "get", id, "-o", "json"))["session"].(map[string]any)["status"].(string)
	}
	pidOf := func(name string) int {
		var pid int
		eventually(t, 30*time.Second, "the agent started ("+name+")", func() bool {
			b, err := os.ReadFile(filepath.Join(dir, name))
			pid, _ = strconv.Atoi(strings.TrimSpace(string(b)))
			return err == nil && pid > 0
		})
		return pid
	}
	ended := func(pid int) bool { return !alive(pid) }
	big := strings.Repeat("x", 100<<10) // more than a pipe holds, less than an argument may be

	// Interrupted while starting: the first prompt does not fit the pipe.
	if err := os.WriteFile(filepath.Join(dir, "stuck-start"), nil, 0o600); err != nil {
		t.Fatal(err)
	}
	s, r := w.startSession(time.Minute, "--agent", "claude", "--prompt", big)
	if r.code != 0 {
		t.Fatalf("start: %+v", r)
	}
	id := s.SessionID
	pid := pidOf("pid-start")
	if r := w.cli(time.Minute, "session", "interrupt", id); r.code != 0 {
		t.Fatalf("interrupt while starting: %+v", r)
	}
	eventually(t, 30*time.Second, "idle after the interrupt while starting", func() bool { return status(id) == "idle" })
	eventually(t, 30*time.Second, "the starting agent ended", func() bool { return ended(pid) })

	// Interrupted in a turn while a message is written to it.
	if err := os.WriteFile(filepath.Join(dir, "stuck-turn"), nil, 0o600); err != nil {
		t.Fatal(err)
	}
	if r := w.cli(time.Minute, "session", "send", id, "--message", "go"); r.code != 0 {
		t.Fatalf("send: %+v", r)
	}
	pid = pidOf("pid-turn")
	eventually(t, 30*time.Second, "turn running", func() bool { return status(id) == "running" })
	sender := start(t, "sender", w.cliEnv, filepath.Join(w.bin, "aide"), "session", "send", id, "--message", big)
	// Gives the message time to reach the agent's full input; the test
	// passes either way once fixed, only it would not catch the bug.
	time.Sleep(time.Second)
	if r := w.cli(time.Minute, "session", "interrupt", id); r.code != 0 {
		t.Fatalf("interrupt in a turn: %+v", r)
	}
	eventually(t, 30*time.Second, "the agent of the turn ended", func() bool { return ended(pid) })
	if c := sender.wait(t, 30*time.Second); c != 0 {
		t.Fatalf("the message written to the stuck agent: exit %d\n%s", c, sender.output())
	}
	eventually(t, 30*time.Second, "idle after the interrupt in a turn", func() bool { return status(id) == "idle" })
	// The session goes on with a new agent.
	if s, r := w.send(time.Minute, id, "again"); r.code != 0 || s.Result != "done" {
		t.Fatalf("after the interrupts: %+v\n%s", s, r.stdout+r.stderr)
	}
}

// TestP01InterruptStartOfACPAndCodexAgentNotReadingInput (工单 #239,
// P-01's kind): an ACP agent, and Codex, that answer the start's handshake
// and then read nothing while a first prompt larger than the pipe holds is
// written to them can still be interrupted: the agent is ended and the
// session is idle again, and goes on with the next message. The write used
// to keep the start from ending for good.
func TestP01InterruptStartOfACPAndCodexAgentNotReadingInput(t *testing.T) {
	if testing.Short() {
		t.Skip("e2e")
	}
	dir := t.TempDir()
	bin := binaries(t)
	// stuck-<agent>: it answers the handshake, then reads nothing. Otherwise
	// it is the fake agent.
	idOf := `$(printf '%s' "$l" | sed 's/.*"id":\([0-9]*\).*/\1/')`
	acp := `#!/bin/sh
D=` + dir + `
if [ -e $D/stuck-acp ] && [ "$1" != --version ]; then
	read l; echo '{"jsonrpc":"2.0","id":'` + idOf + `',"result":{"protocolVersion":1,"agentCapabilities":{}}}'
	read l || exit 0
	case "$l" in *'"session/new"'*) ;; *) exit 1;; esac
	rm $D/stuck-acp
	echo '{"jsonrpc":"2.0","id":'` + idOf + `',"result":{"sessionId":"stuck"}}'
	echo $$ > $D/pid.tmp; mv $D/pid.tmp $D/pid-acp; exec sleep 600
fi
exec ` + filepath.Join(bin, "fakeacp") + ` "$@"
`
	codex := `#!/bin/sh
case "$1" in
--version) echo "codex-cli 0.164.0"; exit 0;;
login) echo "Logged in using ChatGPT"; exit 0;;
esac
D=` + dir + `
if [ -e $D/stuck-codex ]; then
	read l; echo '{"id":'` + idOf + `',"result":{}}'
	read l; read l || exit 0
	case "$l" in *'"thread/start"'*) ;; *) exit 1;; esac
	rm $D/stuck-codex
	echo '{"id":'` + idOf + `',"result":{"thread":{"id":"stuck"}}}'
	echo $$ > $D/pid.tmp; mv $D/pid.tmp $D/pid-codex; exec sleep 600
fi
exec ` + filepath.Join(bin, "fakecodex") + ` "$@"
`
	for name, script := range map[string]string{"gemini-acp": acp, "codex": codex} {
		if err := os.WriteFile(filepath.Join(dir, name), []byte(script), 0o755); err != nil {
			t.Fatal(err)
		}
	}
	w := newOwnerMac(t, []string{"AIDE_GEMINI_BIN=" + filepath.Join(dir, "gemini-acp"), "FAKE_ACP_STATE=" + t.TempDir(),
		"AIDE_CODEX_BIN=" + filepath.Join(dir, "codex")}, &localv1.GrantSpec{Agents: []string{"gemini", "codex"}})
	big := strings.Repeat("x", 100<<10) // more than a pipe holds, less than an argument may be
	for _, c := range []struct{ agent, stuck, again string }{
		{"gemini", "acp", "say again"},
		{"codex", "codex", "again"},
	} {
		t.Run(c.agent, func(t *testing.T) {
			if err := os.WriteFile(filepath.Join(dir, "stuck-"+c.stuck), nil, 0o600); err != nil {
				t.Fatal(err)
			}
			s, r := w.startSession(time.Minute, "--agent", c.agent, "--prompt", big)
			if r.code != 0 {
				t.Fatalf("start: %+v", r)
			}
			var pid int
			eventually(t, 30*time.Second, "the agent started", func() bool {
				b, err := os.ReadFile(filepath.Join(dir, "pid-"+c.stuck))
				pid, _ = strconv.Atoi(strings.TrimSpace(string(b)))
				return err == nil && pid > 0
			})
			if r := w.cli(time.Minute, "session", "interrupt", s.SessionID); r.code != 0 {
				t.Fatalf("interrupt while starting: %+v", r)
			}
			eventually(t, 30*time.Second, "the starting agent ended", func() bool { return !alive(pid) })
			eventually(t, 30*time.Second, "idle after the interrupt", func() bool { return w.get(s.SessionID).Status == "idle" })
			if s2, r := w.send(time.Minute, s.SessionID, c.again); r.code != 0 || s2.Status != "idle" || !strings.HasSuffix(s2.Result, "again") {
				t.Fatalf("after the interrupt: %+v\n%s", s2, r.stdout+r.stderr)
			}
		})
	}
}
