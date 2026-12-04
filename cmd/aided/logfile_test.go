//go:build unix

package main

import (
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
)

// Under the launchd job service.Install writes, stdout and stderr are
// <data>/logs/aided.log already: each log line is in it once, and once it
// is rotated, in the new aided.log, not in the one moved aside, stderr's
// own writes too (工单 #239 I-06).
func TestI06LogFileIsStderr(t *testing.T) {
	if os.Getenv("AIDE_T_I06") != "" {
		openLogFile(os.Getenv("AIDE_T_I06"))
		logger(false).Info("i06 logged")
		fmt.Fprintln(os.Stderr, "i06 stderr")
		os.Exit(0)
	}
	for _, rotate := range []bool{false, true} {
		t.Run(fmt.Sprint("rotate=", rotate), func(t *testing.T) {
			data := t.TempDir()
			path := filepath.Join(data, "logs", "aided.log")
			os.MkdirAll(filepath.Dir(path), 0o700)
			f, err := os.OpenFile(path, os.O_CREATE|os.O_APPEND|os.O_WRONLY, 0o600)
			if err != nil {
				t.Fatal(err)
			}
			if rotate {
				f.Truncate(21 << 20)
			}
			cmd := exec.Command(os.Args[0], "-test.run=^TestI06LogFileIsStderr$")
			cmd.Env = append(os.Environ(), "AIDE_T_I06="+data)
			cmd.Stdout, cmd.Stderr = f, f
			err = cmd.Run()
			f.Close()
			if err != nil {
				t.Fatal(err)
			}
			b, _ := os.ReadFile(path)
			if n := strings.Count(string(b), "i06 logged"); n != 1 || !strings.Contains(string(b), "i06 stderr") {
				t.Errorf("the log line %d times in aided.log, stderr's %v: %q", n, strings.Contains(string(b), "i06 stderr"), strings.Trim(string(b), "\x00"))
			}
			if old, err := os.ReadFile(path + ".1"); rotate && (err != nil || strings.Contains(string(old), "i06")) {
				t.Errorf("aided.log.1 (%v): %q", err, strings.Trim(string(old), "\x00"))
			}
		})
	}
}
