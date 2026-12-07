package memguard

import (
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"testing"
	"time"
)

const gib = 1 << 30

func gone(t *testing.T, dir string) {
	t.Helper()
	for i := 0; ; i++ {
		if _, err := os.Stat(dir); os.IsNotExist(err) {
			return
		}
		if i == 100 {
			t.Fatalf("%s is still there", dir)
		}
		time.Sleep(20 * time.Millisecond)
	}
}

// Set up in aided's delegated cgroup, the guard moves aided's processes to
// a group of their own, hands the memory controller to the agents' groups,
// removes the empty groups an earlier aided left, and says so once in the
// log; each agent's group has half the machine's memory (as much swap
// again), memory.high at 90% of that, and is stopped whole.
func TestGuardOn(t *testing.T) {
	f := NewFakeTree(t, 8*gib>>10)
	f.Write(t, filepath.Join(f.Own, "agent-1-1"), "cgroup.procs", "")
	f.Write(t, filepath.Join(f.Own, "agent-1-2"), "cgroup.procs", "77\n")
	f.Setup(t)
	if l := f.Log.String(); !strings.Contains(l, "agent memory guard on") || !strings.Contains(l, "max_mb=4096 high_mb=3686 swap_max_mb=4096") {
		t.Fatalf("log: %s", l)
	}
	if got := Read(t, filepath.Join(f.Own, "aided"), "cgroup.procs"); got != "4243" { // the last one written (a plain file)
		t.Fatalf("aided's processes moved: %q", got)
	}
	if got := Read(t, f.Own, "cgroup.subtree_control"); got != "+memory" {
		t.Fatalf("subtree_control: %q", got)
	}
	if _, err := os.Stat(filepath.Join(f.Own, "agent-1-1")); !os.IsNotExist(err) {
		t.Fatal("an empty group left before is still there")
	}
	if _, err := os.Stat(filepath.Join(f.Own, "agent-1-2")); err != nil {
		t.Fatal("a group left with a process in it was removed")
	}

	g := New()
	if g == nil || filepath.Dir(g.Dir()) != f.Own || filepath.Base(g.Dir()) != "agent-"+strconv.Itoa(os.Getpid())+"-1" {
		t.Fatalf("group: %+v", g)
	}
	for name, want := range map[string]string{"memory.max": "4294967296", "memory.high": "3865470561", "memory.swap.max": "4294967296", "memory.oom.group": "1"} {
		if got := Read(t, g.Dir(), name); got != want {
			t.Errorf("%s = %q, want %q", name, got, want)
		}
	}
	if err := g.Add(1234); err != nil || Read(t, g.Dir(), "cgroup.procs") != "1234" {
		t.Fatalf("add: %v", err)
	}
	f.Write(t, g.Dir(), "cgroup.procs", "") // it exited
	f.Write(t, g.Dir(), "memory.events", "low 0\nhigh 4\nmax 2\noom 0\noom_kill 0\n")
	if err := g.End(); err != nil {
		t.Fatalf("an agent within its limit: %v", err)
	}
	if Read(t, g.Dir(), "cgroup.kill") != "1" {
		t.Fatal("what was left in the group not killed")
	}
	gone(t, g.Dir())
	if g2 := New(); g2 == nil || filepath.Base(g2.Dir()) != "agent-"+strconv.Itoa(os.Getpid())+"-2" {
		t.Fatalf("the next group: %+v", g2)
	}
}

// An agent the kernel stopped at its group's limit ends with the guard's
// error, the limit in it, and the log says so.
func TestGuardStops(t *testing.T) {
	f := NewFakeTree(t, 8*gib>>10)
	f.Setup(t)
	g := New()
	g.Add(1234)
	f.Write(t, g.Dir(), "memory.events", "low 0\nhigh 9\nmax 31\noom 1\noom_kill 1\noom_group_kill 1\n")
	f.Write(t, g.Dir(), "cgroup.procs", "")
	err := g.End()
	if err == nil || !strings.HasPrefix(err.Error(), Stopped+":") || !strings.Contains(err.Error(), "4096 MB") {
		t.Fatalf("error: %v", err)
	}
	if !strings.Contains(f.Log.String(), "agent memory guard stopped an agent") {
		t.Fatalf("log: %s", f.Log.String())
	}
	gone(t, g.Dir())
}

