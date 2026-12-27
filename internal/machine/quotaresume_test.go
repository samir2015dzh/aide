package machine

import (
	"context"
	"sync"
	"testing"
	"time"

	"google.golang.org/protobuf/types/known/timestamppb"

	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/reason"
)

// 工单 #297 #4: the resume after a quota reset goes by the wall clock (the
// computer slept), is kept over a restart, goes away with a message, an
// interrupt or an archive, counts again from none once a turn went
// through, and waits for the window that ran out.
func TestQuotaResumeTimer(t *testing.T) {
	h := newHarness(t, DefaultLimits())
	h.p = &Principal{Kind: PrincipalOwner} // as the apps and the machine itself ask
	n := h.n
	ctx := context.Background()
	var mu sync.Mutex
	wall := time.Now()
	n.qr.mu.Lock()
	n.qr.now = func() time.Time { mu.Lock(); defer mu.Unlock(); return wall }
	n.qr.look = 20 * time.Millisecond
	n.qr.mu.Unlock()
	sleep := func(d time.Duration) { mu.Lock(); wall = wall.Add(d); mu.Unlock() }
	waiting := func(id string) bool {
		n.qr.mu.Lock()
		defer n.qr.mu.Unlock()
		_, ok := n.qr.resumeAt[id]
		return ok
	}
	wait := func(id string) {
		t.Helper()
		// The reset is reckoned from the real time: by a clock left ahead by
		// sleep it would be due at once, and maybe gone before the look below.
		mu.Lock()
		wall = time.Now()
		mu.Unlock()
		if _, err := n.TriggerQuotaRecovery(ctx, h.p, &machinev1.TriggerQuotaRecoveryRequest{SessionId: id, Mode: "wait_reset"}); err != nil {
			t.Fatal(err)
		}
		if !waiting(id) {
			t.Fatal("no resume waits")
		}
	}
	turns := func(id string) uint32 {
		s, err := h.s.Get(h.p, id)
		if err != nil {
			t.Fatal(err)
		}
		return s.Progress.GetTurnCount()
	}

	id := h.start("fail you've hit your limit")
	h.wait(id, idle)
	wait(id)

	// Kept: a restart has it wait again.
	n.stopQuotaResumes()
	n.qr.mu.Lock()
	n.qr.resumeAt, n.qr.resumeTurn, n.qr.resumeCount = nil, nil, nil
	n.qr.mu.Unlock()
	n.loadQuotaResumes()
	if !waiting(id) {
		t.Fatal("the resume is gone after a restart")
	}
	// The reset is 15 minutes away; a look finds nothing due.
	time.Sleep(100 * time.Millisecond)
	if turns(id) != 1 {
		t.Fatal("resumed before the reset")
	}
	// The computer slept past it: its timer did not see the time go by,
	// the wall clock did.
	sleep(time.Hour)
	deadline := time.Now().Add(10 * time.Second)
	for turns(id) < 2 {
		if time.Now().After(deadline) {
			t.Fatal("not resumed by the wall clock")
		}
		time.Sleep(10 * time.Millisecond)
	}
	h.wait(id, idle)
	n.qr.mu.Lock()
	count, counted := n.qr.resumeCount[id]
	n.qr.mu.Unlock()
	if waiting(id) || counted {
		t.Fatalf("after a turn that went through: waits %v, count %d", waiting(id), count)
	}

	// A message, an interrupt, an archive: nothing waits any more.
	wait(id)
	h.send(id, "say by hand")
	if waiting(id) {
		t.Fatal("a message left the resume waiting")
	}
	h.wait(id, idle)
	wait(id)
	if _, err := h.s.Interrupt(ctx, h.p, id); err != nil {
		t.Fatal(err)
	}
	if waiting(id) {
		t.Fatal("an interrupt left the resume waiting")
	}
	// A resume for a turn since gone by is not sent.
	n.scheduleQuotaResume(id, wall, turns(id)-1, nil)
	sleep(time.Minute)
	time.Sleep(200 * time.Millisecond)
	if waiting(id) || turns(id) != 3 {
		t.Fatalf("a resume for an earlier turn: waits %v, %d turns", waiting(id), turns(id))
	}
	wait(id)
	if _, err := h.s.Archive(ctx, h.p, id); err != nil {
		t.Fatal(err)
	}
	if waiting(id) {
		t.Fatal("an archive left the resume waiting")
	}

	// The week's window ran out: not the five hours' reset.
	now := time.Now()
	n.mu.Lock()
	if n.agentUsage == nil {
		n.agentUsage = agentUsages{}
	}
	n.agentUsage["fake"] = &machinev1.ClaudeUsage{Windows: []*machinev1.UsageWindow{
		{Key: "five_hour", Utilization: 40, ResetsAt: timestamppb.New(now.Add(time.Hour))},
		{Key: "seven_day", Utilization: 100, ResetsAt: timestamppb.New(now.Add(72 * time.Hour))},
	}}
	n.mu.Unlock()
	if at := n.nextQuotaResetTime("fake", 0); at.Before(now.Add(72 * time.Hour)) {
		t.Fatalf("resumes at %v, before the week's reset", at)
	}
}

