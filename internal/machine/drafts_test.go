package machine

import (
	"context"
	"strings"
	"testing"
	"time"

	"connectrpc.com/connect"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

// 工单 #296: the owner's draft of a session's next message is kept with the
// session, later for each write, for the owner's devices alone; not
// activity; told to watchers; refused of an agent's session, past 64 KiB,
// and of an archived one.
func TestSessionDraft(t *testing.T) {
	h := newHarness(t, DefaultLimits())
	ctx := context.Background()
	owner := &Principal{Kind: PrincipalOwner}
	agent := h.p
	h.p = owner // the harness starts and waits as the owner
	id := h.start("say hi")
	was := h.wait(id, idle)
	if was.Draft != nil {
		t.Fatalf("a draft before any: %v", was.Draft)
	}
	set := func(p *Principal, text string) (*sessionv1.Session, error) {
		return h.s.SetDraft(p, &sessionv1.SetSessionDraftRequest{SessionId: id, Text: text})
	}

	// Watched: a device that follows the list hears of it.
	wctx, stop := context.WithCancel(ctx)
	defer stop()
	heard := make(chan string, 16)
	go h.s.Watch(wctx, owner, func(r *sessionv1.WatchSessionsResponse) error {
		for _, s := range r.Sessions {
			if s.SessionId == id && s.Draft != nil {
				heard <- s.Draft.Text
			}
		}
		return nil
	})
	time.Sleep(50 * time.Millisecond)

	s1, err := set(owner, "写到一半的")
	if err != nil || s1.Draft.GetText() != "写到一半的" || s1.Draft.GetUpdatedAt() == nil {
		t.Fatalf("set: %v %v", s1.GetDraft(), err)
	}
	if !s1.UpdatedAt.AsTime().Equal(was.UpdatedAt.AsTime()) {
		t.Fatalf("a draft moved updated_at: %v, was %v", s1.UpdatedAt.AsTime(), was.UpdatedAt.AsTime())
	}
	select {
	case got := <-heard:
		if got != "写到一半的" {
			t.Fatalf("watched: %q", got)
		}
	case <-time.After(10 * time.Second):
		t.Fatal("the watch did not tell of the draft")
	}
	// The same words again write nothing; other words are a later write, whatever the clock.
	same, _ := set(owner, "写到一半的")
	if !same.Draft.UpdatedAt.AsTime().Equal(s1.Draft.UpdatedAt.AsTime()) {
		t.Fatalf("the same words moved its time")
	}
	s2, _ := set(owner, "写到一半的，续上")
	if !s2.Draft.UpdatedAt.AsTime().After(s1.Draft.UpdatedAt.AsTime()) {
		t.Fatalf("a later write reads %v, before %v", s2.Draft.UpdatedAt.AsTime(), s1.Draft.UpdatedAt.AsTime())
	}
	// Read back from the machine, as another device would.
	if got, _ := h.s.Get(owner, id); got.Draft.GetText() != "写到一半的，续上" {
		t.Fatalf("got %v", got.Draft)
	}
	if m := h.s.loadSessionMeta(id); m.Draft == nil || m.Draft.Text != "写到一半的，续上" {
		t.Fatalf("stored %v", m.Draft)
	}

	// Sent: "" keeps its time, so a device that held the words takes that it went.
	s3, err := set(owner, "")
	if err != nil || s3.Draft == nil || s3.Draft.Text != "" || !s3.Draft.UpdatedAt.AsTime().After(s2.Draft.UpdatedAt.AsTime()) {
		t.Fatalf("cleared: %v %v", s3.GetDraft(), err)
	}

	// Never an agent's: it neither writes nor reads the owner's words.
	set(owner, "私下的话")
	if _, err := set(agent, "x"); connect.CodeOf(err) != connect.CodePermissionDenied {
		t.Fatalf("an agent writes: %v", err)
	}
	if got := ownersOnly(agent, &sessionv1.Session{SessionId: id, Draft: &sessionv1.SessionDraft{Text: "私下的话"}}); got.Draft != nil {
		t.Fatalf("an agent reads: %v", got.Draft)
	}
	h.p = agent
	agents := h.start("say mine")
	h.wait(agents, idle)
	if _, err := h.s.SetDraft(owner, &sessionv1.SetSessionDraftRequest{SessionId: agents, Text: "x"}); connect.CodeOf(err) != connect.CodePermissionDenied {
		t.Fatalf("an agent's session: %v", err)
	}
	if _, err := set(owner, strings.Repeat("字", maxDraft/3+1)); connect.CodeOf(err) != connect.CodeInvalidArgument {
		t.Fatalf("too long: %v", err)
	}

	// Archived: read-only.
	if _, err := h.s.Archive(ctx, owner, id); err != nil {
		t.Fatal(err)
	}
	if _, err := set(owner, "late"); connect.CodeOf(err) != connect.CodeFailedPrecondition {
		t.Fatalf("archived: %v", err)
	}
}