// The limit is half of what aided may have: the machine's memory, or a
// lower limit of a group above it; AIDE_AGENT_MEMORY_MAX_MB sets it.
func TestGuardLimits(t *testing.T) {
	f := NewFakeTree(t, 16*gib>>10)
	f.Write(t, filepath.Dir(f.Own), "memory.max", "2147483648\n")
	f.Write(t, f.Own, "memory.max", "max\n")
	f.Setup(t)
	if g := New(); g == nil || Read(t, g.Dir(), "memory.max") != "1073741824" {
		t.Fatalf("under a limited slice: %s", f.Log.String())
	}

	f = NewFakeTree(t, 16*gib>>10)
	t.Setenv("AIDE_AGENT_MEMORY_MAX_MB", "512")
	f.Setup(t)
	if g := New(); g == nil || Read(t, g.Dir(), "memory.max") != "536870912" || Read(t, g.Dir(), "memory.high") != "483183819" {
		t.Fatalf("set: %s", f.Log.String())
	}
}

// Where the guard cannot be, aided says why once and starts agents as
// before: no group, and a nil group does nothing.
func TestGuardOff(t *testing.T) {
	for _, c := range []struct {
		name, why string
		tree      func(t *testing.T, f *FakeTree)
	}{
		{"turned off", "AIDE_AGENT_MEMORY_MAX_MB=0", func(t *testing.T, f *FakeTree) { t.Setenv("AIDE_AGENT_MEMORY_MAX_MB", "0") }},
		{"no cgroup v2", "no cgroup v2", func(t *testing.T, f *FakeTree) { os.Remove(filepath.Join(f.Root, "cgroup.controllers")) }},
		{"cgroup v1 only", "in no cgroup v2 group", func(t *testing.T, f *FakeTree) { f.Self = "4:memory:/user.slice\n1:name=systemd:/user.slice\n" }},
		{"not delegated", "Delegate=memory", func(t *testing.T, f *FakeTree) { delete(f.Delegated, f.Own) }},
		{"no memory controller", "memory controller is not delegated", func(t *testing.T, f *FakeTree) { f.Write(t, f.Own, "cgroup.controllers", "cpu pids") }},
		{"controller refused", "handing the memory controller", func(t *testing.T, f *FakeTree) { os.Remove(filepath.Join(f.Own, "cgroup.subtree_control")) }},
	} {
		t.Run(c.name, func(t *testing.T) {
			f := NewFakeTree(t, 8*gib>>10)
			c.tree(t, f)
			f.Setup(t)
			if l := f.Log.String(); !strings.Contains(l, "agent memory guard off") || !strings.Contains(l, c.why) || strings.Count(l, "\n") != 1 {
				t.Fatalf("log: %s", l)
			}
			g := New()
			if g != nil {
				t.Fatalf("a group: %+v", g)
			}
			if g.Add(1234) != nil || g.End() != nil {
				t.Fatal("a nil group did something")
			}
		})
	}
}

// aided started again in the group an earlier one made for itself (not by
// systemd, which starts a service in a fresh group) uses the delegated
// group above it.
func TestGuardStartedInItsGroup(t *testing.T) {
	f := NewFakeTree(t, 8*gib>>10)
	f.Self = "0::/user.slice/aided.service/aided\n"
	f.Write(t, filepath.Join(f.Own, "aided"), "cgroup.procs", "")
	f.Setup(t)
	if g := New(); g == nil || filepath.Dir(g.Dir()) != f.Own {
		t.Fatalf("group %+v; log: %s", g, f.Log.String())
	}
}

// Without swap accounting (no memory.swap.max), groups are made all the
// same; a group that cannot be made is said once, and the agent starts
// without one.
func TestGuardGroupFiles(t *testing.T) {
	f := NewFakeTree(t, 8*gib>>10)
	f.Setup(t)
	f.Missing = []string{"memory.swap.max"}
	if g := New(); g == nil {
		t.Fatalf("without swap accounting: %s", f.Log.String())
	}
	f.Missing = []string{"memory.oom.group"}
	for i := 0; i < 2; i++ {
		if g := New(); g != nil {
			t.Fatalf("a group without memory.oom.group: %+v", g)
		}
	}
	if n := strings.Count(f.Log.String(), "an agent starts without its group"); n != 1 {
		t.Fatalf("said %d times: %s", n, f.Log.String())
	}
	ents, _ := filepath.Glob(filepath.Join(f.Own, "agent-*"))
	if len(ents) != 1 {
		t.Fatalf("groups left: %v", ents)
	}
}
