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

// aided.log is moved aside to aided.log.1 once it grows too big while
// aided runs, not only when it starts; under launchd stdout and stderr go
// on in the new file with it (工单 #297 #28).
func TestLogRotatesWhileRunning(t *testing.T) {
	if data := os.Getenv("AIDE_T_ROT"); data != "" {
		maxLogSize = 4 << 10
		openLogFile(data)
		log := logger(false)
		for i := range 200 {
			log.Info("rot line", "i", i, "pad", strings.Repeat("x", 40))
		}
		fmt.Fprintln(os.Stderr, "rot stderr end")
		os.Exit(0)
	}
	for _, launchd := range []bool{false, true} {
		t.Run(fmt.Sprint("launchd=", launchd), func(t *testing.T) {
			data := t.TempDir()
			path := filepath.Join(data, "logs", "aided.log")
			os.MkdirAll(filepath.Dir(path), 0o700)
			cmd := exec.Command(os.Args[0], "-test.run=^TestLogRotatesWhileRunning$")
			cmd.Env = append(os.Environ(), "AIDE_T_ROT="+data)
			if launchd {
				f, err := os.OpenFile(path, os.O_CREATE|os.O_APPEND|os.O_WRONLY, 0o600)
				if err != nil {
					t.Fatal(err)
				}
				defer f.Close()
				cmd.Stdout, cmd.Stderr = f, f
			}
			if err := cmd.Run(); err != nil {
				t.Fatal(err)
			}
			b, _ := os.ReadFile(path)
			old, err := os.ReadFile(path + ".1")
			if err != nil || len(b) > 8<<10 || !strings.Contains(string(b), "i=199") {
				t.Fatalf("aided.log %d bytes, aided.log.1 %d (%v)", len(b), len(old), err)
			}
			if launchd && (!strings.Contains(string(b), "rot stderr end") || strings.Contains(string(old), "rot stderr end")) {
				t.Fatalf("stderr's own write not in the new aided.log: %q", b)
			}
		})
	}
}
