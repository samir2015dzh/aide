//go:build unix

package shellenv

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strings"
	"syscall"
	"time"
)

// waitDelay is how long, once the login shell exited or was killed, its
// output may take to arrive.
const waitDelay = 2 * time.Second

// tempVars name the temp folder in a child's environment.
var tempVars = []string{"TMPDIR"}

func sameName(a, b string) bool { return a == b }

// OnUserPath is Windows' (the registry's user PATH).
func OnUserPath(string, bool) error { return errors.ErrUnsupported }

// Source says where the PATH comes from, for diagnostics.
func Source() string { return shell() + " -lic" }

func shell() string {
	if sh := os.Getenv("SHELL"); sh != "" {
		return sh
	}
	return "/bin/sh"
}

// resolve reads the login shell's PATH and environment: the merged PATH,
// the shell's other variables, why the shell's could not be read, and
// whether that was for want of processes.
func resolve() (string, []string, string, bool) {
	cur := os.Getenv("PATH")
	sh := shell()
	ctx, cancel := context.WithTimeout(context.Background(), timeout)
	defer cancel()
	cmd := exec.CommandContext(ctx, sh, "-lic", `printf '__AIDE_PATH__%s__AIDE_ENV__' "$PATH"; env -0; printf '__AIDE_END__'`)
	// The shell leads a session of its own, without a terminal: an
	// interactive shell in the background of aided's terminal (nohup
	// aided run &) would stop aided's whole group with SIGTTIN. On the
	// timeout the session's group is killed, and Output stops waiting
	// for whatever the rc files left holding the pipes waitDelay after
	// the shell is gone (工单 #239 I-01, I-02).
	cmd.SysProcAttr = &syscall.SysProcAttr{Setsid: true}
	cmd.Cancel = func() error { return syscall.Kill(-cmd.Process.Pid, syscall.SIGKILL) }
	cmd.WaitDelay = waitDelay
	var stderr bytes.Buffer
	cmd.Stderr = &stderr
	out, err := cmd.Output()
	if errors.Is(err, exec.ErrWaitDelay) {
		err = nil // the shell exited; a helper it started holds the pipes
	}
	var parts, env []string
	problem, short := "", false
	if _, p, ok := strings.Cut(string(out), "__AIDE_PATH__"); err == nil && ok {
		p, vars, _ := strings.Cut(p, "__AIDE_ENV__")
		parts = append(parts, filepath.SplitList(strings.TrimSpace(p))...)
		vars, _, _ = strings.Cut(vars, "__AIDE_END__")
		for _, kv := range strings.Split(vars, "\x00") {
			// The shell's own, not the terminal's.
			if name, _, ok := strings.Cut(kv, "="); ok && name != "" && !slices.Contains([]string{"PATH", "PWD", "OLDPWD", "SHLVL", "_"}, name) {
				env = append(env, kv)
			}
		}
	} else {
		problem = describe(ctx, sh, err, stderr.String())
		short = errors.Is(err, syscall.EAGAIN) || strings.Contains(stderr.String(), "fork failed")
	}
	parts = append(parts, filepath.SplitList(cur)...)
	home, _ := os.UserHomeDir()
	parts = append(parts, filepath.Join(home, ".local/bin"), "/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin", "/usr/sbin", "/sbin")
	seen := map[string]bool{}
	var out2 []string
	for _, p := range parts {
		if p != "" && !seen[p] {
			seen[p] = true
			out2 = append(out2, p)
		}
	}
	return strings.Join(out2, string(filepath.ListSeparator)), env, problem, short
}

func describe(ctx context.Context, sh string, err error, stderr string) string {
	shell := filepath.Base(sh) + " -lic"
	switch {
	case errors.Is(ctx.Err(), context.DeadlineExceeded):
		return fmt.Sprintf("%s did not finish within %d s", shell, int(timeout.Seconds()))
	case err == nil:
		return shell + " printed no PATH"
	}
	for _, l := range strings.Split(stderr, "\n") {
		if l = strings.TrimSpace(l); l != "" {
			return fmt.Sprintf("%s failed: %s", shell, l)
		}
	}
	return fmt.Sprintf("%s failed: %v", shell, err)
}

// refreshAfter: the login shell's PATH, once read, is kept (reading it
// starts a shell).
const refreshAfter = 0
