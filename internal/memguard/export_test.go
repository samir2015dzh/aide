//go:build linux

package memguard

import (
	"bytes"
	"fmt"
	"log/slog"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"syscall"
	"testing"
	"time"
)

// FakeTree is a cgroup v2 tree of plain files in a temporary directory,
// which the guard uses in place of the system's for the test: aided in Own
// (user.slice/aided.service, two processes), delegated, the memory
// controller there; the machine with total KiB of memory.
type FakeTree struct {
	Root, Own string
	Self      string // what /proc/self/cgroup says
	Delegated map[string]bool
	// Missing are interface files a new group goes without.
	Missing []string
	Log     bytes.Buffer

	mu      sync.Mutex
	removed map[string]string // the groups rmdir removed: what their cgroup.kill held then
}

func NewFakeTree(t *testing.T, totalKB int64) *FakeTree {
	tmp := t.TempDir()
	f := &FakeTree{Root: filepath.Join(tmp, "cgroup"), Delegated: map[string]bool{}, removed: map[string]string{}}
	f.Own = filepath.Join(f.Root, "user.slice", "aided.service")
	r, s, m, mk, rm, d := cgroupRoot, selfCgroup, meminfo, mkdir, rmdir, delegated
	t.Cleanup(func() {
		cgroupRoot, selfCgroup, meminfo, mkdir, rmdir, delegated = r, s, m, mk, rm, d
		on.Store(nil)
	})
	cgroupRoot, selfCgroup, meminfo = f.Root, filepath.Join(tmp, "self-cgroup"), filepath.Join(tmp, "meminfo")
	mkdir, rmdir = f.mkdir, f.rmdir
	delegated = func(dir string) bool { return f.Delegated[dir] }
	f.Write(t, f.Root, "cgroup.controllers", "cpuset cpu io memory pids")
	if err := f.mkdir(filepath.Dir(f.Own)); err != nil {
		t.Fatal(err)
	}
	if err := f.mkdir(f.Own); err != nil {
		t.Fatal(err)
	}
	f.Write(t, f.Own, "cgroup.controllers", "cpu memory pids")
	f.Write(t, f.Own, "cgroup.procs", "4242\n4243\n")
	f.Delegated[f.Own] = true
	f.Self = "1:name=systemd:/user.slice/aided.service\n0::/user.slice/aided.service\n"
	f.Write(t, tmp, "meminfo", fmt.Sprintf("MemTotal:       %d kB\nMemFree:        1024 kB\n", totalKB))
	return f
}

// Setup is the guard's Setup on the tree as it is now, its log in f.Log.
func (f *FakeTree) Setup(t *testing.T) {
	if err := os.WriteFile(selfCgroup, []byte(f.Self), 0o644); err != nil {
		t.Fatal(err)
	}
	Setup(slog.New(slog.NewTextHandler(&f.Log, nil)))
}

// mkdir makes a group with its interface files, as the kernel does.
func (f *FakeTree) mkdir(dir string) error {
	if err := os.Mkdir(dir, 0o755); err != nil {
		return err
	}
	for _, name := range []string{"cgroup.procs", "cgroup.kill", "cgroup.controllers", "cgroup.subtree_control",
		"memory.max", "memory.high", "memory.swap.max", "memory.oom.group", "memory.events"} {
		if !strings.Contains(strings.Join(f.Missing, " "), name) {
			if err := os.WriteFile(filepath.Join(dir, name), nil, 0o644); err != nil {
				return err
			}
		}
	}
	return nil
}

// rmdir removes a group without processes, as the kernel does.
func (f *FakeTree) rmdir(dir string) error {
	if b, err := os.ReadFile(filepath.Join(dir, "cgroup.procs")); err == nil && len(bytes.TrimSpace(b)) > 0 {
		return &os.PathError{Op: "rmdir", Path: dir, Err: syscall.EBUSY}
	}
	if _, err := os.Stat(dir); err != nil {
		return err
	}
	kill, _ := os.ReadFile(filepath.Join(dir, "cgroup.kill"))
	if err := os.RemoveAll(dir); err != nil {
		return err
	}
	f.mu.Lock()
	f.removed[dir] = string(kill)
	f.mu.Unlock()
	return nil
}

// Removed waits for rmdir to remove the group dir (End does it in the
// background) and is what its cgroup.kill held then.
func (f *FakeTree) Removed(t *testing.T, dir string) string {
	t.Helper()
	for i := 0; ; i++ {
		f.mu.Lock()
		kill, ok := f.removed[dir]
		f.mu.Unlock()
		if ok {
			return kill
		}
		if i == 250 {
			t.Fatalf("%s is still there", dir)
		}
		time.Sleep(20 * time.Millisecond)
	}
}

func (f *FakeTree) Write(t *testing.T, dir, name, text string) {
	t.Helper()
	if err := os.MkdirAll(dir, 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(dir, name), []byte(text), 0o644); err != nil {
		t.Fatal(err)
	}
}

func Read(t *testing.T, dir, name string) string {
	t.Helper()
	b, err := os.ReadFile(filepath.Join(dir, name))
	if err != nil {
		t.Fatal(err)
	}
	return string(b)
}

// Dir is g's group.
func (g *Group) Dir() string { return g.dir }
