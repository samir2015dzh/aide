package machine

import (
	"time"

	"google.golang.org/protobuf/types/known/timestamppb"

	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

// quotaResetGuess is how long after a quota failure nothing tells of its
// reset is guessed to be: the wait the automatic resume falls back to
// then (nextQuotaResetTime, 工单 #265).
const quotaResetGuess = 15 * time.Minute

// resetOf is when f, a failure recorded at at, can be tried again, and
// where that comes from (工单 #293): the agent's own word (its
// retry_after) first; for a quota, then the reset of the usage window
// used up (u, the agent's usage as last read; the latest, when more than
// one is: all have to reset), else an estimate: the first window to
// reset, else quotaResetGuess. Zero for a failure that is not a quota or
// rate limit, or a rate limit that says nothing.
func resetOf(f *sessionv1.Failure, at time.Time, u *machinev1.ClaudeUsage) (time.Time, sessionv1.ResetSource) {
	kind := f.GetKind()
	if kind != sessionv1.FailureKind_FAILURE_KIND_QUOTA && kind != sessionv1.FailureKind_FAILURE_KIND_RATE_LIMIT {
		return time.Time{}, sessionv1.ResetSource_RESET_SOURCE_UNSPECIFIED
	}
	if s := f.GetRetryAfterSeconds(); s > 0 {
		return at.Add(time.Duration(s) * time.Second), sessionv1.ResetSource_RESET_SOURCE_AGENT
	}
	if kind != sessionv1.FailureKind_FAILURE_KIND_QUOTA {
		return time.Time{}, sessionv1.ResetSource_RESET_SOURCE_UNSPECIFIED
	}
	var first, spent time.Time
	for _, w := range u.GetWindows() {
		r := w.GetResetsAt().AsTime()
		if w.GetResetsAt() == nil || !r.After(at) {
			continue
		}
		if first.IsZero() || r.Before(first) {
			first = r
		}
		if w.GetUtilization() >= 100 && r.After(spent) {
			spent = r
		}
	}
	switch {
	case !spent.IsZero():
		return spent, sessionv1.ResetSource_RESET_SOURCE_USAGE_WINDOW
	case !first.IsZero():
		return first, sessionv1.ResetSource_RESET_SOURCE_ESTIMATE
	}
	return at.Add(quotaResetGuess), sessionv1.ResetSource_RESET_SOURCE_ESTIMATE
}

// stampReset fills in f's resets_at and reset_source (resetOf), with the
// usage the machine last read of agent; a failure that has them keeps
// them.
func (n *Machine) stampReset(agent string, f *sessionv1.Failure, at time.Time) {
	if f == nil || f.ResetsAt != nil {
		return
	}
	n.mu.Lock()
	u := n.agentUsage[agent]
	if agent == "claude" {
		u = n.usage
	}
	n.mu.Unlock()
	if t, src := resetOf(f, at, u); !t.IsZero() {
		f.ResetsAt, f.ResetSource = timestamppb.New(t), src
	}
}

// quotaResumeAt is when session id is resumed after its quota resets
// (scheduleQuotaResume); zero when it is not.
func (n *Machine) quotaResumeAt(id string) time.Time {
	n.qr.mu.Lock()
	defer n.qr.mu.Unlock()
	return n.qr.resumeAt[id]
}

// agent is the session's agent.
func (l *live) agent() string {
	l.mu.Lock()
	defer l.mu.Unlock()
	return l.row.Agent
}
