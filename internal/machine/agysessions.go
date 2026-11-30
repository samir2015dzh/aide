package machine

import (
	"context"
	"errors"
	"os"

	"connectrpc.com/connect"

	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/agyapp"
	"github.com/samir2015dzh/aide/internal/shellenv"
)

// The conversations the Antigravity app keeps here (工单 #184;
// docs/antigravity-sessions.md), beside the sessions Aide started with
// Antigravity, which are the ACP server's and kept apart. Owner only,
// read only.

func (s *adminService) ListAntigravitySessions(ctx context.Context, _ *machinev1.ListAntigravitySessionsRequest) (*machinev1.ListAntigravitySessionsResponse, error) {
	if principalFrom(ctx).Kind != PrincipalOwner {
		return nil, connect.NewError(connect.CodePermissionDenied, errors.New("owner only"))
	}
	return s.n.AntigravitySessions(), nil
}

func (s *adminService) ReadAntigravitySession(ctx context.Context, req *machinev1.ReadAntigravitySessionRequest) (*machinev1.ReadAntigravitySessionResponse, error) {
	if principalFrom(ctx).Kind != PrincipalOwner {
		return nil, connect.NewError(connect.CodePermissionDenied, errors.New("owner only"))
	}
	return s.n.ReadAntigravitySession(req)
}

// agyFolder is the app's folder here, if it has one.
func agyFolder() string {
	dir := agyapp.FolderFor(shellenv.Environ())
	if st, err := os.Stat(dir); dir == "" || err != nil || !st.IsDir() {
		return ""
	}
	return dir
}

// AntigravitySessions lists the app's conversations here, and its folder
// ("" when this machine has none).
func (n *Machine) AntigravitySessions() *machinev1.ListAntigravitySessionsResponse {
	dir := agyFolder()
	if dir == "" {
		return &machinev1.ListAntigravitySessionsResponse{}
	}
	return &machinev1.ListAntigravitySessionsResponse{Sessions: agyapp.List(dir), Folder: dir}
}

// ReadAntigravitySession reads one and pages through its conversation as
// ListEvents does.
func (n *Machine) ReadAntigravitySession(req *machinev1.ReadAntigravitySessionRequest) (*machinev1.ReadAntigravitySessionResponse, error) {
	if req.AfterSeq > 0 && req.BeforeSeq > 0 {
		return nil, cerr(connect.CodeInvalidArgument, "give after_seq or before_seq, not both")
	}
	limit := int(req.Limit)
	switch {
	case limit == 0:
		limit = 50
	case limit > 1000:
		return nil, cerr(connect.CodeInvalidArgument, "at most 1000 events per page")
	}
	dir := agyFolder()
	if dir == "" {
		return nil, cerr(connect.CodeNotFound, "the Antigravity app keeps no conversations on this machine")
	}
	s, evs, err := agyapp.Read(dir, req.SessionId)
	if errors.Is(err, agyapp.ErrNoSession) {
		return nil, cerr(connect.CodeNotFound, "the Antigravity app has no conversation %q here", req.SessionId)
	}
	if err != nil {
		return nil, err
	}
	res := &machinev1.ReadAntigravitySessionResponse{Session: s}
	res.Events, res.HasMoreBefore, res.HasMoreAfter = eventPage(evs, req.AfterSeq, req.BeforeSeq, limit)
	if req.View == sessionv1.EventView_EVENT_VIEW_BASIC {
		for i, e := range res.Events {
			res.Events[i] = BasicEvent(e)
		}
	}
	return res, nil
}
