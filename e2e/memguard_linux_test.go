package e2e

import (
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strings"
	"syscall"
	"testing"
	"time"

	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
)

// TestAgentMemoryGuard (工单 #249, docs/aided.md "Memory guard"): aided in a
// delegated cgroup v2 group, as its systemd unit has it, with each agent
// limited to 128 MB. One session's agent runs a tool that takes 1 GB: the
// guard stops that agent alone, its turn ends with memory_limit and the
// log says so; another session's agent, mid-turn meanwhile, finishes its
// turn; aided goes on, and the stopped session takes its next message in a
// new process.
//
// It needs a group the test can hand aided: cgroup v2 at /sys/fs/cgroup with
// the memory controller, and sudo without a password to make the group
// (GitHub's Linux runners); elsewhere it is skipped.
func TestAgentMemoryGuard(t *testing.T) {
	if testing.Short() {
		t.Skip("e2e")
	}
	cg := delegatedCgroup(t)
	fake := filepath.Join(binaries(t), "fakeacp")
	w := newOwnerMac(t, []string{"AIDE_GEMINI_BIN=" + fake, "FAKE_ACP_STATE=" + filepath.Join(t.TempDir(), "fakeacp"), "AIDE_AGENT_MEMORY_MAX_MB=128"},
		&localv1.GrantSpec{Agents: []string{"gemini"}})
	// aided again, now in the group: moved there before it runs, as systemd
	// starts a service in its own.
	wrapper := filepath.Join(t.TempDir(), "aided-in-group")
	script := fmt.Sprintf("#!/bin/sh\necho $$ | sudo -n tee %s/cgroup.procs >/dev/null || exit 97\nexec %q \"$@\"\n", cg, filepath.Join(w.bin, "aided"))
	if err := os.WriteFile(wrapper, []byte(script), 0o755); err != nil {
		t.Fatal(err)
	}
	w.aided = wrapper
	w.restartOwner(false)
	eventually(t, 10*time.Second, "the guard on in the log", func() bool {
		return strings.Contains(w.owner.output(), "agent memory guard on") && strings.Contains(w.owner.output(), "max_mb=128")
	})

	calm, r := w.startSession(time.Minute, "--agent", "gemini", "--prompt", "sleep 15s\nsay still here")
	if calm.SessionID == "" {
		t.Fatalf("start: %+v", r)
	}
	hog, r := w.startSession(3*time.Minute, "--agent", "gemini", "--wait", "--prompt", "shell head -c 1G /dev/zero | tail")
	if hog.SessionID == "" || r.code != 5 {
		t.Fatalf("the runaway: exit %d\n%s%s", r.code, r.stdout, r.stderr)
	}
	if f := w.get(hog.SessionID).LastFailure; f == nil || f.Kind != "memory_limit" || !strings.Contains(f.Message, "memory guard stopped the agent") || f.Hint == "" {
		t.Fatalf("its failure: %+v", f)
	}
	eventually(t, 10*time.Second, "the stop in the log", func() bool {
		return strings.Contains(w.owner.output(), "agent memory guard stopped an agent")
	})

	if r := w.cli(time.Minute, "session", "wait", calm.SessionID, "-o", "json"); r.code != 0 || !strings.Contains(firstSession(r.stdout).Result, "still here") {
		t.Fatalf("the other session: exit %d\n%s%s", r.code, r.stdout, r.stderr)
	}
	if s, r := w.send(time.Minute, hog.SessionID, "say back"); r.code != 0 || !strings.Contains(s.Result, "back") {
		t.Fatalf("the stopped session's next message: exit %d\n%s%s", r.code, r.stdout, r.stderr)
	}
}

// delegatedCgroup makes a cgroup v2 group of this user's, marked delegated
// as systemd marks a unit's with Delegate=, the memory controller in it.
func delegatedCgroup(t *testing.T) string {
	t.Helper()
	b, err := os.ReadFile("/sys/fs/cgroup/cgroup.controllers")
	if err != nil || !slices.Contains(strings.Fields(string(b)), "memory") {
		t.Skip("no cgroup v2 with the memory controller at /sys/fs/cgroup")
	}
	if exec.Command("sudo", "-n", "true").Run() != nil {
		t.Skip("no sudo without a password, to make a cgroup")
	}
	dir := fmt.Sprintf("/sys/fs/cgroup/aide-e2e-%d", os.Getpid())
	mk := fmt.Sprintf(`set -e
grep -qw memory /sys/fs/cgroup/cgroup.subtree_control || echo +memory > /sys/fs/cgroup/cgroup.subtree_control
mkdir %[1]s
chown %[2]d:%[3]d %[1]s %[1]s/cgroup.procs %[1]s/cgroup.subtree_control %[1]s/cgroup.threads`, dir, os.Getuid(), os.Getgid())
	if out, err := exec.Command("sudo", "-n", "sh", "-c", mk).CombinedOutput(); err != nil {
		t.Skipf("could not make a cgroup: %v: %s", err, out)
	}
	t.Cleanup(func() {
		exec.Command("sudo", "-n", "sh", "-c", fmt.Sprintf(`for d in $(find %[1]s -depth -type d); do echo 1 > "$d/cgroup.kill" 2>/dev/null || true; done
sleep 1
find %[1]s -depth -type d -exec rmdir {} \;`, dir)).Run()
	})
	if err := syscall.Setxattr(dir, "user.delegate", []byte("1"), 0); err != nil {
		t.Skipf("could not mark the cgroup delegated: %v", err)
	}
	return dir
}
