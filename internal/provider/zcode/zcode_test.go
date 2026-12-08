package zcode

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

func writeFakeZCode(t *testing.T) string {
	t.Helper()
	if runtime.GOOS == "windows" {
		t.Skip("shell fake binary")
	}
	dir := t.TempDir()
	bin := filepath.Join(dir, "zcode")
	script := `#!/bin/sh
if [ "$1" = "--version" ]; then
  echo "zcode 0.4.0"
  exit 0
fi
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*)
      echo '{"jsonrpc":"2.0","id":1,"result":{"capabilities":{}}}'
      ;;
    *'"method":"thread/start"'*)
      echo '{"jsonrpc":"2.0","id":2,"result":{"thread":{"id":"zth_99"}}}'
      ;;
    *'"method":"turn/start"'*)
      echo '{"jsonrpc":"2.0","id":3,"result":{"turn":{"id":"zt_1"}}}'
      echo '{"jsonrpc":"2.0","method":"item/agentMessage/delta","params":{"delta":"hello from zcode"}}'
      echo '{"jsonrpc":"2.0","method":"turn/completed","params":{"turn":{"id":"zt_1","status":"completed"}}}'
      ;;
  esac
done
`
	if err := os.WriteFile(bin, []byte(script), 0o755); err != nil {
		t.Fatal(err)
	}
	return bin
}

func TestZCodeDiscoverStartStandbyAndTurn(t *testing.T) {
	bin := writeFakeZCode(t)
	p := &Provider{Binary: bin}
	info := p.Discover(context.Background())
	if !info.Available || !info.Capabilities.Restart {
		t.Fatalf("expected zcode available with Restart: %+v", info)
	}
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	defer cancel()
	sess, err := p.Start(ctx, provider.StartSpec{WorkDir: t.TempDir(), Prompt: "hello"})
	if err != nil {
		t.Fatalf("Start failed: %v", err)
	}
	defer sess.Close()
	var text strings.Builder
	var done bool
	var ref string
	for ev := range sess.Events() {
		if ev.Ref != "" {
			ref = ev.Ref
		}
		text.WriteString(ev.Text)
		if ev.Kind == provider.EventTurnCompleted {
			done = true
			break
		}
	}
	if !done || ref != "zth_99" || !strings.Contains(text.String(), "hello from zcode") {
		t.Fatalf("unexpected zcode turn: ref=%q text=%q done=%v", ref, text.String(), done)
	}
}
