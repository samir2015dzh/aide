//go:build unix

package update

import (
	"context"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"syscall"
	"testing"
	"time"
)

// Asking a downloaded program its version ends within its time limit, as
// the login shell's does (I-02): one that leaves a process holding its
// output after it exits, or hangs with a child that does, does not keep
// the updater waiting on the pipe (工单 #239, section 7.7).
func TestVersionOfBounded239(t *testing.T) {
	for name, script := range map[string]string{
		"background": "echo 0.2.0\nsleep 30 &\necho $! > \"$0.pid\"\n",
		"hang":       "sleep 30 &\necho $! > \"$0.pid\"\nwait\n",
	} {
		t.Run(name, func(t *testing.T) {
			p := filepath.Join(t.TempDir(), "aided")
			if err := os.WriteFile(p, []byte("#!/bin/sh\n"+script), 0o755); err != nil {
				t.Fatal(err)
			}
			t.Cleanup(func() { // the sleep, if it is still there
				if b, err := os.ReadFile(p + ".pid"); err == nil {
					if pid, err := strconv.Atoi(strings.TrimSpace(string(b))); err == nil {
						syscall.Kill(pid, syscall.SIGKILL)
					}
				}
			})
			ctx, cancel := context.WithTimeout(context.Background(), time.Second)
			defer cancel()
			began := time.Now()
			v, err := versionOf(ctx, p)
			if took := time.Since(began); took > 10*time.Second {
				t.Fatalf("took %v (%q, %v)", took, v, err)
			}
			if name == "background" && (err != nil || v != "0.2.0") {
				t.Fatalf("%q, %v", v, err)
			}
			if name == "hang" && err == nil {
				t.Fatalf("a program that never ends said %q", v)
			}
		})
	}
}
