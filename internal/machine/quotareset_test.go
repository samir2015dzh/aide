package machine

import (
	"context"
	"strings"
	"testing"
	"time"

	"google.golang.org/protobuf/types/known/timestamppb"

	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

// 工单 #293: when a failure can be tried again, and where that comes from.
func TestResetOf(t *testing.T) {
	at := time.Date(2026, 12, 17, 10, 0, 0, 0, time.UTC)
	quota := sessionv1.FailureKind_FAILURE_KIND_QUOTA
	rate := sessionv1.FailureKind_FAILURE_KIND_RATE_LIMIT
	win := func(key string, util float64, in time.Duration) *machinev1.UsageWindow {
		return &machinev1.UsageWindow{Key: key, Utilization: util, ResetsAt: timestamppb.New(at.Add(in))}
	}
	usage := func(w ...*machinev1.UsageWindow) *machinev1.ClaudeUsage { return &machinev1.ClaudeUsage{Windows: w} }
	for _, c := range []struct {
		name  string
		f     *sessionv1.Failure
		u     *machinev1.ClaudeUsage
		after time.Duration // 0: none
		src   sessionv1.ResetSource
	}{
		{"the agent said when", &sessionv1.Failure{Kind: quota, RetryAfterSeconds: 7200}, usage(win("five_hour", 100, time.Hour)), 2 * time.Hour, sessionv1.ResetSource_RESET_SOURCE_AGENT},
		{"a rate limit that said when", &sessionv1.Failure{Kind: rate, RetryAfterSeconds: 60}, nil, time.Minute, sessionv1.ResetSource_RESET_SOURCE_AGENT},
		{"a rate limit that said nothing", &sessionv1.Failure{Kind: rate}, usage(win("five_hour", 100, time.Hour)), 0, 0},
		{"not a limit", &sessionv1.Failure{Kind: sessionv1.FailureKind_FAILURE_KIND_NETWORK, RetryAfterSeconds: 60}, nil, 0, 0},
		{"the window used up", &sessionv1.Failure{Kind: quota}, usage(win("five_hour", 40, time.Hour), win("seven_day", 100, 72*time.Hour)), 72 * time.Hour, sessionv1.ResetSource_RESET_SOURCE_USAGE_WINDOW},
		{"two used up: the later", &sessionv1.Failure{Kind: quota}, usage(win("five_hour", 100, time.Hour), win("seven_day", 100, 72*time.Hour)), 72 * time.Hour, sessionv1.ResetSource_RESET_SOURCE_USAGE_WINDOW},
		{"none known used up: the first, estimated", &sessionv1.Failure{Kind: quota}, usage(win("seven_day", 90, 72*time.Hour), win("five_hour", 95, time.Hour)), time.Hour, sessionv1.ResetSource_RESET_SOURCE_ESTIMATE},
		{"a window past its reset", &sessionv1.Failure{Kind: quota}, usage(win("five_hour", 100, -time.Minute)), quotaResetGuess, sessionv1.ResetSource_RESET_SOURCE_ESTIMATE},
		{"nothing known", &sessionv1.Failure{Kind: quota}, nil, quotaResetGuess, sessionv1.ResetSource_RESET_SOURCE_ESTIMATE},
	} {
		got, src := resetOf(c.f, at, c.u)
		want := time.Time{}
		if c.after != 0 {
			want = at.Add(c.after)
		}
		if !got.Equal(want) || src != c.src {
			t.Errorf("%s: %v %v, want %v %v", c.name, got, src, want, c.src)
		}
	}
}

// 工单 #293: a session that failed on its quota carries when the quota
// resets, kept with the failure (its turn's, and the session's last), and
// when the machine resumes it, while it is scheduled.
func TestQuotaResetOnTheSession(t *testing.T) {
	h := newHarness(t, DefaultLimits())
	h.p = &Principal{Kind: PrincipalOwner}
	n := h.n

	// The agent says when: exact.
	before := time.Now()
	id := h.start("quota 2h")
	s := h.wait(id, idle)
	f := s.Progress.GetLastFailure()
	if f.GetKind() != sessionv1.FailureKind_FAILURE_KIND_QUOTA || f.GetResetSource() != sessionv1.ResetSource_RESET_SOURCE_AGENT {
		t.Fatalf("failure: %v", f)
	}
	if at := f.GetResetsAt().AsTime(); at.Before(before.Add(2*time.Hour).Truncate(time.Second)) || at.After(time.Now().Add(2*time.Hour)) {
		t.Fatalf("resets at %v, two hours after %v", at, before)
	}
	if tc := h.lastTurn(id); !tc.GetFailure().GetResetsAt().AsTime().Equal(f.GetResetsAt().AsTime()) {
		t.Fatalf("the turn's failure: %v", tc.GetFailure())
	}
	// Kept: as the store reads it back.
	row, err := n.st.Session(id)
	if err != nil || !row.Progress.GetLastFailure().GetResetsAt().AsTime().Equal(f.GetResetsAt().AsTime()) ||
		row.Progress.GetLastFailure().GetResetSource() != sessionv1.ResetSource_RESET_SOURCE_AGENT {
		t.Fatalf("stored: %v %v", row, err)
	}
	if s.QuotaResumeAt != nil {
		t.Fatalf("a resume scheduled with the policy off: %v", s.QuotaResumeAt)
	}

	// The week's window is used up, the agent says nothing: that window's reset.
	week := time.Now().Add(72 * time.Hour).Truncate(time.Second)
	n.mu.Lock()
	if n.agentUsage == nil {
		n.agentUsage = agentUsages{}
	}
	n.agentUsage["fake"] = &machinev1.ClaudeUsage{Windows: []*machinev1.UsageWindow{
		{Key: "five_hour", Utilization: 40, ResetsAt: timestamppb.New(time.Now().Add(time.Hour))},
		{Key: "seven_day", Utilization: 100, ResetsAt: timestamppb.New(week)},
	}}
	n.mu.Unlock()
	// With the owner's policy on, the machine schedules the resume.
	if _, err := n.SetQuotaRecoveryPolicy(&machinev1.SetQuotaRecoveryPolicyRequest{Policy: &machinev1.QuotaRecoveryPolicy{Agent: "fake", AutoResumeOnReset: true}}); err != nil {
		t.Fatal(err)
	}
	id = h.start("fail you've hit your limit")
	s = h.wait(id, idle)
	if f := s.Progress.GetLastFailure(); !f.GetResetsAt().AsTime().Equal(week) || f.GetResetSource() != sessionv1.ResetSource_RESET_SOURCE_USAGE_WINDOW {
		t.Fatalf("failure: %v", f)
	}
	waitFor(t, "the scheduled resume on the session", func() bool {
		s, _ = h.s.Get(h.p, id)
		return s.QuotaResumeAt != nil
	})
	if at := s.QuotaResumeAt.AsTime(); at.Before(week) || at.After(week.Add(time.Minute)) {
		t.Fatalf("resumes at %v, the week resets at %v", at, week)
	}
	// Listed so too.
	list, _, err := h.s.List(h.p, &sessionv1.ListSessionsRequest{})
	if err != nil {
		t.Fatal(err)
	}
	for _, x := range list {
		if x.SessionId == id && x.QuotaResumeAt == nil {
			t.Fatal("listed without its scheduled resume")
		}
	}
	// A message drops it.
	h.send(id, "say by hand")
	h.wait(id, idle)
	if s, _ = h.s.Get(h.p, id); s.QuotaResumeAt != nil {
		t.Fatalf("still scheduled after a message: %v", s.QuotaResumeAt)
	}
}

// 工单 #293 #4: a turn waiting to retry after a rate limit says when it
// retries.
func TestRateLimitRetrySaysWhen(t *testing.T) {
	h := newHarness(t, retryLimits(time.Minute))
	id := h.start("fail-times 1 " + capacity + "\nsay done")
	before := time.Now()
	h.waitRetry(id)
	var f *sessionv1.Failure
	for _, e := range h.events(id) {
		if x := e.GetError(); x != nil && strings.Contains(x.Message, "retrying in") {
			f = x.Failure
		}
	}
	if f.GetResetSource() != sessionv1.ResetSource_RESET_SOURCE_RETRY {
		t.Fatalf("retry note's failure: %v", f)
	}
	if at := f.GetResetsAt().AsTime(); at.Before(before.Add(time.Minute).Add(-time.Second)) || at.After(time.Now().Add(time.Minute)) {
		t.Fatalf("retries at %v, a minute after %v", at, before)
	}
	if _, err := h.s.Interrupt(context.Background(), h.p, id); err != nil {
		t.Fatal(err)
	}
	// The stopped turn's snapshot is written into the repo before it is
	// idle: the test ends after that, not while git still writes in the
	// folder its cleanup removes (工单 #299).
	h.wait(id, idle)
}
