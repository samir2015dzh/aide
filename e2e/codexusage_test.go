package e2e

import (
	"encoding/json"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
)

// TestCodexTurnUsage: Codex reports its thread's running token total; each
// turn counts its own tokens, not the total so far, also a turn of a new
// Codex process that resumed the thread (its first total holds the earlier
// turns). The fake Codex spends 300 input and 150 output tokens a turn.
func TestCodexTurnUsage(t *testing.T) {
	unixOnly(t, "its fake codex is a shell script")
	if testing.Short() {
		t.Skip("e2e")
	}
	dir := t.TempDir()
	threads := filepath.Join(dir, "threads")
	os.Mkdir(threads, 0o755)
	codex := filepath.Join(dir, "codex")
	os.WriteFile(codex, []byte(`#!/bin/sh
case "$1" in
--version) echo "codex-cli 0.167.0";;
login) echo "Logged in using ChatGPT";;
*) FAKE_CODEX_THREADS=`+threads+` exec `+filepath.Join(binaries(t), "fakecodex")+` "$@";;
esac
`), 0o755)
	w := newOwnerMac(t, []string{"AIDE_CODEX_BIN=" + codex}, &localv1.GrantSpec{Agents: []string{"codex"}})
	calls := func() string { b, _ := os.ReadFile(filepath.Join(threads, "calls")); return string(b) }

	s, r := w.startSession(60*time.Second, "--agent", "codex", "--wait", "--prompt", "one")
	if r.code != 0 || s.Status != "idle" || s.Ref == "" {
		t.Fatalf("start: %d %s %s", r.code, r.stdout, r.stderr)
	}
	if _, r := w.send(60*time.Second, s.SessionID, "two"); r.code != 0 {
		t.Fatalf("second turn: %d %s %s", r.code, r.stdout, r.stderr)
	}
	// Archived and back: the next turn is a new Codex process's.
	if r := w.cli(30*time.Second, "session", "archive", s.SessionID); r.code != 0 {
		t.Fatalf("archive: %+v", r)
	}
	if r := w.cli(30*time.Second, "session", "unarchive", s.SessionID); r.code != 0 {
		t.Fatalf("unarchive: %+v", r)
	}
	if _, r := w.send(60*time.Second, s.SessionID, "three"); r.code != 0 {
		t.Fatalf("third turn: %d %s %s", r.code, r.stdout, r.stderr)
	}
	if !strings.Contains(calls(), "thread/resume "+s.Ref+"\n") {
		t.Fatalf("the third turn did not resume the thread:\n%s", calls())
	}

	r = w.cli(time.Minute, "session", "insights", s.SessionID, "-o", "json")
	type usage struct {
		InputTokens  uint64 `json:"input_tokens"`
		OutputTokens uint64 `json:"output_tokens"`
	}
	var got struct {
		Insights struct {
			Turns []struct {
				Usage usage `json:"usage"`
			} `json:"turns"`
			Usage usage `json:"usage"`
		} `json:"insights"`
	}
	if err := json.Unmarshal([]byte(r.stdout), &got); err != nil || r.code != 0 {
		t.Fatalf("insights: %v %+v", err, r)
	}
	g := got.Insights
	if len(g.Turns) != 3 {
		t.Fatalf("turns: %s", r.stdout)
	}
	for i, x := range g.Turns {
		if x.Usage != (usage{300, 150}) {
			t.Fatalf("turn %d usage %+v, want 300/150: %s", i+1, x.Usage, r.stdout)
		}
	}
	if g.Usage != (usage{900, 450}) {
		t.Fatalf("session usage %+v, want 900/450", g.Usage)
	}
}
