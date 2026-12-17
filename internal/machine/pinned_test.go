package machine

import (
	"context"
	"slices"
	"testing"
	"time"

	"connectrpc.com/connect"
	"google.golang.org/protobuf/proto"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

// 工单 #295 条目 1: a pinned session is kept so by its machine, with its
// metadata, apart from what the owner has seen of it. Only the owner pins;
// pinning is not activity (updated_at stays); an archived session is
// refused; a pinned one rides on a list's first page however old it is.
func TestSetSessionPinned295(t *testing.T) {
	h := newHarness(t, DefaultLimits())
	ctx := context.Background()
	owner := &Principal{Kind: PrincipalOwner}
	old := h.start("say old")
	h.wait(old, idle)
	time.Sleep(1100 * time.Millisecond) // a second apart: the store keeps whole seconds
	newer := h.start("say newer")
	was := h.wait(newer, idle)
	if was.Pinned {
		t.Fatal("pinned from the start")
	}

	if _, err := h.s.SetPinned(ctx, h.p, newer, true); connect.CodeOf(err) != connect.CodePermissionDenied {
		t.Fatalf("an agent pins: %v", err)
	}
	s, err := h.s.SetPinned(ctx, owner, newer, true)
	if err != nil || !s.Pinned {
		t.Fatalf("pinned: %v %v", s, err)
	}
	if !s.UpdatedAt.AsTime().Equal(was.UpdatedAt.AsTime()) || !proto.Equal(s.Seen, was.Seen) {
		t.Fatalf("not activity, nothing seen: updated %v (was %v), seen %v (was %v)", s.UpdatedAt.AsTime(), was.UpdatedAt.AsTime(), s.Seen, was.Seen)
	}
	if got, _ := h.s.Get(owner, newer); !got.Pinned {
		t.Fatal("read back unpinned")
	}
	if !h.s.loadSessionMeta(newer).Pinned {
		t.Fatal("not stored")
	}

	// The older one pinned: on the first page of one session, with it.
	if _, err := h.s.SetPinned(ctx, owner, old, true); err != nil {
		t.Fatal(err)
	}
	page, _, err := h.s.listPage(owner, &sessionv1.ListSessionsRequest{Limit: 1})
	if err != nil {
		t.Fatal(err)
	}
	ids := []string{}
	for _, x := range page {
		ids = append(ids, x.SessionId)
	}
	if !slices.Contains(ids, old) || !slices.Contains(ids, newer) {
		t.Fatalf("first page %v, want both pinned", ids)
	}

	// Unpinned: nothing kept of it.
	if s, err := h.s.SetPinned(ctx, owner, newer, false); err != nil || s.Pinned || h.s.loadSessionMeta(newer).Pinned {
		t.Fatalf("unpinned: %v %v", s, err)
	}

	// Archived: refused.
	if _, err := h.s.Archive(ctx, owner, old); err != nil {
		t.Fatal(err)
	}
	if _, err := h.s.SetPinned(ctx, owner, old, false); connect.CodeOf(err) != connect.CodeFailedPrecondition {
		t.Fatalf("an archived session pinned: %v", err)
	}
}
