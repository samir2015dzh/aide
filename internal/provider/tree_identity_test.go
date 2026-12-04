//go:build linux || darwin

package provider

import (
	"os/exec"
	"syscall"
	"testing"
	"time"
)

// KillTree at recovery kills only the agent it was told of: a process that
// has the stored number since, started at another time (or whose start
// was never stored), and its group live on (工单 #239 S-01).
func TestS01KillTreeChecksIdentity(t *testing.T) {
	c := exec.Command("/bin/sleep", "60")
	c.SysProcAttr = &syscall.SysProcAttr{Setpgid: true} // a group leader, as a terminal's shell is
	if err := c.Start(); err != nil {
		t.Fatal(err)
	}
	defer c.Process.Kill()
	exited := make(chan struct{})
	go func() { c.Wait(); close(exited) }()
	pid := c.Process.Pid
	start := ProcStart(pid)
	if start == 0 {
		t.Fatal("no start time for a running process")
	}
	for _, stale := range []int64{0, start - 1, start + 1} {
		KillTree(pid, stale)
		select {
		case <-exited:
			t.Fatalf("KillTree with start %d (the process's is %d) killed it", stale, start)
		case <-time.After(200 * time.Millisecond):
		}
	}
	KillTree(pid, start)
	select {
	case <-exited:
	case <-time.After(10 * time.Second):
		t.Fatal("KillTree with the process's own start left it running")
	}
}
