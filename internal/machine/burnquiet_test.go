package machine

import (
	"context"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/provider"
)

// coordinator is an agent handing out work through Aide (Muse), as the
// coordinator's one-off sessions are started: never followed by the owner.
func coordinator() *Principal {
	return &Principal{Kind: PrincipalClient, ClientID: "c_muse", Grant: &identityv1.Grant{
		GrantId: "g_muse", ClientId: "c_muse", ClientLabel: "Muse",
		TaskVisibility: identityv1.TaskVisibility_TASK_VISIBILITY_ALL,
		MachineIds:     []string{"*"}, ProjectIds: []string{"*"}, Agents: []string{"*"},
	}}
}

func burnsOf(st *machinev1.MachineStatus, id string) []*machinev1.SilentBurnAlert {
	var out []*machinev1.SilentBurnAlert
	for _, b := range st.GetSilentBurns() {
		if b.SessionId == id {
			out = append(out, b)
		}
	}
	return out
}

// 工单 #243: the coordinator's one-off Antigravity sessions finished their
// one turn and sit idle, their agent processes let go. They use nothing,
// and none is said to be "consuming quota in background", however long
// ago their turn ran without the owner watching (the alert the owner saw
// on 2026-12-05: six such sessions, each with its finished turn's use).
func TestFinishedDispatchedSessionsAreNotBackgroundBurn(t *testing.T) {
	lim := DefaultLimits()
	lim.IdleProcessTTL = 100 * time.Millisecond
	h, _ := antigravityHarness(t, lim)
	h.p = coordinator()
	owner := &Principal{Kind: PrincipalOwner}

	var ids []string
	for i := 0; i < 3; i++ {
		id := h.startAntigravity("say polished")
		h.wait(id, idle)
		ids = append(ids, id)
	}
	for _, id := range ids {
		deadline := time.Now().Add(10 * time.Second)
		for h.agentRunning(id) {
			if time.Now().After(deadline) {
				t.Fatalf("%s: the idle agent process was not let go", id)
			}
			time.Sleep(20 * time.Millisecond)
		}
		// Hours later, as on the owner's screen: the turn ran unattended.
		h.s.mu.Lock()
		l := h.s.live[id]
		h.s.mu.Unlock()
		l.mu.Lock()
		if l.unattendedTurns == 0 {
			l.mu.Unlock()
			t.Fatalf("%s: the turn was not counted as unattended; the case is not reproduced", id)
		}
		l.lastUserAt = l.lastUserAt.Add(-3 * time.Hour)
		l.unattendedSince = l.unattendedSince.Add(-3 * time.Hour)
		l.mu.Unlock()
	}
	st := h.n.statusFor(owner)
	for _, id := range ids {
		if b := burnsOf(st, id); len(b) != 0 {
			t.Fatalf("%s, finished and idle, is reported as burning quota: %+v", id, b)
		}
	}
}

// 工单 #243: what the agent does by itself between turns is reported, with
// when it last did and how often, its finished turns' use apart; a shell
// command left running in the background alone uses no quota and is not.
// 立即停止 takes effect at once: the process is let go, the alert goes, and
// the next message goes on in the same conversation.
func TestAgentWakeBetweenTurnsIsReportedAndStopped(t *testing.T) {
	h, state := antigravityHarness(t, DefaultLimits())
	h.p = coordinator()
	owner := &Principal{Kind: PrincipalOwner}
	id := h.startAntigravity(strings.Join([]string{
		"bg dev pnpm dev",
		"say Started the dev server.",
		"wake g1 say The dev server is up; checking the page again.",
	}, "\n"))
	h.wait(id, idle)
	h.waitBg(id, "dev", "Running in the background")
	time.Sleep(200 * time.Millisecond)
	if b := burnsOf(h.n.statusFor(owner), id); len(b) != 0 {
		t.Fatalf("a background shell command alone is reported: %+v", b)
	}

	before := time.Now()
	if err := os.WriteFile(filepath.Join(state, "g1"), nil, 0o644); err != nil {
		t.Fatal(err)
	}
	h.said(id, "The dev server is up; checking the page again.")
	var alert *machinev1.SilentBurnAlert
	deadline := time.Now().Add(10 * time.Second)
	for alert == nil {
		if b := burnsOf(h.n.statusFor(owner), id); len(b) == 1 {
			alert = b[0]
		} else if time.Now().After(deadline) {
			t.Fatalf("the wake is not reported: %+v", b)
		} else {
			time.Sleep(20 * time.Millisecond)
		}
	}
	if alert.Kind != "background_activity" || alert.Wakes != 1 || !alert.AgentProcess {
		t.Fatalf("alert: %+v", alert)
	}
	if at := alert.LastActivityAt.AsTime(); at.Before(before.Add(-time.Second)) || at.After(time.Now()) {
		t.Fatalf("last activity at %v, the wake at %v", at, before)
	}
	if strings.Contains(alert.Detail, "consuming quota in background while session is not open") {
		t.Fatalf("the old wording: %q", alert.Detail)
	}

	s, err := h.s.Interrupt(context.Background(), owner, id)
	if err != nil {
		t.Fatal(err)
	}
	if s.Status != idle || h.agentRunning(id) {
		t.Fatalf("stopped: status %v, agent process kept %v", s.Status, h.agentRunning(id))
	}
	if b := burnsOf(h.n.statusFor(owner), id); len(b) != 0 {
		t.Fatalf("the alert stays after 立即停止: %+v", b)
	}
	if r := h.waitBg(id, "dev", "no longer followed"); !r.IsError {
		t.Fatalf("the background task's end: %v", r)
	}

	h.send(id, "history")
	h.wait(id, idle)
	if got := h.lastTurn(id).Result; got != "history: 2 turns" {
		t.Fatalf("the next turn: %q", got)
	}
}

