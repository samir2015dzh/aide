//go:build unix

package shellenv

import (
	"os"
	"path/filepath"
	"slices"
	"strconv"
	"strings"
	"syscall"
	"testing"
	"time"
)

// A daemon's child gets what the login shell exports and the daemon's
// environment lacks, the daemon's own winning, a value with a newline
// whole, and the shell's own variables not at all.
func TestEnvironLoginShell(t *testing.T) {
	home := t.TempDir()
	profile := "export AIDE_T_LOGIN=from-profile\nexport AIDE_T_BOTH=from-profile\nexport AIDE_T_LINES='a\nb'\necho noise\n"
	if err := os.WriteFile(filepath.Join(home, ".profile"), []byte(profile), 0o644); err != nil {
		t.Fatal(err)
	}
	t.Setenv("HOME", home)
	t.Setenv("SHELL", "/bin/sh")
	t.Setenv("ENV", "")
	t.Setenv("AIDE_T_BOTH", "from-daemon")
	reset := func() {
		mu.Lock()
		path, login, problem = "", nil, ""
		mu.Unlock()
	}
	reset()
	t.Cleanup(reset)

	env := Environ()
	for _, want := range []string{"AIDE_T_LOGIN=from-profile", "AIDE_T_BOTH=from-daemon", "AIDE_T_LINES=a\nb"} {
		if !slices.Contains(env, want) {
			t.Errorf("no %q in %q", want, env)
		}
	}
	paths := 0
	for _, kv := range env {
		name, _, _ := strings.Cut(kv, "=")
		if slices.Contains([]string{"PWD", "SHLVL", "_"}, name) && os.Getenv(name) == "" {
			t.Errorf("the shell's own %q", kv)
		}
		if name == "PATH" {
			paths++
		}
	}
	if paths != 1 {
		t.Errorf("%d PATH variables", paths)
	}
}

// A login shell is bounded by timeout even when what its rc file started
// keeps its output open, and LastProblem does not wait for it meanwhile
// (工单 #239 I-02).
func TestI02LoginShellBounded(t *testing.T) {
	reset := func() {
		mu.Lock()
		path, login, problem = "", nil, ""
		mu.Unlock()
	}
	t.Cleanup(reset)
	defer func(d time.Duration) { timeout = d }(timeout)
	timeout = 2 * time.Second
	for _, c := range []struct {
		name, profile string
		problem       bool
	}{
		// A helper left running holds the shell's stdout: the shell's
		// output is whole once the shell exits.
		{"background", "export AIDE_T_I02=yes\nsleep 30 &\necho $! >\"$HOME/pid\"\n", false},
		// The shell itself hangs on a child that holds its stdout.
		{"hang", "echo $$ >\"$HOME/pid\"\nsleep 30\n", true},
	} {
		t.Run(c.name, func(t *testing.T) {
			home := t.TempDir()
			if err := os.WriteFile(filepath.Join(home, ".profile"), []byte(c.profile), 0o644); err != nil {
				t.Fatal(err)
			}
			t.Cleanup(func() {
				if b, err := os.ReadFile(filepath.Join(home, "pid")); err == nil {
					if pid, err := strconv.Atoi(strings.TrimSpace(string(b))); err == nil && pid > 1 {
						syscall.Kill(pid, syscall.SIGKILL)
						syscall.Kill(-pid, syscall.SIGKILL)
					}
				}
			})
			t.Setenv("HOME", home)
			t.Setenv("SHELL", "/bin/sh")
			t.Setenv("ENV", "")
			reset()
			done := make(chan []string)
			start := time.Now()
			go func() { done <- Environ() }()
			time.Sleep(200 * time.Millisecond)
			asked := time.Now()
			LastProblem()
			if d := time.Since(asked); d > time.Second {
				t.Errorf("LastProblem waited %v for the login shell", d)
			}
			select {
			case env := <-done:
				if d := time.Since(start); d > timeout+5*time.Second {
					t.Errorf("Environ took %v", d)
				}
				if why := LastProblem(); (why != "") != c.problem {
					t.Errorf("problem %q", why)
				}
				if !c.problem && !slices.Contains(env, "AIDE_T_I02=yes") {
					t.Errorf("no AIDE_T_I02 in %q", env)
				}
			case <-time.After(20 * time.Second):
				t.Fatal("Environ still waiting after 20 s")
			}
		})
	}
}
