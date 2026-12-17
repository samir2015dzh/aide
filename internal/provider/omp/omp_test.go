package omp

import (
	"context"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
	"time"

	"github.com/samir2015dzh/aide/internal/provider"
)

func writeFakeOmp(t *testing.T) string {
	t.Helper()
	if runtime.GOOS == "windows" {
		t.Skip("shell fake binary")
	}
	dir := t.TempDir()
	bin := filepath.Join(dir, "omp")
	script := `#!/bin/sh
if [ "$1" = "--version" ]; then
  echo "omp 1.2.0"
  exit 0
fi
if [ "$1" = "--list-models" ]; then
  echo "anthropic/claude-opus-4-5"
  exit 0
fi
echo '{"type":"ready","protocolVersion":2}'
while IFS= read -r line; do
  case "$line" in
    *'"type":"negotiate_protocol"'*)
      echo '{"type":"response","command":"negotiate_protocol","success":true}'
      ;;
    *'"type":"get_state"'*)
      echo '{"type":"response","command":"get_state","success":true,"data":{"sessionId":"omp-sess-7","sessionFile":"/tmp/omp-7.jsonl"}}'
      ;;
    *'"type":"prompt"'*)
      echo '{"type":"message_update","assistantMessageEvent":{"type":"text_delta","delta":"hello from omp"}}'
      echo '{"type":"agent_end"}'
      ;;
  esac
done
`
	if err := os.WriteFile(bin, []byte(script), 0o755); err != nil {
		t.Fatal(err)
	}
	return bin
}

func TestOmpDiscoverAndTurn(t *testing.T) {
	bin := writeFakeOmp(t)
	p := &Provider{Binary: bin}
	info := p.Discover(context.Background())
	if !info.Available || !info.Capabilities.Restart || info.Capabilities.SwitchModelInSession {
		t.Fatalf("expected omp available with Restart capability: %+v", info)
	}
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	defer cancel()
	sess, err := p.Start(ctx, provider.StartSpec{WorkDir: t.TempDir(), Prompt: "ping omp"})
	if err != nil {
		t.Fatalf("Start failed: %v", err)
	}
	defer sess.Close()
	var text strings.Builder
	var done bool
	for ev := range sess.Events() {
		text.WriteString(ev.Text)
		if ev.Kind == provider.EventTurnCompleted {
			done = true
			break
		}
	}
	if !done || !strings.Contains(text.String(), "hello from omp") {
		t.Fatalf("unexpected omp output: text=%q done=%v", text.String(), done)
	}
}

// One prompt that calls a tool is two model calls: two turn_end, then one
// agent_end. Only agent_end ends the turn; thinking and tool-call argument
// deltas are not reply text (工单 #297 条目 5、10).
func TestOmpTurnEndsAtAgentEndOnlyWithTextDeltas(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("shell fake binary")
	}
	bin := filepath.Join(t.TempDir(), "omp")
	script := `#!/bin/sh
while IFS= read -r line; do
  case "$line" in
    *'"type":"prompt"'*)
      echo '{"type":"agent_start"}'
      echo '{"type":"turn_start"}'
      echo '{"type":"message_update","assistantMessageEvent":{"type":"thinking_delta","delta":"SECRET-THOUGHT"}}'
      echo '{"type":"message_update","assistantMessageEvent":{"type":"text_delta","delta":"let me look"}}'
      echo '{"type":"message_update","assistantMessageEvent":{"type":"toolcall_delta","delta":"{\"cmd\":\"ls\"}"}}'
      echo '{"type":"tool_execution_start","toolCallId":"tc_1","toolName":"bash","args":{"cmd":"ls"}}'
      echo '{"type":"tool_execution_end","toolCallId":"tc_1","toolName":"bash","result":{"output":"ok"}}'
      echo '{"type":"turn_end"}'
      echo '{"type":"turn_start"}'
      echo '{"type":"message_update","assistantMessageEvent":{"type":"text_delta","delta":"all done"}}'
      echo '{"type":"turn_end"}'
      echo '{"type":"agent_end"}'
      ;;
  esac
done
`
	if err := os.WriteFile(bin, []byte(script), 0o755); err != nil {
		t.Fatal(err)
	}
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	defer cancel()
	sess, err := (&Provider{Binary: bin}).Start(ctx, provider.StartSpec{WorkDir: t.TempDir(), Prompt: "go"})
	if err != nil {
		t.Fatal(err)
	}
	var msgs []string
	var completed []provider.Event
	var all strings.Builder
	for ev := range sess.Events() {
		if ev.Kind != provider.EventToolCall && ev.Kind != provider.EventToolResult {
			all.WriteString(ev.Text)
		}
		switch ev.Kind {
		case provider.EventAgentMessage:
			msgs = append(msgs, ev.Text)
		case provider.EventTurnCompleted:
			completed = append(completed, ev)
			if len(completed) == 1 {
				sess.Close()
			}
		}
	}
	if len(completed) != 1 || completed[0].IsError || completed[0].Text != "all done" {
		t.Fatalf("want one completion with the last reply, got %+v", completed)
	}
	if strings.Join(msgs, "|") != "let me look|all done" {
		t.Fatalf("messages = %q", msgs)
	}
	if strings.Contains(all.String(), "SECRET-THOUGHT") || strings.Contains(all.String(), "cmd") {
		t.Fatalf("thinking or tool arguments leaked into reply text: %q", all.String())
	}
}

// Found on the PATH it was looked for on, its interpreter is there too: the
// check runs with that PATH, not the service's own bare one (工单 #297 条目 11).
func TestOmpDiscoverUsesSearchPath(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("shell fake binary")
	}
	dir := t.TempDir()
	runtimeBin := filepath.Join(dir, "fakenode297")
	if err := os.WriteFile(runtimeBin, []byte("#!/bin/sh\nexec /bin/sh \"$@\"\n"), 0o755); err != nil {
		t.Fatal(err)
	}
	bin := filepath.Join(dir, "omp")
	if err := os.WriteFile(bin, []byte("#!/usr/bin/env fakenode297\necho \"omp 9.9.9\"\n"), 0o755); err != nil {
		t.Fatal(err)
	}
	info := (&Provider{Binary: bin, PathEnv: dir + string(os.PathListSeparator) + os.Getenv("PATH")}).Discover(context.Background())
	if !info.Available || !strings.Contains(info.Version, "9.9.9") {
		t.Fatalf("want available with its version, got problem=%v detail=%q version=%q", info.Problem, info.Detail, info.Version)
	}
}
