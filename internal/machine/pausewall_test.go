package machine

import (
	"context"
	"testing"
	"time"

	"google.golang.org/protobuf/types/known/timestamppb"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

// A pause until a time ends at that time by the wall clock, though its
// timer runs late (the computer slept: Go's timers stand still while it
// does): a session starts once the time is past, and the status shows the
// agent resumed (工单 #239 M-01).
func TestM01PauseEndsByTheWallClock(t *testing.T) {
	h := newHarness(t, DefaultLimits())
	n := h.n
	ctx := context.Background()
	if _, err := n.execAdmin(ctx, &identityv1.AdminCommand{Command: &identityv1.AdminCommand_SetAgentPaused{SetAgentPaused: &identityv1.SetAgentPaused{
		Agent: "fake", Paused: true, ResumeAt: timestamppb.New(time.Now().Add(time.Hour))}}}); err != nil {
		t.Fatal(err)
	}
	// The hour went by while the computer slept: the time is past, its
	// timer still has the hour to go.
	n.mu.Lock()
	p := n.pausedAgents["fake"]
	p.ResumeAt = time.Now().Add(-time.Minute).UTC()
	n.pausedAgents["fake"] = p
	n.mu.Unlock()
	sess, err := h.s.Start(ctx, h.p, &sessionv1.StartSessionRequest{ProjectId: "demo", Agent: "fake", Prompt: "say hello"})
	if err != nil {
		t.Fatalf("start after the pause's time: %v", err)
	}
	h.wait(sess.SessionId, idle)
	for _, a := range n.Status().Agents {
		if a.Name == "fake" && (a.Pause != nil || a.AutoResumedAt == nil) {
			t.Fatalf("status: pause %v, resumed %v", a.Pause, a.AutoResumedAt)
		}
	}
}
