package machine

import (
	"context"
	"time"

	"connectrpc.com/connect"
	"google.golang.org/protobuf/proto"
	"google.golang.org/protobuf/types/known/timestamppb"

	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

// An automation's run history (工单 #275): every run, as it went (started,
// failed to start, missed, skipped or deferred), and once its session's
// turn ended, how. Kept per automation in the machine's store, newest
// first: the last automationRunsFor, at most automationRunsKept runs,
// whichever is fewer. Before it the machine kept only an automation's last
// run (Automation.last_run) and last session (last_session_id).

const (
	automationRunsPrefix = "automation_runs/"
	automationRunsKept   = 200
	automationRunsFor    = 90 * 24 * time.Hour
)

func automationRunsKey(id string) string { return automationRunsPrefix + id }

// loadRuns reads id's history, newest first.
func (n *Machine) loadRuns(id string) ([]*machinev1.AutomationRun, error) {
	var h machinev1.ListAutomationRunsResponse
	if _, err := n.st.GetProto(automationRunsKey(id), &h); err != nil {
		return nil, err
	}
	return h.Runs, nil
}

// keepRuns keeps id's history, trimmed to what is kept.
func (n *Machine) keepRuns(id string, runs []*machinev1.AutomationRun) error {
	return n.st.SetProto(automationRunsKey(id), &machinev1.ListAutomationRunsResponse{Runs: trimRuns(runs, n.autos.clock())})
}

// trimRuns is runs (newest first) without those past what is kept.
func trimRuns(runs []*machinev1.AutomationRun, now time.Time) []*machinev1.AutomationRun {
	for i, r := range runs {
		if i >= automationRunsKept || r.At != nil && now.Sub(r.At.AsTime()) > automationRunsFor {
			return runs[:i]
		}
	}
	return runs
}

// addRunLocked adds run to id's history; autos.mu is held.
func (n *Machine) addRunLocked(id string, run *machinev1.AutomationRun) {
	runs, err := n.loadRuns(id)
	if err == nil {
		err = n.keepRuns(id, append([]*machinev1.AutomationRun{proto.CloneOf(run)}, runs...))
	}
	if err != nil {
		n.log.Warn("keeping an automation's run", "automation", id, "err", err)
	}
}

// automationRunEnded writes in the history of the automation that started
// session s how its turn ended, e: the newest run of that session still
// open. Later turns of the session (the owner's own) change nothing.
func (n *Machine) automationRunEnded(s noticeSession, e *sessionv1.SessionEvent) {
	if s.createdBy != "owner" && s.asker != "owner" {
		return // an automation's runs are the owner's
	}
	var f *sessionv1.Failure
	switch {
	case e.GetTurnCompleted() != nil:
		f = e.GetTurnCompleted().Failure
	case s.failure != nil:
		f = s.failure
	default:
		f = &sessionv1.Failure{Kind: sessionv1.FailureKind_FAILURE_KIND_AGENT_CRASHED}
	}
	at := e.Ts
	if at == nil {
		at = timestamppb.Now()
	}
	n.autos.mu.Lock()
	defer n.autos.mu.Unlock()
	list, err := n.loadAutomations()
	if err != nil {
		return
	}
	for _, a := range list {
		if a.LastSessionId != s.id && a.TargetSessionId != s.id {
			continue
		}
		runs, err := n.loadRuns(a.AutomationId)
		if err != nil {
			continue
		}
		for _, r := range runs {
			if r.SessionId != s.id || r.EndedAt != nil ||
				r.Outcome != machinev1.AutomationRun_OUTCOME_STARTED && r.Outcome != machinev1.AutomationRun_OUTCOME_DEFERRED {
				continue
			}
			r.EndedAt = at
			if f != nil {
				r.Failure, r.FailureMessage = f.Kind, f.Message
			}
			if err := n.keepRuns(a.AutomationId, runs); err != nil {
				n.log.Warn("keeping an automation's run", "automation", a.AutomationId, "err", err)
			}
			break
		}
	}
}

// AutomationRuns is automation id's run history, newest first; a run whose
// session is no longer here says so.
func (n *Machine) AutomationRuns(id string) (*machinev1.ListAutomationRunsResponse, error) {
	n.autos.mu.Lock()
	list, err := n.loadAutomations()
	var runs []*machinev1.AutomationRun
	if err == nil {
		if findAutomation(list, id) < 0 {
			err = cerr(connect.CodeNotFound, "no automation %q on this machine", id)
		} else {
			runs, err = n.loadRuns(id)
		}
	}
	n.autos.mu.Unlock()
	if err != nil {
		return nil, err
	}
	runs = trimRuns(runs, n.autos.clock())
	gone := map[string]bool{}
	for _, r := range runs {
		if r.SessionId == "" {
			continue
		}
		g, ok := gone[r.SessionId]
		if !ok {
			row, err := n.st.Session(r.SessionId)
			g = err == nil && row == nil
			gone[r.SessionId] = g
		}
		r.SessionGone = g
	}
	return &machinev1.ListAutomationRunsResponse{Runs: runs}, nil
}

func (s *adminService) ListAutomationRuns(ctx context.Context, req *machinev1.ListAutomationRunsRequest) (*machinev1.ListAutomationRunsResponse, error) {
	if err := ownerOnly(ctx); err != nil {
		return nil, err
	}
	return s.n.AutomationRuns(req.AutomationId)
}