// 工单 #297 #23: switching the account of a session whose turn is under way
// is refused, and the turn goes on; an idle session's is not refused for it.
func TestSwitchAccountLeavesATurnUnderWay(t *testing.T) {
	h := newHarness(t, DefaultLimits())
	n := h.n
	ctx := context.Background()
	if _, err := n.SetQuotaRecoveryPolicy(&machinev1.SetQuotaRecoveryPolicyRequest{Policy: &machinev1.QuotaRecoveryPolicy{
		Agent: "fake", AutoSwitchAccount: true, AutoSwitchRiskAcknowledged: true}}); err != nil {
		t.Fatal(err)
	}
	id := h.start("say working\nsleep 20s")
	h.wait(id, sessionv1.SessionStatus_SESSION_STATUS_RUNNING)
	_, err := n.TriggerQuotaRecovery(ctx, h.p, &machinev1.TriggerQuotaRecoveryRequest{SessionId: id, Mode: "switch_account"})
	if reason.Of(err) != "turn_in_progress" {
		t.Fatalf("switching a running session's account: %v", err)
	}
	if s, _ := h.s.Get(h.p, id); s.Status != sessionv1.SessionStatus_SESSION_STATUS_RUNNING {
		t.Fatalf("the turn was cut off: %v", s.Status)
	}
	if _, err := h.s.Interrupt(ctx, h.p, id); err != nil {
		t.Fatal(err)
	}
	h.wait(id, idle)
	if _, err := n.TriggerQuotaRecovery(ctx, h.p, &machinev1.TriggerQuotaRecoveryRequest{SessionId: id, Mode: "switch_account"}); reason.Of(err) == "turn_in_progress" {
		t.Fatalf("an idle session refused: %v", err)
	}
}

// Auto-resume turned on after the quota stopped a session (所有者
// 2026-12-18 裁定，工单 #293 跟进: from the session's failure, on the phone)
// schedules that session's resume as well; one that went on since, or that
// failed otherwise, is not resumed, and turning it on again schedules none
// twice.
func TestAutoResumeTurnedOnLater(t *testing.T) {
	h := newHarness(t, DefaultLimits())
	h.p = &Principal{Kind: PrincipalOwner}
	n := h.n
	waiting := func(id string) bool {
		n.qr.mu.Lock()
		defer n.qr.mu.Unlock()
		_, ok := n.qr.resumeAt[id]
		return ok
	}
	stopped := h.start("fail you've hit your limit")
	h.wait(stopped, idle)
	other := h.start("fail something else broke")
	h.wait(other, idle)
	wentOn := h.start("fail you've hit your limit")
	h.wait(wentOn, idle)
	h.send(wentOn, "say by hand")
	h.wait(wentOn, idle)
	if waiting(stopped) {
		t.Fatal("scheduled while auto-resume was off")
	}
	set := func(on bool) {
		t.Helper()
		pol := DefaultQuotaRecoveryPolicy("fake")
		pol.AutoResumeOnReset = on
		if _, err := n.SetQuotaRecoveryPolicy(&machinev1.SetQuotaRecoveryPolicyRequest{Policy: pol}); err != nil {
			t.Fatal(err)
		}
	}
	set(true)
	if !waiting(stopped) || waiting(other) || waiting(wentOn) {
		t.Fatalf("waiting: stopped %v, other failure %v, went on %v", waiting(stopped), waiting(other), waiting(wentOn))
	}
	if s, _ := h.s.Get(h.p, stopped); s.GetQuotaResumeAt() == nil {
		t.Fatal("the session does not say when it resumes")
	}
	n.qr.mu.Lock()
	at := n.qr.resumeAt[stopped]
	n.qr.mu.Unlock()
	set(false)
	set(true)
	n.qr.mu.Lock()
	again := n.qr.resumeAt[stopped]
	n.qr.mu.Unlock()
	if !again.Equal(at) {
		t.Fatalf("rescheduled: %v then %v", at, again)
	}
}
