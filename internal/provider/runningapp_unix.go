//go:build unix

package provider

import (
	"runtime"
	"time"
)

// RunningApp is when the desktop app named one of names (its program's file
// name, without .exe) that runs now for this user started; the zero time when
// it doesn't run. known is false where that can't be told: only a Mac's and
// Windows' apps go by a name known for sure, so elsewhere one not found may
// run under another.
func RunningApp(names ...string) (started time.Time, known bool) {
	for _, p := range listProcs() {
		if !isAppItself(procArgs(p.pid), names) {
			continue
		}
		if at := p.startTime(); !at.IsZero() && (started.IsZero() || at.Before(started)) {
			started = at
		}
	}
	return started, !started.IsZero() || runtime.GOOS == "darwin"
}
