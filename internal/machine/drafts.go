package machine

import (
	"time"

	"connectrpc.com/connect"
	"google.golang.org/protobuf/types/known/timestamppb"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

// The owner's draft of a session's next message, kept with the session so
// every device of the owner's goes on with it (工单 #296, after Happy
// 2.0's synced drafts): text only (files stay on the device they were
// added on), of the owner's own sessions. Devices write it a moment after
// the typing stops, not with every key; each keeps what it wrote or took
// last, and takes a later one only while it has nothing unwritten of its
// own (packages/core drafts.ts followDraft): the last write wins, never
// over words being typed.

// maxDraft is the most a kept draft holds, in bytes.
const maxDraft = 64 << 10

// draftMeta is a session's draft as sessionMeta keeps it. At is when it was
// kept, later for each write; Text "" once it went or was cleared.
type draftMeta struct {
	Text string    `json:"text,omitempty"`
	At   time.Time `json:"at"`
}

func (d *draftMeta) proto() *sessionv1.SessionDraft {
	if d == nil {
		return nil
	}
	return &sessionv1.SessionDraft{Text: d.Text, UpdatedAt: timestamppb.New(d.At)}
}

// SetDraft keeps the words the owner is writing to a session
// (SessionService.SetSessionDraft).
func (s *Sessions) SetDraft(p *Principal, req *sessionv1.SetSessionDraftRequest) (*sessionv1.Session, error) {
	if p.Kind != PrincipalOwner {
		return nil, cerr(connect.CodePermissionDenied, "only the owner's devices keep the owner's drafts")
	}
	if len(req.Text) > maxDraft {
		return nil, cerr(connect.CodeInvalidArgument, "a draft is kept up to %d bytes", maxDraft)
	}
	l, r, err := s.find(p, req.SessionId, true)
	if err != nil {
		return nil, err
	}
	if l == nil || r.Status == sessionv1.SessionStatus_SESSION_STATUS_ARCHIVED {
		return nil, cerr(connect.CodeFailedPrecondition, "session %s is archived (read-only); unarchive it first", req.SessionId)
	}
	s.editMeta(req.SessionId, func(m *sessionMeta) bool {
		if m.Draft != nil && m.Draft.Text == req.Text || m.Draft == nil && req.Text == "" {
			return false
		}
		at := time.Now().UTC().Truncate(time.Millisecond)
		if m.Draft != nil && !at.After(m.Draft.At) {
			at = m.Draft.At.Add(time.Millisecond) // a later write reads later, whatever the clock did
		}
		m.Draft = &draftMeta{Text: req.Text, At: at}
		return true
	})
	return s.Get(p, req.SessionId)
}

// ownersOnly is sess as p reads it: the owner's draft is the owner's alone.
func ownersOnly(p *Principal, sess *sessionv1.Session) *sessionv1.Session {
	if sess != nil && sess.Draft != nil && p.Kind != PrincipalOwner {
		sess.Draft = nil
	}
	return sess
}
