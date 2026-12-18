package machine

import (
	"cmp"
	"fmt"
	"slices"
	"time"

	"google.golang.org/protobuf/types/known/timestamppb"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/provider"
)

// Work an agent leaves running in the background between turns (工单 #276).
// A local coding agent (Claude Code) runs a background command, a Monitor or
// a subagent on after its turn ended, and begins a turn by itself when it
// ends. That needs its process kept (the janitor keeps one with work in the
// background, provider.Backgrounder, up to Limits.BackgroundProcessTTL), the
// turn it begins to be a turn like any other (running, then finished, its
// news to whoever asked for the last), and the session to show the work it
// waits on, or that the work stopped and will not wake it.

// wakeText is what the agent is told a turn it began by itself was for,
// should the turn have to run again (a fresh process, after a rate limit).
const wakeText = "[Aide] Work you left running in the background ended: %s. Go on with what was left to do after it; if nothing is, say so."

// setBackground records the work ps's agent leaves running in the
// background now.
func (s *Sessions) setBackground(l *live, ps provider.Session, tasks []string) {
	l.mu.Lock()
	if l.sess != ps || slices.Equal(l.row.Background, tasks) {
		l.mu.Unlock()
		return
	}
	ended := len(l.row.Background) > 0 && len(tasks) == 0
	l.row.Background, l.bgProc = nil, ps
	if len(tasks) > 0 {
		l.row.Background = slices.Clone(tasks)
	}
	if ended {
		// Idle again from now, not from the last turn's end: the turn
		// the agent begins for it comes next, and the janitor must not
		// let the process go in between (工单 #299).
		l.idleSince = time.Now()
	}
	l.mu.Unlock()
	s.storeQuietly(l)
}

// wake begins the turn the agent of an idle session began by itself, as
// work it left in the background ended (what). A session with a turn in
// progress has the agent's output in that turn.
func (s *Sessions) wake(l *live, ps provider.Session, what string) {
	l.mu.Lock()
	if l.sess != ps || l.row.Status != sessionv1.SessionStatus_SESSION_STATUS_IDLE || l.continuing != "" {
		l.mu.Unlock()
		return
	}
	now := time.Now()
	l.turn++
	l.turnStarted, l.lastEvent, l.awaitingFirst = now, now, true
	l.row.Progress.TurnStartedAt = timestamppb.New(now)
	l.lastProgress, l.lastErr = now, nil
	// Run again, it is told what it was for; its news goes where the last
	// turn's went.
	l.turnMsg = message{text: fmt.Sprintf(wakeText, cmp.Or(what, "(not said)")), by: l.asker, conv: l.askerConv, quiet: true}
	l.turnTools, l.resumedStart, l.finishing, l.retries = 0, false, false, 0
	turn := l.turn
	changed := s.setStatusLocked(l, sessionv1.SessionStatus_SESSION_STATUS_RUNNING)
	l.mu.Unlock()
	s.log.Info("the agent began a turn by itself: background work ended", "session", l.id, "turn", turn, "what", what)
	if changed {
		s.statusChanged(l, sessionv1.SessionStatus_SESSION_STATUS_RUNNING, "")
	}
	s.emit(l, &sessionv1.SessionEvent{Kind: &sessionv1.SessionEvent_TurnStarted{TurnStarted: &sessionv1.TurnStarted{Turn: turn, Woken: true, WokenBy: what}}})
}

// backgroundStopped, once ps ended: the work it left running in the
// background stopped with it, and will not wake the session. Said in the
// session, unless the session was retired or the machine is closing.
func (s *Sessions) backgroundStopped(l *live, ps provider.Session) {
	l.mu.Lock()
	if l.bgProc != ps {
		l.mu.Unlock()
		return
	}
	tasks, why := l.row.Background, cmp.Or(l.bgStop, "exited")
	l.row.Background, l.bgProc, l.bgStop = nil, nil, ""
	ended := l.ended
	l.mu.Unlock()
	if len(tasks) == 0 || ended || s.closing.Load() {
		return
	}
	s.log.Info("work left in the background stopped with the agent process", "session", l.id, "why", why, "tasks", len(tasks))
	s.emit(l, &sessionv1.SessionEvent{Kind: &sessionv1.SessionEvent_BackgroundStopped{BackgroundStopped: &sessionv1.BackgroundStopped{Tasks: tasks, Reason: why}}})
	s.storeQuietly(l)
}
