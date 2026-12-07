package memguard

import (
	"bufio"
	"bytes"
	"errors"
	"fmt"
	"io/fs"
	"log/slog"
	"os"
	"path/filepath"
	"slices"
	"strconv"
	"strings"
	"sync/atomic"
	"syscall"
	"time"

	"github.com/samir2015dzh/aide/internal/brandenv"
)

// Where the system's are (tests point them at a directory of their own).
var (
	cgroupRoot = "/sys/fs/cgroup"
	selfCgroup = "/proc/self/cgroup"
	meminfo    = "/proc/meminfo"
	mkdir      = func(dir string) error { return os.Mkdir(dir, 0o755) }
	rmdir      = os.Remove
	// delegated says whether a cgroup was handed to its processes to
	// manage: systemd (≥ 251) marks one so for a unit with Delegate=.
	// Without it, systemd may undo what aided writes there.
	delegated = func(dir string) bool {
		for _, name := range []string{"user.delegate", "trusted.delegate"} {
			b := make([]byte, 8)
			if n, err := syscall.Getxattr(dir, name, b); err == nil && string(b[:n]) == "1" {
				return true
			}
		}
		return false
	}
)

// leaf is aided's own processes' group: a cgroup v2 group that hands a
// controller to its children holds no processes itself.
const leaf = "aided"

type guard struct {
	base      string // aided's delegated cgroup: the agents' groups are made in it
	max, high int64  // each agent's memory.max (and memory.swap.max), memory.high
	log       *slog.Logger
	seq       atomic.Uint64
	warned    atomic.Bool
}

var on atomic.Pointer[guard]

// Setup turns the guard on for the agents started from now on, when
// aided's cgroup lets it; it says in the log, once, whether it is on and
// with which limits, or why not.
func Setup(log *slog.Logger) {
	g, err := setup()
	if err != nil {
		log.Info("agent memory guard off", "why", err.Error())
		return
	}
	g.log = log
	on.Store(g)
	log.Info("agent memory guard on", "max_mb", g.max>>20, "high_mb", g.high>>20, "swap_max_mb", g.max>>20)
}

func setup() (*guard, error) {
	set := brandenv.Get("AGENT_MEMORY_MAX_MB")
	if set == "0" {
		return nil, errors.New("turned off (AIDE_AGENT_MEMORY_MAX_MB=0)")
	}
	if _, err := os.Stat(filepath.Join(cgroupRoot, "cgroup.controllers")); err != nil {
		return nil, errors.New("no cgroup v2 at " + cgroupRoot)
	}
	rel, err := ownCgroup()
	if err != nil {
		return nil, err
	}
	dir := filepath.Join(cgroupRoot, rel)
	if filepath.Base(dir) == leaf && delegated(filepath.Dir(dir)) {
		dir = filepath.Dir(dir) // an earlier aided in this group set it up
	}
	if !delegated(dir) {
		return nil, errors.New("aided's cgroup is not delegated to it (it needs to run as the systemd service, whose unit has Delegate=memory, on systemd 251 or later)")
	}
	b, err := os.ReadFile(filepath.Join(dir, "cgroup.controllers"))
	if err != nil {
		return nil, err
	}
	if !slices.Contains(strings.Fields(string(b)), "memory") {
		return nil, errors.New("the memory controller is not delegated to aided's cgroup")
	}
	own := filepath.Join(dir, leaf)
	if err := mkdir(own); err != nil && !errors.Is(err, fs.ErrExist) {
		return nil, err
	}
	// aided's processes to their group, then the controller to the
	// children; a process started in between makes that busy: again.
	for try := 0; ; try++ {
		if err := moveAll(dir, own); err != nil {
			return nil, err
		}
		err := write(dir, "cgroup.subtree_control", "+memory")
		if err == nil {
			break
		}
		if !errors.Is(err, syscall.EBUSY) || try == 2 {
			return nil, fmt.Errorf("handing the memory controller to agents: %w", err)
		}
	}
	max := available(dir) / 2
	if n, err := strconv.ParseInt(set, 10, 64); err == nil && n > 0 {
		max = n << 20
	}
	if max <= 0 {
		return nil, errors.New("this machine's memory is unknown")
	}
	// Groups an earlier aided left: their agents are gone (a group with a
	// process in it stays).
	if ents, err := os.ReadDir(dir); err == nil {
		for _, e := range ents {
			if e.IsDir() && strings.HasPrefix(e.Name(), "agent-") {
				rmdir(filepath.Join(dir, e.Name()))
			}
		}
	}
	return &guard{base: dir, max: max, high: max / 10 * 9}, nil
}

// ownCgroup is this process's cgroup v2 group, from the root.
func ownCgroup() (string, error) {
	b, err := os.ReadFile(selfCgroup)
	if err != nil {
		return "", err
	}
	for _, l := range strings.Split(string(b), "\n") {
		if p, ok := strings.CutPrefix(l, "0::"); ok {
			return p, nil
		}
	}
	return "", errors.New("this process is in no cgroup v2 group")
}

