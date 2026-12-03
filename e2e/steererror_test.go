package e2e

import (
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
	"time"

	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
)

// TestPL01SteeredMessageAfterErrorResult (工单 #239 P-L01): a message sent
// into a running Claude Code turn whose request then fails runs in that
// turn, as Claude Code goes on to it after the error: the turn ends with
// the message's result, one turn. The error used to end the turn, and the
// message's result came after it as a turn nobody started.
func TestPL01SteeredMessageAfterErrorResult(t *testing.T) {
	if testing.Short() {
		t.Skip("e2e")
	}
	if runtime.GOOS == "windows" {
		t.Skip("the fake agent is a shell script")
	}
	claude := filepath.Join(t.TempDir(), "claude")
	script := `#!/bin/sh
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
`
	if err := os.WriteFile(claude, []byte(script), 0o755); err != nil {
		t.Fatal(err)
	}
	w := newOwnerMac(t, []string{"AIDE_CLAUDE_BIN=" + claude}, &localv1.GrantSpec{})
	s, r := w.startSession(time.Minute, "--agent", "claude", "--prompt", "hi")
	if r.code != 0 {
		t.Fatalf("start: %+v", r)
	}
	id := s.SessionID
	eventually(t, 30*time.Second, "turn running", func() bool { return w.get(id).Status == "running" })
	if r := w.cli(time.Minute, "session", "send", id, "--message", "more"); r.code != 0 {
		t.Fatalf("send: %+v", r)
	}
	r = w.cli(time.Minute, "session", "wait", id, "-o", "json")
	if got := firstSession(r.stdout); r.code != 0 || got.Status != "idle" || got.Result != "second" || got.LastFailure != nil {
		t.Fatalf("the turn: %+v\n%s", got, r.stdout+r.stderr)
	}
	ev := w.cli(time.Minute, "session", "events", id)
	if n := strings.Count(ev.stdout, "done"); n != 1 || !strings.Contains(ev.stdout, "turn 1 done") {
		t.Fatalf("%d turns completed:\n%s", n, ev.stdout)
	}
}
