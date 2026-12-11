package claude

import (
	"context"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
	"time"

	"github.com/samir2015dzh/aide/internal/provider"
)

// bgScript starts a fake Claude Code running script after it read its
// initialize request and its prompt.
func bgScript(t *testing.T, script string) (provider.Session, string) {
	t.Helper()
	scripted(t)
	dir := t.TempDir()
	bin := filepath.Join(dir, "claude")
	if err := os.WriteFile(bin, []byte("#!/bin/sh\nread init\nread prompt\n"+script+"sleep 5\n"), 0o755); err != nil {
		t.Fatal(err)
	}
	s, err := (&Provider{Binary: bin}).Start(context.Background(), provider.StartSpec{WorkDir: dir, Prompt: "hi", Env: os.Environ()})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { s.Close() })
	return s, dir
}

func echo(line string) string { return "echo '" + line + "'\n" }

const (
	bgReplay   = `{"type":"user","message":{"role":"user","content":"hi"},"isReplay":true}`
	bgStarted  = `{"type":"assistant","message":{"content":[{"type":"text","text":"started it"}]}}`
	bgListed   = `{"type":"system","subtype":"background_tasks_changed","tasks":[{"task_id":"b1","task_type":"local_bash","description":"verify at 21:00"},{"task_id":"w1","task_type":"monitor","description":"watcher","ambient":true},{"task_id":"s1","task_type":"local_bash","description":"of a subagent","parent_task_id":"a1"}],"session_id":"x"}`
	bgResult   = `{"type":"result","subtype":"success","result":"started it","usage":{"input_tokens":1,"output_tokens":1}}`
	bgEnded    = `{"type":"system","subtype":"task_notification","task_id":"b1","status":"completed","output_file":"/tmp/b1","summary":"Background command \"verify at 21:00\" completed (exit code 0)","session_id":"x"}`
	bgNone     = `{"type":"system","subtype":"background_tasks_changed","tasks":[],"session_id":"x"}`
	bgFinished = `{"type":"assistant","message":{"content":[{"type":"text","text":"opened the PR"}]}}`
	bgResult2  = `{"type":"result","subtype":"success","result":"opened the PR","usage":{"input_tokens":1,"output_tokens":1}}`
)

// events reads s's events until n turns completed.
func turnsOf(t *testing.T, s provider.Session, n int) []provider.Event {
	t.Helper()
	var out []provider.Event
	for done := 0; done < n; {
		select {
		case e, ok := <-s.Events():
			if !ok {
				t.Fatalf("events ended after %+v", out)
			}
			out = append(out, e)
			if e.Kind == provider.EventTurnCompleted {
				done++
			}
		case <-time.After(10 * time.Second):
			t.Fatalf("timed out after %+v", out)
		}
	}
	return out
}

func kinds(es []provider.Event) []provider.EventKind {
	var out []provider.EventKind
	for _, e := range es {
		if e.Kind != provider.EventAgentDraft {
			out = append(out, e.Kind)
		}
	}
	return out
}

// 工单 #276: work Claude Code leaves running in the background keeps its
// process (Background), and the turn it begins by itself when the work
// ends is a turn: reported before its output, with what ended.
func TestBackgroundWorkWakesTheSession(t *testing.T) {
	s, _ := bgScript(t, echo(bgReplay)+echo(bgStarted)+echo(bgListed)+echo(bgResult)+
		"sleep 1\n"+echo(bgEnded)+echo(bgNone)+echo(bgFinished)+echo(bgResult2))
	b := s.(provider.Backgrounder)
	first := turnsOf(t, s, 1)
	if got, want := kinds(first), []provider.EventKind{provider.EventAgentMessage, provider.EventBackground, provider.EventTurnCompleted}; !slices.Equal(got, want) {
		t.Fatalf("first turn: %v, want %v (%+v)", got, want, first)
	}
	if got := first[1].Tasks; !slices.Equal(got, []string{"verify at 21:00"}) {
		t.Fatalf("background work: %q (a watcher and a subagent's own are not)", got)
	}
	if !b.Background() {
		t.Fatal("Background() false while the command runs")
	}
	second := turnsOf(t, s, 1)
	if got, want := kinds(second), []provider.EventKind{provider.EventBackground, provider.EventWake, provider.EventAgentMessage, provider.EventTurnCompleted}; !slices.Equal(got, want) {
		t.Fatalf("woken turn: %v, want %v (%+v)", got, want, second)
	}
	if len(second[0].Tasks) != 0 || b.Background() {
		t.Fatalf("background work after it ended: %q, %v", second[0].Tasks, b.Background())
	}
	if w := second[1].Text; !strings.Contains(w, `"verify at 21:00" completed`) {
		t.Fatalf("woken by %q", w)
	}
	if e := second[3]; e.Text != "opened the PR" || e.IsError {
		t.Fatalf("woken turn's result: %+v", e)
	}
}

// Should Claude Code begin no turn when its background work ended, Aide
// begins one, saying what ended; with a CLI that does not list its
// background work, task_started and task_notification stand in for it.
func TestAideWakesTheSessionClaudeDidNot(t *testing.T) {
	old := wakeGrace
	wakeGrace = 300 * time.Millisecond
	t.Cleanup(func() { wakeGrace = old })
	started := `{"type":"system","subtype":"task_started","task_id":"b1","description":"verify at 21:00","task_type":"local_bash","is_backgrounded":true,"session_id":"x"}`
	s, dir := bgScript(t, echo(bgReplay)+echo(bgStarted)+echo(started)+echo(bgResult)+
		"sleep 1\n"+echo(bgEnded)+
		// It begins nothing until it reads a message.
		"read wake\necho \"$wake\" > \"$(dirname \"$0\")/woken\"\n"+
		echo(`{"type":"user","message":{"role":"user","content":"x"},"isReplay":true}`)+echo(bgFinished)+echo(bgResult2))
	b := s.(provider.Backgrounder)
	first := turnsOf(t, s, 1)
	if got, want := kinds(first), []provider.EventKind{provider.EventAgentMessage, provider.EventBackground, provider.EventTurnCompleted}; !slices.Equal(got, want) || !b.Background() {
		t.Fatalf("first turn: %v, want %v; Background %v", got, want, b.Background())
	}
	second := turnsOf(t, s, 1)
	if got, want := kinds(second), []provider.EventKind{provider.EventBackground, provider.EventWake, provider.EventAgentMessage, provider.EventTurnCompleted}; !slices.Equal(got, want) {
		t.Fatalf("woken turn: %v, want %v (%+v)", got, want, second)
	}
	woken, _ := os.ReadFile(filepath.Join(dir, "woken"))
	if !strings.Contains(string(woken), "[Aide] Work you left running in the background ended") || !strings.Contains(string(woken), "verify at 21:00") {
		t.Fatalf("Aide's message: %s", woken)
	}
	if e := second[3]; e.Text != "opened the PR" {
		t.Fatalf("woken turn's result: %+v", e)
	}
}