// An episode of the agent at work between turns: output close together is
// one wake, a quiet spell past offTurnWindow starts the count afresh, and
// a warm-up's use is added.
func TestOffTurnEpisodes(t *testing.T) {
	l := &live{}
	t0 := time.Date(2026, 12, 5, 12, 0, 0, 0, time.UTC)
	l.noteOffTurnLocked(t0, provider.Usage{})
	l.noteOffTurnLocked(t0.Add(5*time.Second), provider.Usage{})
	l.noteOffTurnLocked(t0.Add(2*time.Minute), provider.Usage{InputTokens: 900, OutputTokens: 2, CostUSD: 0.01})
	if l.offTurnWakes != 2 || l.offTurnIn != 900 || l.offTurnOut != 2 || !l.offTurnSince.Equal(t0) {
		t.Fatalf("episode: wakes %d in %d out %d since %v", l.offTurnWakes, l.offTurnIn, l.offTurnOut, l.offTurnSince)
	}
	later := t0.Add(2*time.Minute + offTurnWindow + time.Second)
	l.noteOffTurnLocked(later, provider.Usage{})
	if l.offTurnWakes != 1 || l.offTurnIn != 0 || !l.offTurnSince.Equal(later) {
		t.Fatalf("a new episode: wakes %d in %d since %v", l.offTurnWakes, l.offTurnIn, l.offTurnSince)
	}
}

// 工单 #242: 全部标为已读 marks read what finished well, and that alone: a
// failed turn, a question waiting and a running turn are left as they are,
// and an alert of the agent's background use is not acknowledged by it.
func TestMarkSeenReadOnlyWhatFinishedWell(t *testing.T) {
	h := newHarness(t, DefaultLimits())
	ctx := context.Background()
	owner := &Principal{Kind: PrincipalOwner}
	done := h.start("say done")
	failed := h.start("fail it broke")
	asking := h.start("ask Pick|Which one?|a,b")
	h.wait(done, idle)
	h.wait(failed, idle)
	h.wait(asking, sessionv1.SessionStatus_SESSION_STATUS_WAITING_INPUT)

	for _, id := range []string{done, failed, asking} {
		before, err := h.s.Get(owner, id)
		if err != nil {
			t.Fatal(err)
		}
		after, err := h.s.MarkSeen(ctx, owner, &sessionv1.MarkSessionSeenRequest{SessionId: id, Read: true})
		if err != nil {
			t.Fatal(err)
		}
		switch id {
		case done:
			if after.GetSeen().GetTurns() != after.GetProgress().GetTurnCount() || after.GetProgress().GetTurnCount() == 0 {
				t.Fatalf("done: seen %v of %d turns", after.GetSeen(), after.GetProgress().GetTurnCount())
			}
		default:
			if after.GetSeen().GetTurns() != before.GetSeen().GetTurns() || after.GetSeen().GetQuestionId() != before.GetSeen().GetQuestionId() {
				t.Fatalf("%s: read changed what was seen: %v -> %v", id, before.GetSeen(), after.GetSeen())
			}
		}
	}

	// Read does not acknowledge what the agent does by itself.
	h.s.mu.Lock()
	l := h.s.live[done]
	h.s.mu.Unlock()
	l.mu.Lock()
	l.noteOffTurnLocked(time.Now(), provider.Usage{})
	l.mu.Unlock()
	if _, err := h.s.MarkSeen(ctx, owner, &sessionv1.MarkSessionSeenRequest{SessionId: done, Read: true}); err != nil {
		t.Fatal(err)
	}
	l.mu.Lock()
	kept := !l.offTurnAt.IsZero()
	l.mu.Unlock()
	if !kept {
		t.Fatal("全部标为已读 acknowledged the agent's background use")
	}
}
