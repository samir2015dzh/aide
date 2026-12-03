package machine

import (
	"runtime"
	"strings"
	"testing"
	"time"
)

// inGit reports whether a goroutine running fn waits in or runs git.
func inGit(fn string) bool {
	buf := make([]byte, 1<<20)
	buf = buf[:runtime.Stack(buf, true)]
	for _, g := range strings.Split(string(buf), "\n\n") {
		if strings.Contains(g, fn) && strings.Contains(g, "machine.runGit") {
			return true
		}
	}
	return false
}

// A rollback whose git is slow (a big repository, a busy disk, git's own
// lock) does not hold the session's lock meanwhile: the session reads, and
// every RPC that looks at all sessions, go on (工单 #239 S-07).
func TestS07SlowRollbackDoesNotStallSessions(t *testing.T) {
	h := newHarness(t, DefaultLimits())
	id := h.start("write a.txt one\nsay 1")
	h.wait(id, idle)
	h.send(id, "write a.txt two\nsay 2")
	h.wait(id, idle)
	// Every git process slot taken: the rollback's git waits.
	held := 0
	defer func() {
		for ; held > 0; held-- {
			<-gitSem
		}
	}()
	for ; held < cap(gitSem); held++ {
		gitSem <- struct{}{}
	}
	done := make(chan error, 1)
	go func() {
		_, err := h.rollback(id, 1)
		done <- err
	}()
	waitFor(t, "the rollback's git", func() bool { return inGit("(*Sessions).Rollback") })
	answered := make(chan struct{})
	go func() {
		h.s.activeFor(h.p.ClientID)
		h.s.Get(h.p, id)
		close(answered)
	}()
	select {
	case <-answered:
	case <-time.After(3 * time.Second):
		t.Error("the sessions waited for the rollback's git")
	}
	for ; held > 0; held-- {
		<-gitSem
	}
	if err := <-done; err != nil {
		t.Fatal(err)
	}
	<-answered
	if sess := h.wait(id, idle); sess.Progress.TurnCount != 1 {
		t.Fatalf("after the rollback: %v", sess.Progress)
	}
	h.send(id, "say 3")
	h.wait(id, idle)
	if tc := h.lastTurn(id); tc.IsError || tc.Turn != 2 {
		t.Fatalf("next turn: %v", tc)
	}
}

// A rollback waits for no prompt-cache warmup: it is refused while one
// runs, as an archive is, instead of resetting the worktree and closing
// the agent process under it (工单 #239 S-L12).
func TestSL12RollbackRefusedWhileWarming(t *testing.T) {
	h := newHarness(t, DefaultLimits())
	id := h.start("write a.txt one\nsay 1")
	h.wait(id, idle)
	h.send(id, "write a.txt two\nsay 2")
	h.wait(id, idle)
	h.s.mu.Lock()
	l := h.s.live[id]
	h.s.mu.Unlock()
	l.mu.Lock()
	l.warming, l.warmDone = true, make(chan struct{}) // as execWarmCache marks it
	l.mu.Unlock()
	if _, err := h.rollback(id, 1); err == nil {
		t.Fatal("rolled back during a warmup")
	}
	l.mu.Lock()
	l.warming, l.warmDone = false, nil
	l.mu.Unlock()
	if _, err := h.rollback(id, 1); err != nil {
		t.Fatal(err)
	}
}
