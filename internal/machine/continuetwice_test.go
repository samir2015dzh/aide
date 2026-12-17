package machine

import (
	"context"
	"io"
	"sync"
	"testing"

	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/reason"
)

// 工单 #297 #22: the same move received twice at once (a client's retry
// while the first is under way) makes one session, not two.
func TestContinueReceivedTwiceAtOnce(t *testing.T) {
	a, b := continuePair(t)
	src := a.start("write one.txt first\nsay 1")
	a.wait(src, idle)
	ctx := context.Background()
	cid := continueIDOf(t)
	chk, err := a.n.PrepareContinue(ctx, owner, &machinev1.PrepareContinueRequest{SessionId: src, CheckOnly: true})
	if err != nil {
		t.Fatal(err)
	}
	there, err := b.n.CheckContinue(ctx, &machinev1.CheckContinueRequest{Project: chk.Project, Agent: chk.Agent, Commits: chk.Commits})
	if err != nil {
		t.Fatal(err)
	}
	if _, err := a.n.PrepareContinue(ctx, owner, &machinev1.PrepareContinueRequest{SessionId: src, ContinueId: cid}); err != nil {
		t.Fatal(err)
	}
	var chunks []*machinev1.ContinueChunk
	if err := a.n.ReadContinue(ctx, &machinev1.ReadContinueBundleRequest{ContinueId: cid, Have: there.Have}, func(c *machinev1.ContinueChunk) error {
		if h := c.GetHeader(); h != nil {
			h.ProjectId = there.ProjectId
		}
		chunks = append(chunks, c)
		return nil
	}); err != nil {
		t.Fatal(err)
	}
	before, _, _ := b.s.List(owner, &sessionv1.ListSessionsRequest{})

	// Both have their header before either goes on.
	var headers sync.WaitGroup
	headers.Add(2)
	type out struct {
		s   *machinev1.ReceiveContinueResponse
		err error
	}
	outs := make(chan out, 2)
	for range 2 {
		go func() {
			i := 0
			s, err := b.n.ReceiveContinue(ctx, owner, func() (*machinev1.ContinueChunk, error) {
				if i == len(chunks) {
					return nil, io.EOF
				}
				if i == 0 { // the header: once both ask for it
					headers.Done()
					headers.Wait()
				}
				i++
				return chunks[i-1], nil
			})
			outs <- out{s, err}
		}()
	}
	made, refused := 0, 0
	for range 2 {
		o := <-outs
		switch {
		case o.err == nil:
			made++
		case reason.Of(o.err) == "continue_under_way":
			refused++
		default:
			t.Fatalf("receiving: %v", o.err)
		}
	}
	after, _, _ := b.s.List(owner, &sessionv1.ListSessionsRequest{})
	if made != 1 || refused != 1 || len(after) != len(before)+1 {
		t.Fatalf("%d made, %d refused, %d sessions more", made, refused, len(after)-len(before))
	}
}
