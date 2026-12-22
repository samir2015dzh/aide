package provider

import (
	"os"
	"strconv"
	"strings"
	"syscall"
	"time"
)

// procArgs returns pid's arguments (nil when they cannot be read).
func procArgs(pid int) []string {
	b, err := os.ReadFile("/proc/" + strconv.Itoa(pid) + "/cmdline")
	if err != nil || len(b) == 0 {
		return nil
	}
	return strings.Split(strings.TrimRight(string(b), "\x00"), "\x00")
}

// listProcs returns this user's processes (/proc/<pid>/stat: ppid is
// field 4, the start time field 22, counted after the command).
func listProcs() []procInfo {
	ents, err := os.ReadDir("/proc")
	if err != nil {
		return nil
	}
	uid := uint32(os.Getuid())
	var ps []procInfo
	for _, e := range ents {
		pid, err := strconv.Atoi(e.Name())
		if err != nil {
			continue
		}
		if fi, err := os.Stat("/proc/" + e.Name()); err != nil || fi.Sys().(*syscall.Stat_t).Uid != uid {
			continue
		}
		b, err := os.ReadFile("/proc/" + e.Name() + "/stat")
		if err != nil {
			continue
		}
		s := string(b)
		i := strings.LastIndexByte(s, ')')
		if i < 0 {
			continue
		}
		f := strings.Fields(s[i+1:]) // f[0] is field 3 (state)
		if len(f) < 20 {
			continue
		}
		ppid, _ := strconv.Atoi(f[1])
		start, _ := strconv.ParseInt(f[19], 10, 64)
		ps = append(ps, procInfo{pid: pid, ppid: ppid, start: start})
	}
	return ps
}

// startTime is when p started, to the second: the kernel counts it from the
// boot (/proc/stat's btime) in ticks, 100 a second on every platform Go runs
// on; the zero time when it can't be told.
func (p procInfo) startTime() time.Time {
	b, _ := os.ReadFile("/proc/stat")
	_, after, _ := strings.Cut(string(b), "\nbtime ")
	line, _, _ := strings.Cut(after, "\n")
	boot, err := strconv.ParseInt(line, 10, 64)
	if err != nil {
		return time.Time{}
	}
	return time.Unix(boot, 0).Add(time.Duration(p.start) * (time.Second / 100))
}
