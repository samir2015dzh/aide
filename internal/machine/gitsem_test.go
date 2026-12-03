package machine

import (
	"context"
	"testing"
	"time"
)

// A git command waiting for a free git slot gives up when its context
// ends, instead of spending its time limit, and its caller's, waiting
// (工单 #239 R-L02).
func TestRL02GitWaitEndsWithItsContext(t *testing.T) {
	held := 0
	defer func() {
		for ; held > 0; held-- {
			<-gitSem
		}
	}()
	for ; held < cap(gitSem); held++ {
		gitSem <- struct{}{}
	}
	ctx, cancel := context.WithTimeout(context.Background(), 200*time.Millisecond)
	defer cancel()
	done := make(chan error, 1)
	go func() {
		_, err := git(ctx, t.TempDir(), "--version")
		done <- err
	}()
	select {
	case err := <-done:
		if err == nil {
			t.Fatal("ran without a slot")
		}
	case <-time.After(5 * time.Second):
		t.Fatal("still waiting for a slot after its context ended")
	}
}
