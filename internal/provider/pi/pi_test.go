package pi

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

func writeFakePi(t *testing.T) string {
	t.Helper()
	if runtime.GOOS == "windows" {
		t.Skip("shell fake binary")
	}
	dir := t.TempDir()
	bin := filepath.Join(dir, "pi")
	script := `#!/bin/sh
if [ "$1" = "--version" ]; then
  echo "pi 0.9.1"
  exit 0
fi
if [ "$1" = "--list-models" ]; then
  echo "anthropic/claude-sonnet-4-5"
  echo "openai/gpt-5.4"
  exit 0
fi
while IFS= read -r line; do
  case "$line" in
    *'"type":"get_state"'*)
      echo '{"type":"response","command":"get_state","success":true,"data":{"sessionId":"pi-sess-42","sessionFile":"/tmp/pi-42.jsonl","model":{"id":"claude-sonnet-4-5","provider":"anthropic"}}}'
      ;;
    *'"type":"prompt"'*)
      echo '{"type":"turn_start"}'
      echo '{"type":"message_update","assistantMessageEvent":{"type":"text_delta","delta":"hello from pi"}}'
      echo '{"type":"tool_execution_start","toolCallId":"tc_1","toolName":"bash","args":{"cmd":"ls"}}'
      echo '{"type":"tool_execution_end","toolCallId":"tc_1","toolName":"bash","result":{"output":"ok"}}'
      echo '{"type":"agent_end"}'
      ;;
    *'"type":"abort"'*)
      echo '{"type":"response","command":"abort","success":true}'
      ;;
  esac
done
`
	if err := os.WriteFile(bin, []byte(script), 0o755); err != nil {
		t.Fatal(err)
	}
	return bin
}

func TestPiDiscoverStartStandbyAndSend(t *testing.T) {
	bin := writeFakePi(t)
	p := &Provider{Binary: bin}

	info := p.Discover(context.Background())
	if !info.Available {
		t.Fatalf("expected pi available, got problem=%v detail=%s", info.Problem, info.Detail)
	}
	if !info.Capabilities.Restart {
		t.Fatal("expected Restart capability enabled for pi")
	}
	if len(info.Models) < 2 {
		t.Fatalf("expected discovered models from --list-models, got %v", info.Models)
	}

	// Standby mode (#258): starts process without running an initial turn.
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	defer cancel()
	sess, err := p.Start(ctx, provider.StartSpec{WorkDir: t.TempDir(), Standby: true})
	if err != nil {
		t.Fatalf("Standby Start failed: %v", err)
	}
	defer sess.Close()
	if sess.Pgid() <= 0 {
		t.Fatalf("expected positive subprocess Pgid, got %d", sess.Pgid())
	}

	// Send a prompt and verify text delta + tool call + TurnCompleted.
	if err := sess.Send(ctx, provider.Input{Text: "hi pi"}); err != nil {
		t.Fatalf("Send failed: %v", err)
	}
	var gotText strings.Builder
	var gotTool, gotDone bool
	for ev := range sess.Events() {
		if ev.Text != "" {
			gotText.WriteString(ev.Text)
		}
		if ev.Kind == provider.EventToolCall && ev.ToolName == "bash" {
			gotTool = true
		}
		if ev.Kind == provider.EventTurnCompleted {
			gotDone = true
			break
		}
	}
	if !gotDone || !gotTool || !strings.Contains(gotText.String(), "hello from pi") {
		t.Fatalf("unexpected events: text=%q tool=%v done=%v", gotText.String(), gotTool, gotDone)
	}
}
