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
	if !info.Available || !info.Capabilities.Restart || info.Capabilities.SwitchModelInSession {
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

// Found on the PATH it was looked for on, its interpreter is there too: the
// check runs with that PATH, not the service's own bare one (工单 #297 条目 11).
func TestZcodeDiscoverUsesSearchPath(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("shell fake binary")
	}
	dir := t.TempDir()
	runtimeBin := filepath.Join(dir, "fakenode297")
	if err := os.WriteFile(runtimeBin, []byte("#!/bin/sh\nexec /bin/sh \"$@\"\n"), 0o755); err != nil {
		t.Fatal(err)
	}
	bin := filepath.Join(dir, "zcode")
	if err := os.WriteFile(bin, []byte("#!/usr/bin/env fakenode297\necho \"zcode 9.9.9\"\n"), 0o755); err != nil {
		t.Fatal(err)
	}
	info := (&Provider{Binary: bin, PathEnv: dir + string(os.PathListSeparator) + os.Getenv("PATH")}).Discover(context.Background())
	if !info.Available || !strings.Contains(info.Version, "9.9.9") {
		t.Fatalf("want available with its version, got problem=%v detail=%q version=%q", info.Problem, info.Detail, info.Version)
	}
}

// ZCode is started with no approvals asked (as Codex is); a request it
// sends anyway is answered, never left waiting, and a failed turn's error
// object reads as its message (工单 #297 条目 6).
func TestZCodeAnswersServerRequestsAndReadsErrorObject(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("shell fake binary")
	}
	bin := filepath.Join(t.TempDir(), "zcode")
	script := `#!/bin/sh
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*)
      echo '{"jsonrpc":"2.0","id":1,"result":{}}'
      ;;
    *'"thread/start"'*'"approvalPolicy":"never"'*'"sandbox":"danger-full-access"'*)
      echo '{"jsonrpc":"2.0","id":2,"result":{"thread":{"id":"zth_1"}}}'
      ;;
    *'"thread/start"'*)
      echo '{"jsonrpc":"2.0","id":2,"error":{"code":1,"message":"no approval policy"}}'
      ;;
    *'"method":"turn/start"'*)
      echo '{"jsonrpc":"2.0","id":3,"result":{"turn":{"id":"zt_1"}}}'
      echo '{"jsonrpc":"2.0","id":"srv-7","method":"item/commandExecution/requestApproval","params":{"command":"rm -rf x"}}'
      ;;
    *'"id":"srv-7"'*'"decision":"decline"'*)
      echo '{"jsonrpc":"2.0","method":"turn/completed","params":{"turn":{"id":"zt_1","status":"failed","error":{"message":"command was declined"}}}}'
      ;;
  esac
done
`
	if err := os.WriteFile(bin, []byte(script), 0o755); err != nil {
		t.Fatal(err)
	}
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	defer cancel()
	sess, err := (&Provider{Binary: bin}).Start(ctx, provider.StartSpec{WorkDir: t.TempDir(), Prompt: "delete x"})
	if err != nil {
		t.Fatalf("Start failed: %v", err)
	}
	defer sess.Close()
	timeout := time.After(5 * time.Second)
	for {
		select {
		case ev, ok := <-sess.Events():
			if !ok {
				t.Fatal("events ended before the turn did")
			}
			if ev.Kind != provider.EventTurnCompleted {
				continue
			}
			if !ev.IsError || ev.Text != "command was declined" {
				t.Fatalf("want failed turn with its error message, got IsError=%v Text=%q", ev.IsError, ev.Text)
			}
			return
		case <-timeout:
			t.Fatal("turn stuck: the approval request was never answered")
		}
	}
}
