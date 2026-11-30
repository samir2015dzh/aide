package machine

import (
	"cmp"
	"time"

	"google.golang.org/protobuf/types/known/timestamppb"

	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	"github.com/samir2015dzh/aide/internal/provider"
)

// An agent's state does not follow one check alone (工单 #201). A check
// that got no answer in time (an ACP server's cold start is 15–20 s on a
// busy machine, its check's bound was 20 s) said nothing of whether the
// agent works, yet it showed the agent unavailable and refused its
// sessions until the next check answered: "can't run" one minute, fine the
// next, and nothing in the log. Now:
//
//   - a check with no answer (ProblemTimedOut) is held while the agent
//     worked at its last check: it shows as before, with the failure, until
//     failsToShow in a row;
//   - one with evidence (it ended before answering, printed why, is gone,
//     lacks its runtime, the machine is out of processes) shows at once;
//   - an answer shows at once: it is the agent answering ACP's initialize,
//     what a session's start does first, so evidence that it runs (and the
//     failures in a row start again from none);
//   - each failed check and each change of what shows is logged, with why;
//   - the last failure (why, when, how many in a row) goes with the agent's
//     status (AgentStatus.last_failure), so "can't run" says what it rests
//     on, as a sign-in does (工单 #180-B).

// failsToShow is how many checks in a row with no answer show an agent that
// worked as not answering.
const failsToShow = 3

// checkRun is the checks of an agent that failed in a row, for the account
// they ran under (key, accountKey).
type checkRun struct {
	key     string
	fails   int
	at      time.Time
	why     string
	problem provider.Problem
}

// steadied is what shows of agent's check that found info, for c's
// account: info, or what showed before while a failure is held. onPurpose:
// the owner asked for the check (only logged).
func (n *Machine) steadied(c accountCheck, info provider.Info, onPurpose bool) provider.Info {
	name := c.agent
	now := time.Now()
	n.mu.Lock()
	defer n.mu.Unlock()
	if n.runs == nil {
		n.runs = map[string]*checkRun{}
	}
	r := n.runs[name]
	if r == nil || r.key != c.key {
		r = &checkRun{key: c.key}
		n.runs[name] = r
	}
	prev, had := n.infos[name]
	if info.Available {
		switch {
		case had && !prev.Available && prev.Problem != provider.ProblemNone:
			n.log.Info("agent status changed", "agent", name, "available", true, "was", problemKey(prev.Problem), "was_why", prev.Detail,
				"failed_in_a_row", r.fails, "on_purpose", onPurpose, "version", info.Version)
		case r.fails > 0:
			n.log.Info("agent answered its check again", "agent", name, "failed_in_a_row", r.fails, "on_purpose", onPurpose)
		}
		r.fails, r.why, r.problem, r.at = 0, "", provider.ProblemNone, time.Time{}
		return info
	}
	if info.Problem == provider.ProblemNotFound && (!had || prev.Problem == provider.ProblemNotFound) {
		return info // not installed, as before: no failure of a check
	}
	why := cmp.Or(info.Detail, problemKey(info.Problem))
	r.fails, r.at, r.why, r.problem = r.fails+1, now, why, info.Problem
	soft := info.Problem == provider.ProblemTimedOut
	if had && prev.Available && soft && r.fails < failsToShow {
		n.log.Warn("agent check failed; still shown as it was", "agent", name, "problem", problemKey(info.Problem), "why", why,
			"failed_in_a_row", r.fails, "shows_after", failsToShow, "on_purpose", onPurpose)
		return prev
	}
	switch {
	case had && prev.Available:
		reason := "evidence"
		if soft {
			reason = "no answer in a row"
		}
		n.log.Warn("agent status changed", "agent", name, "available", false, "problem", problemKey(info.Problem), "why", why,
			"failed_in_a_row", r.fails, "because", reason, "on_purpose", onPurpose)
	case !had || prev.Problem != info.Problem || prev.Detail != info.Detail:
		n.log.Warn("agent check failed", "agent", name, "problem", problemKey(info.Problem), "why", why,
			"failed_in_a_row", r.fails, "on_purpose", onPurpose)
	}
	return info
}

// checkFailureLocked is the last failed check of agent while it counts (no
// check has answered since); nil otherwise. n.mu is held.
func (n *Machine) checkFailureLocked(agent string) *machinev1.AgentCheckFailure {
	r := n.runs[agent]
	if r == nil || r.fails == 0 {
		return nil
	}
	return &machinev1.AgentCheckFailure{Reason: r.why, At: timestamppb.New(r.at), InARow: uint32(r.fails),
		Problem: machinev1.AgentProblem(r.problem), Held: n.infos[agent].Available}
}

// problemKey is p as the log and the status name it ("timed_out").
func problemKey(p provider.Problem) string {
	switch p {
	case provider.ProblemNone:
		return "none"
	case provider.ProblemNotFound:
		return "not_found"
	case provider.ProblemAppWithoutCLI:
		return "app_without_cli"
	case provider.ProblemNoProcesses:
		return "no_processes"
	case provider.ProblemTimedOut:
		return "timed_out"
	case provider.ProblemMissingRuntime:
		return "missing_runtime"
	default:
		return "failed"
	}
}
