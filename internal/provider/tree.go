//go:build unix

package provider

import (
	"cmp"
	"slices"
	"sync"
	"syscall"
	"time"
)

// Agents run their tools in process groups (or sessions) of their own, so
// killing the agent's group leaves them running, and when the agent dies
// they are reparented to init. A tracker samples the process table and
// remembers every descendant of each running agent (pid and start time,
// so a reused pid is never killed), to stop them when the agent ends.

type procInfo struct {
	pid, ppid int
	start     int64
}

type tracked struct {
	root  procInfo
	known map[int]int64 // pid → start time
}

var tracker struct {
	mu      sync.Mutex
	roots   map[*tracked]struct{}
	running bool
}

const trackEvery = time.Second

// track starts remembering pid's descendants.
func track(pid int) *tracked {
	t := &tracked{root: procInfo{pid: pid}, known: map[int]int64{}}
	for _, p := range listProcs() {
		if p.pid == pid {
			t.root = p
		}
	}
	tracker.mu.Lock()
	defer tracker.mu.Unlock()
	if tracker.roots == nil {
		tracker.roots = map[*tracked]struct{}{}
	}
	tracker.roots[t] = struct{}{}
	if !tracker.running {
		tracker.running = true
		go trackLoop()
	}
	return t
}

func trackLoop() {
	for {
		time.Sleep(trackEvery)
		tracker.mu.Lock()
		if len(tracker.roots) == 0 {
			tracker.running = false
			tracker.mu.Unlock()
			return
		}
		ts := make([]*tracked, 0, len(tracker.roots))
		for t := range tracker.roots {
			ts = append(ts, t)
		}
		tracker.mu.Unlock()
		procs := listProcs()
		for _, t := range ts {
			t.update(procs)
		}
	}
}

// update adds the current descendants of the root and of every known
// descendant that is still the same process.
func (t *tracked) update(procs []procInfo) {
	children := map[int][]procInfo{}
	alive := map[int]int64{}
	for _, p := range procs {
		children[p.ppid] = append(children[p.ppid], p)
		alive[p.pid] = p.start
	}
	tracker.mu.Lock()
	defer tracker.mu.Unlock()
	queue := []int{t.root.pid}
	for pid, st := range t.known {
		if alive[pid] == st {
			queue = append(queue, pid)
		} else {
			delete(t.known, pid)
		}
	}
	for len(queue) > 0 {
		pid := queue[0]
		queue = queue[1:]
		for _, c := range children[pid] {
			if c.pid == t.root.pid {
				continue
			}
			if _, ok := t.known[c.pid]; !ok && c.start >= t.root.start {
				t.known[c.pid] = c.start
				queue = append(queue, c.pid)
			}
		}
	}
}

// running returns the arguments of the descendants alive now, the newest
// first.
func (t *tracked) running() [][]string {
	procs := listProcs()
	t.update(procs)
	alive := map[int]int64{}
	for _, p := range procs {
		alive[p.pid] = p.start
	}
	var live []procInfo
	tracker.mu.Lock()
	for pid, st := range t.known {
		if alive[pid] == st {
			live = append(live, procInfo{pid: pid, start: st})
		}
	}
	tracker.mu.Unlock()
	slices.SortFunc(live, func(a, b procInfo) int { return cmp.Or(cmp.Compare(b.start, a.start), cmp.Compare(b.pid, a.pid)) })
	var cmds [][]string
	for _, p := range live {
		if args := procArgs(p.pid); len(args) > 0 {
			cmds = append(cmds, args)
		}
	}
	return cmds
}

// stop kills every remembered descendant still alive and stops tracking.
func (t *tracked) stop() int {
	tracker.mu.Lock()
	delete(tracker.roots, t)
	tracker.mu.Unlock()
	killed := 0
	for i := 0; i < 3; i++ { // catch processes forked meanwhile
		procs := listProcs()
		t.update(procs)
		alive := map[int]int64{}
		for _, p := range procs {
			alive[p.pid] = p.start
		}
		n := 0
		tracker.mu.Lock()
		for pid, st := range t.known {
			if alive[pid] == st && syscall.Kill(pid, syscall.SIGKILL) == nil {
				n++
			}
		}
		tracker.mu.Unlock()
		killed += n
		if n == 0 {
			break
		}
		time.Sleep(50 * time.Millisecond)
	}
	return killed
}

// ProcStart is when pid started, as the process table says (its clock:
// compare it only with another ProcStart); 0 when it cannot be told (no
// such process of this user, or a system without a table here). Stored
// with an agent's process group, it lets KillTree tell that agent from a
// process that has its number since (工单 #239 S-01).
func ProcStart(pid int) int64 {
	if pid <= 1 {
		return 0
	}
	for _, p := range listProcs() {
		if p.pid == pid {
			return p.start
		}
	}
	return 0
}

// KillTree kills a process group left by a previous daemon and every
// descendant of its leader, wherever they moved (used at recovery, when
// the old agent may still be running). start is the leader's ProcStart
// when it was started: a leader alive now that started at another time
// (or cannot be told) is another process that got the number since, and
// nothing is killed (工单 #239 S-01). With the leader gone, what is left
// of its group is killed: a number cannot be given to a new process while
// a group of that number lives.
func KillTree(pgid int, start int64) {
	if pgid <= 1 {
		return
	}
	t := &tracked{root: procInfo{pid: pgid}, known: map[int]int64{}}
	procs := listProcs()
	leader := false
	for _, p := range procs {
		if p.pid == pgid {
			t.root, leader = p, true
		}
	}
	if leader && (start == 0 || t.root.start != start) || !leader && syscall.Kill(pgid, 0) != syscall.ESRCH {
		return
	}
	t.update(procs)
	KillGroup(pgid)
	t.stop()
}
