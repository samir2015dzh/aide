package memguard_test

import (
	"context"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"syscall"
	"testing"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/memguard"
	"github.com/samir2015dzh/aide/internal/provider"
)

// An agent's process starts in its group; killed at the group's limit, it
// ends with the guard's error, which a session reports as
// FAILURE_KIND_MEMORY_LIMIT with its hint; one that ends by itself ends as
// it would without the guard.
func TestAgentProcessInItsGroup(t *testing.T) {
	f := memguard.NewFakeTree(t, 8<<20)
	f.Setup(t)
	p, err := provider.StartProc(context.Background(), "sh", []string{"-c", "echo started >&2; sleep 30"}, t.TempDir(), nil)
	if err != nil {
		t.Fatal(err)
	}
	go p.Lines(func([]byte) {})
	groups, _ := filepath.Glob(filepath.Join(f.Own, "agent-*"))
	if len(groups) != 1 {
		t.Fatalf("groups: %v", groups)
	}
	if got := memguard.Read(t, groups[0], "cgroup.procs"); got != strconv.Itoa(p.Pgid()) {
		t.Fatalf("in the group: %q, the agent is %d", got, p.Pgid())
	}
	f.Write(t, groups[0], "memory.events", "oom 1\noom_kill 1\n")
	syscall.Kill(-p.Pgid(), syscall.SIGKILL) // as the kernel stops the group
	<-p.Done()
	err = p.Err()
	if err == nil || !strings.HasPrefix(err.Error(), memguard.Stopped) {
		t.Fatalf("its error: %v", err)
	}
	fl := provider.FailureOf(err, sessionv1.FailureKind_FAILURE_KIND_AGENT_CRASHED).Proto()
	if fl.Kind != sessionv1.FailureKind_FAILURE_KIND_MEMORY_LIMIT || !strings.Contains(fl.Hint, "memory guard stopped it alone") || fl.Retryable {
		t.Fatalf("as a failure: %v", fl)
	}

	f.Write(t, groups[0], "cgroup.procs", "")
	q, err := provider.StartProc(context.Background(), "sh", []string{"-c", "exit 3"}, t.TempDir(), nil)
	if err != nil {
		t.Fatal(err)
	}
	go q.Lines(func([]byte) {})
	<-q.Done()
	if err := q.Err(); err == nil || strings.Contains(err.Error(), memguard.Stopped) || err.Error() != "exit status 3" {
		t.Fatalf("an agent that exited by itself: %v", err)
	}
	second := filepath.Join(f.Own, "agent-"+strconv.Itoa(os.Getpid())+"-2")
	f.Write(t, second, "cgroup.procs", "") // it exited
	f.Removed(t, groups[0])
	f.Removed(t, second)
}
