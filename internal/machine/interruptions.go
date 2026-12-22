package machine

import (
	"connectrpc.com/connect"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

// What a session's last turn left broken off, put away by the owner (工单
// #306). Which sessions are broken off, and why, the apps work out from
// what the session already says (packages/core interruptions.ts, the
// Android app's Interruptions.kt); the machine keeps only that the owner
// put it away, so every device of theirs agrees, and takes it back as the
// session works again: what breaks off later shows again.

// SetInterruptionDismissed puts away what session req.SessionId's last turn
// left broken off, or brings it back. Not activity: updated_at stays. A
// session at work has nothing to put away, and an archived one is refused.
func (s *Sessions) SetInterruptionDismissed(p *Principal, req *sessionv1.SetInterruptionDismissedRequest) (*sessionv1.Session, error) {
	if p.Kind != PrincipalOwner {
		return nil, cerr(connect.CodePermissionDenied, "only the owner puts away an unfinished session")
	}
	l, _, err := s.find(p, req.SessionId, false)
	if err != nil {
		return nil, err
	}
	if l == nil {
		return nil, cerr(connect.CodeFailedPrecondition, "session %s is archived (read-only); unarchive it first", req.SessionId)
	}
	l.mu.Lock()
	on := req.Dismissed && !turnBusy(l.row.Status)
	changed := s.setDismissedLocked(l, on)
	row := cloneRow(l.row)
	l.mu.Unlock()
	if changed {
		s.changed(l.id)
	}
	return s.toProto(row), nil
}

// setDismissedLocked keeps whether the owner put away what l's last turn
// left broken off, and says whether that changed it; l.mu is held.
func (s *Sessions) setDismissedLocked(l *live, on bool) bool {
	if s.metaOfRow(l.row).InterruptionDismissed == on {
		return false
	}
	if !l.row.metaLoaded {
		l.row.meta, l.row.metaLoaded = s.loadSessionMeta(l.id), true
	}
	l.row.meta.InterruptionDismissed = on
	s.saveSessionMeta(l.id, l.row.meta)
	return true
}
