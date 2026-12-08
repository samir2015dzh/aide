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
	if !info.Available || !info.Capabilities.Restart {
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
