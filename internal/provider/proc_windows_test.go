package provider

import (
	"context"
	"io"
	"strings"
	"testing"
	"time"
)

// Stop of an agent whose process tree was released already (it exited;
// its output is still being drained) leaves its pid alone: killing by it
// then marked the pid cancelled, so a later agent given that pid failed to
// start, and terminated whatever process had that pid by then (工单 #239
// P-L02).
func TestPL02StopAfterReleaseLeavesPidAlone(t *testing.T) {
	p, err := StartProc(context.Background(), "cmd.exe", []string{"/c", "exit 0"}, t.TempDir(), nil)
	if err != nil {
		t.Fatal(err)
	}
	// Nobody reads its output: after the exit the tree is released, and
	// the drain waits drainGrace before the process is done.
	for deadline := time.Now().Add(10 * time.Second); ; time.Sleep(10 * time.Millisecond) {
		jobsMu.RLock()
		_, live := jobs[p.pid]
		jobsMu.RUnlock()
		if !live {
			break
		}
		if time.Now().After(deadline) {
			t.Fatal("the job was not released")
		}
	}
	p.Stop(0)
	jobsMu.Lock()
	killed := killedJobs[p.pid]
	delete(killedJobs, p.pid)
	jobsMu.Unlock()
	if killed {
		t.Fatal("Stop marked the pid of a released tree cancelled")
	}
}

// An over-long output line read after the agent's tree was released (the
// end of its output, drained after the exit) leaves its pid alone, as Stop
// does (工单 #239, P-L02's kind).
func TestPL02LongLineAfterReleaseLeavesPidAlone(t *testing.T) {
	p, err := StartProc(context.Background(), "cmd.exe", []string{"/c", "exit 0"}, t.TempDir(), nil)
	if err != nil {
		t.Fatal(err)
	}
	for deadline := time.Now().Add(10 * time.Second); ; time.Sleep(10 * time.Millisecond) {
		jobsMu.RLock()
		_, live := jobs[p.pid]
		jobsMu.RUnlock()
		if !live {
			break
		}
		if time.Now().After(deadline) {
			t.Fatal("the job was not released")
		}
	}
	p.stdout = io.NopCloser(strings.NewReader(strings.Repeat("x", MaxLine+1))) // what is left to read
	p.Lines(func([]byte) {})
	jobsMu.Lock()
	killed := killedJobs[p.pid]
	delete(killedJobs, p.pid)
	jobsMu.Unlock()
	if killed {
		t.Fatal("an over-long line marked the pid of a released tree cancelled")
	}
	<-p.Done()
}
