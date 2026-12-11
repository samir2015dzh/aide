package machine

import (
	"os"
	"path"
	"path/filepath"
	"slices"
	"strings"
	"time"

	"connectrpc.com/connect"
	"google.golang.org/protobuf/types/known/timestamppb"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

// A session's expected outputs (工单 #274): files its starter says it
// leaves in its workspace. At each turn's end the machine checks they are
// there and keeps what it found with the session (Session.output_check),
// and the turn's receipt carries it (news.go). Only whether each exists is
// checked, never what it says; a missing one changes nothing else.

const (
	maxExpectedOutputs   = 50
	maxExpectedOutputLen = 1024
)

// outputCheckMeta is the last check, as kept in the session's metadata:
// what was missing (none: all there), at which turn's end, and when.
type outputCheckMeta struct {
	Missing []string  `json:"missing,omitempty"`
	Turn    uint32    `json:"turn,omitempty"`
	At      time.Time `json:"at,omitzero"`
}

// expectedOutputs checks the paths a start declares: relative to the
// workspace, within it, at most maxExpectedOutputs; returned cleaned
// (slash-separated), in order, without repeats.
func expectedOutputs(raw []string) ([]string, error) {
	var out []string
	for _, p := range raw {
		p = strings.TrimSpace(p)
		if p == "" {
			continue
		}
		if len(p) > maxExpectedOutputLen {
			return nil, cerr(connect.CodeInvalidArgument, "expected output %.40q… is longer than %d bytes", p, maxExpectedOutputLen)
		}
		s := filepath.ToSlash(p)
		if path.IsAbs(s) || filepath.IsAbs(p) || filepath.VolumeName(p) != "" {
			return nil, cerr(connect.CodeInvalidArgument, "expected output %q must be a path relative to the session's workspace", p)
		}
		s = path.Clean(s)
		if s == "." || s == ".." || strings.HasPrefix(s, "../") {
			return nil, cerr(connect.CodeInvalidArgument, "expected output %q must be a file inside the session's workspace", p)
		}
		if !slices.Contains(out, s) {
			out = append(out, s)
		}
	}
	if len(out) > maxExpectedOutputs {
		return nil, cerr(connect.CodeInvalidArgument, "at most %d expected outputs (got %d)", maxExpectedOutputs, len(out))
	}
	return out, nil
}

// missingOutputs are those of expected not in dir; all of them when there
// is no dir (the session never got a workspace).
func missingOutputs(dir string, expected []string) []string {
	var missing []string
	for _, p := range expected {
		if dir == "" {
			missing = append(missing, p)
			continue
		}
		if _, err := os.Stat(filepath.Join(dir, filepath.FromSlash(p))); err != nil {
			missing = append(missing, p)
		}
	}
	return missing
}

// outputCheckProto is a kept check as the API shows it; nil for none.
func outputCheckProto(expected []string, c *outputCheckMeta) *sessionv1.OutputCheck {
	if len(expected) == 0 || c == nil {
		return nil
	}
	oc := &sessionv1.OutputCheck{State: sessionv1.OutputCheck_STATE_COMPLETE, Expected: slices.Clone(expected),
		Missing: slices.Clone(c.Missing), Turn: c.Turn}
	if !c.At.IsZero() {
		oc.CheckedAt = timestamppb.New(c.At)
	}
	if len(c.Missing) > 0 {
		oc.State = sessionv1.OutputCheck_STATE_MISSING
	}
	return oc
}

// checkOutputs checks session id's expected outputs at the end of turn,
// keeps the result with it and says it; nil when it expects none.
func (s *Sessions) checkOutputs(id string, turn uint32) *sessionv1.OutputCheck {
	s.mu.Lock()
	l := s.live[id]
	s.mu.Unlock()
	if l == nil {
		return nil
	}
	l.mu.Lock()
	if !l.row.metaLoaded {
		l.row.meta = s.loadSessionMeta(id)
		l.row.metaLoaded = true
	}
	expected, dir := slices.Clone(l.row.meta.ExpectedOutputs), l.row.Worktree
	l.mu.Unlock()
	if len(expected) == 0 {
		return nil
	}
	c := &outputCheckMeta{Missing: missingOutputs(dir, expected), Turn: turn, At: time.Now()}
	l.mu.Lock()
	l.row.meta.OutputCheck = c
	meta := l.row.meta
	l.mu.Unlock()
	s.saveSessionMeta(id, meta)
	s.changed(id)
	return outputCheckProto(expected, c)
}
