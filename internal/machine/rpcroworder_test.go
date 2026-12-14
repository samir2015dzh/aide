package machine

import (
	"context"
	"testing"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/provider"
)

// modal is the fake agent offering a session mode, its own default.
type modal struct{ *recorder }

func (m modal) Discover(ctx context.Context) provider.Info {
	i := m.recorder.Discover(ctx)
	i.Modes, i.Own.Mode = []provider.Mode{{ID: "plan", Name: "Plan"}}, "plan"
	return i
}

// A rename, a mode change or what the owner saw, stored as the session is
// archived, does not store the session's row as it was before: the store
// keeps it archived, and aided starting again does not bring it back
// (工单 #239 S-L06, the same gap in Rename, SetMode and MarkSeen).
func TestSL06RowChangedAsTheSessionIsArchivedStaysArchived(t *testing.T) {
	owner := &Principal{Kind: PrincipalOwner}
	for _, rpc := range []string{"rename", "mode", "seen"} {
		t.Run(rpc, func(t *testing.T) {
			h := newHarnessWith(t, DefaultLimits(), map[string]provider.Provider{"modal": modal{&recorder{}}})
			h.n.Discover(context.Background())
			id := h.startAgent("modal", "say one")
			h.wait(id, idle)
			h.stopProcess(id) // a mode is changed without a running agent
			h.s.storing = func() {
				h.s.storing = nil
				if _, err := h.s.Archive(context.Background(), owner, id); err != nil {
					t.Error(err)
				}
			}
			var err error
			switch rpc {
			case "rename":
				_, err = h.s.Rename(context.Background(), owner, id, "renamed")
			case "mode":
				_, err = h.s.SetMode(context.Background(), owner, id, "plan")
			case "seen":
				_, err = h.s.MarkSeen(context.Background(), owner, &sessionv1.MarkSessionSeenRequest{SessionId: id, Opened: true})
			}
			if h.s.storing != nil {
				t.Fatal("the RPC stored nothing")
			}
			h.s.w.sync(writeOp{})
			r, rerr := h.n.st.Session(id)
			if rerr != nil || r.Status != sessionv1.SessionStatus_SESSION_STATUS_ARCHIVED {
				t.Fatalf("stored status after the %s (%v): %v %v", rpc, err, r.Status, rerr)
			}
			if rpc == "rename" && (err != nil || r.Title != "renamed") {
				t.Fatalf("rename: %v, stored title %q", err, r.Title)
			}
		})
	}
}