// moveAll moves every process of the group from into to.
func moveAll(from, to string) error {
	b, err := os.ReadFile(filepath.Join(from, "cgroup.procs"))
	if err != nil {
		return err
	}
	for _, pid := range strings.Fields(string(b)) {
		if err := write(to, "cgroup.procs", pid); err != nil && !errors.Is(err, syscall.ESRCH) {
			return fmt.Errorf("moving aided's processes to a group of their own: %w", err)
		}
	}
	return nil
}

// available is the memory aided may use: the machine's, or less where a
// group above it is limited.
func available(dir string) int64 {
	total := memTotal()
	for ; strings.HasPrefix(dir, cgroupRoot+"/"); dir = filepath.Dir(dir) {
		b, err := os.ReadFile(filepath.Join(dir, "memory.max"))
		if err != nil {
			continue
		}
		if n, err := strconv.ParseInt(strings.TrimSpace(string(b)), 10, 64); err == nil && (total == 0 || n < total) {
			total = n // "max" is no limit
		}
	}
	return total
}

func memTotal() int64 {
	f, err := os.Open(meminfo)
	if err != nil {
		return 0
	}
	defer f.Close()
	sc := bufio.NewScanner(f)
	for sc.Scan() {
		if v, ok := strings.CutPrefix(sc.Text(), "MemTotal:"); ok {
			kb, _ := strconv.ParseInt(strings.TrimSpace(strings.TrimSuffix(strings.TrimSpace(v), "kB")), 10, 64)
			return kb << 10
		}
	}
	return 0
}

// write writes a group's interface file (it must be there: the kernel
// makes them).
func write(dir, name, value string) error {
	f, err := os.OpenFile(filepath.Join(dir, name), os.O_WRONLY, 0)
	if err != nil {
		return err
	}
	_, err = f.WriteString(value)
	if cerr := f.Close(); err == nil {
		err = cerr
	}
	return err
}

// New makes the group of an agent about to start; nil without a guard.
// A group that cannot be made is said in the log once, and the agent
// starts without one.
func New() *Group {
	g := on.Load()
	if g == nil {
		return nil
	}
	dir := filepath.Join(g.base, fmt.Sprintf("agent-%d-%d", os.Getpid(), g.seq.Add(1)))
	if err := mkdir(dir); err != nil {
		g.warn(err)
		return nil
	}
	max, high := strconv.FormatInt(g.max, 10), strconv.FormatInt(g.high, 10)
	for _, kv := range [][2]string{{"memory.max", max}, {"memory.high", high}, {"memory.swap.max", max}, {"memory.oom.group", "1"}} {
		// memory.swap.max is missing without swap accounting.
		if err := write(dir, kv[0], kv[1]); err != nil && !(kv[0] == "memory.swap.max" && errors.Is(err, fs.ErrNotExist)) {
			rmdir(dir)
			g.warn(err)
			return nil
		}
	}
	return &Group{dir: dir, max: g.max}
}

func (g *guard) warn(err error) {
	if !g.warned.Swap(true) {
		g.log.Warn("agent memory guard: an agent starts without its group", "err", err)
	}
}

// Add puts the agent's process, just started, in its group; the programs
// it starts are in it too.
func (g *Group) Add(pid int) error {
	if g == nil {
		return nil
	}
	err := write(g.dir, "cgroup.procs", strconv.Itoa(pid))
	if gd := on.Load(); err != nil && gd != nil {
		gd.warn(err)
	}
	return err
}

// End is for once the agent has exited: what is left in its group is
// killed and the group removed. The error, when the guard stopped the
// agent, says so.
func (g *Group) End() error {
	if g == nil {
		return nil
	}
	kills := oomKills(g.dir)
	write(g.dir, "cgroup.kill", "1") // Linux ≥ 5.14; the process tree is ended anyway (tree.go)
	go func() {
		for i := 0; i < 50; i++ { // its processes take a moment to go
			if err := rmdir(g.dir); err == nil || errors.Is(err, fs.ErrNotExist) {
				return
			}
			time.Sleep(100 * time.Millisecond)
		}
	}()
	if kills == 0 {
		return nil
	}
	if gd := on.Load(); gd != nil && gd.log != nil {
		gd.log.Warn("agent memory guard stopped an agent", "max_mb", g.max>>20, "oom_kills", kills)
	}
	return stopped(g.max)
}

// oomKills is how many of the group's processes the kernel killed at its
// limit (memory.events, its descendants' included).
func oomKills(dir string) int {
	b, err := os.ReadFile(filepath.Join(dir, "memory.events"))
	if err != nil {
		return 0
	}
	for _, l := range bytes.Split(b, []byte("\n")) {
		if v, ok := bytes.CutPrefix(l, []byte("oom_kill ")); ok {
			n, _ := strconv.Atoi(string(bytes.TrimSpace(v)))
			return n
		}
	}
	return 0
}
