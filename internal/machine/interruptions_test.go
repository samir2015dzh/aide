package machine

import (
	"context"
	"encoding/json"
	"os"
	"testing"
	"time"

	"connectrpc.com/connect"
	"google.golang.org/protobuf/types/known/timestamppb"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

// 工单 #306: the owner puts away what a session's last turn left broken off:
// kept with the session on its machine, not activity, only the owner's to
// say; over with the session's next turn, so a later interruption shows.
func TestInterruptionDismissed306(t *testing.T) {
	h := newHarness(t, DefaultLimits())
	ctx := context.Background()
	owner := &Principal{Kind: PrincipalOwner}
	dismiss := func(p *Principal, id string, on bool) (*sessionv1.Session, error) {
		return h.s.SetInterruptionDismissed(p, &sessionv1.SetInterruptionDismissedRequest{SessionId: id, Dismissed: on})
	}
	id := h.start("fail broken")
	was := h.wait(id, idle)
	if was.GetProgress().GetLastFailure() == nil || was.InterruptionDismissed {
		t.Fatalf("failed, not put away: %v", was)
	}
	if _, err := dismiss(h.p, id, true); connect.CodeOf(err) != connect.CodePermissionDenied {
		t.Fatalf("an agent puts it away: %v", err)
	}
	s, err := dismiss(owner, id, true)
	if err != nil || !s.InterruptionDismissed || !s.UpdatedAt.AsTime().Equal(was.UpdatedAt.AsTime()) || s.GetProgress().GetLastFailure() == nil {
		t.Fatalf("put away, its failure still told: %v %v", s, err)
	}
	if got, _ := h.s.Get(owner, id); !got.InterruptionDismissed || !h.s.loadSessionMeta(id).InterruptionDismissed {
		t.Fatal("not kept")
	}
	if s, err = dismiss(owner, id, false); err != nil || s.InterruptionDismissed || h.s.loadSessionMeta(id).InterruptionDismissed {
		t.Fatalf("brought back: %v %v", s, err)
	}

	// Its next turn takes it back: what breaks off then shows again.
	if _, err := dismiss(owner, id, true); err != nil {
		t.Fatal(err)
	}
	if _, err := h.s.Send(ctx, h.p, id, "fail again", nil); err != nil {
		t.Fatal(err)
	}
	deadline := time.Now().Add(10 * time.Second)
	for {
		s, _ = h.s.Get(owner, id)
		if s.Status == idle && s.GetProgress().GetLastFailure().GetMessage() == "again" {
			break
		}
		if time.Now().After(deadline) {
			t.Fatalf("no second failure: %v", s)
		}
		time.Sleep(10 * time.Millisecond)
	}
	if s.InterruptionDismissed || h.s.loadSessionMeta(id).InterruptionDismissed {
		t.Fatal("the new interruption stayed put away")
	}

	// At work there is nothing to put away.
	work := h.start("sleep 1m")
	h.wait(work, sessionv1.SessionStatus_SESSION_STATUS_RUNNING)
	if s, err := dismiss(owner, work, true); err != nil || s.InterruptionDismissed {
		t.Fatalf("at work: %v %v", s, err)
	}

	if _, err := h.s.Archive(ctx, owner, id); err != nil {
		t.Fatal(err)
	}
	if _, err := dismiss(owner, id, true); connect.CodeOf(err) != connect.CodeFailedPrecondition {
		t.Fatalf("archived: %v", err)
	}
}

// Every session the apps list as unfinished (the cases packages/core and the
// Android app are checked against) rides on a list's first page, however old.
func TestInterruptionsAreUnsettled306(t *testing.T) {
	b, err := os.ReadFile("../sessionstate/testdata/interruptions.json")
	if err != nil {
		t.Fatal(err)
	}
	var table struct {
		Cases []struct {
			Name    string
			Session struct {
				Status, Failure string
				Unfinished      []string
				Dismissed       bool
			}
			Want *struct{}
		}
	}
	if err := json.Unmarshal(b, &table); err != nil || len(table.Cases) == 0 {
		t.Fatal(err)
	}
	for _, c := range table.Cases {
		s := &sessionv1.Session{SessionId: "s", UpdatedAt: timestamppb.Now(), InterruptionDismissed: c.Session.Dismissed, Progress: &sessionv1.SessionProgress{},
			Status: sessionv1.SessionStatus(sessionv1.SessionStatus_value["SESSION_STATUS_"+c.Session.Status])}
		if c.Session.Failure != "" {
			s.Progress.LastFailure = &sessionv1.Failure{Kind: sessionv1.FailureKind(sessionv1.FailureKind_value["FAILURE_KIND_"+c.Session.Failure])}
		}
		for _, k := range c.Session.Unfinished {
			if s.Unfinished == nil {
				s.Unfinished = &sessionv1.TurnUnfinished{}
			}
			s.Unfinished.Reasons = append(s.Unfinished.Reasons, &sessionv1.UnfinishedReason{Kind: sessionv1.UnfinishedReason_Kind(sessionv1.UnfinishedReason_Kind_value["KIND_"+k])})
		}
		if c.Want != nil && !Unsettled(s) {
			t.Errorf("%s: listed as unfinished, but not on the first page", c.Name)
		}
		if c.Want == nil && s.Status == idle && Unsettled(s) {
			t.Errorf("%s: not listed, yet on the first page", c.Name)
		}
	}
}
