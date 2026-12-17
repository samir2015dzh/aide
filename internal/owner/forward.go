package owner

import (
	"cmp"
	"context"
	"fmt"
	"path/filepath"
	"slices"
	"strings"

	"connectrpc.com/connect"

	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	relayv1 "github.com/samir2015dzh/aide/gen/go/aide/relay/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

// ForwardSessionMessage forwards a message (and optional attachments) from one session
// to another session on the same or a different machine strictly over the relay,
// attaching explicit source attribution and optional expect_reply control (工单 #263).
func (o *Owner) ForwardSessionMessage(ctx context.Context, req *localv1.ForwardSessionMessageRequest) (*localv1.ForwardSessionMessageResponse, error) {
	if req == nil {
		return nil, connect.NewError(connect.CodeInvalidArgument, fmt.Errorf("request required"))
	}
	srcID := strings.TrimSpace(req.SourceSessionId)
	dstID := strings.TrimSpace(req.TargetSessionId)
	if srcID == "" || dstID == "" {
		return nil, connect.NewError(connect.CodeInvalidArgument, fmt.Errorf("source_session_id and target_session_id are required"))
	}
	srcSess, err := o.getSession(ctx, srcID)
	if err != nil {
		return nil, fmt.Errorf("source session %s: %w", srcID, err)
	}
	srcMachineName := srcSess.MachineId
	if machines, err := o.ListMachines(ctx); err == nil {
		for _, m := range machines {
			if m.MachineId == srcSess.MachineId && m.MachineName != "" {
				srcMachineName = m.MachineName
				break
			}
		}
	}

	text := strings.TrimSpace(req.Text)
	var attRefs []*sessionv1.AttachmentInfo
	sourceAuthor := srcSess.Agent
	if req.SourceEventSeq > 0 {
		evsRes, err := o.ListSessionEvents(ctx, &sessionv1.ListEventsRequest{
			SessionId: srcID,
			AfterSeq:  req.SourceEventSeq - 1,
			Limit:     5,
		})
		if err == nil {
			for _, ev := range evsRes.GetEvents() {
				if ev.Seq != req.SourceEventSeq {
					continue
				}
				if u := ev.GetUserMessage(); u != nil {
					if text == "" {
						text = strings.TrimSpace(u.Text)
					}
					sourceAuthor = "owner"
					attRefs = append(attRefs, u.Attachments...)
				} else if a := ev.GetAgentMessage(); a != nil {
					if text == "" {
						text = strings.TrimSpace(a.Text)
					}
					sourceAuthor = srcSess.Agent
				} else if tc := ev.GetTurnCompleted(); tc != nil {
					if text == "" {
						text = strings.TrimSpace(tc.Result)
					}
					sourceAuthor = srcSess.Agent
				}
				break
			}
		}
	}
	if text == "" && len(attRefs) == 0 {
		return nil, connect.NewError(connect.CodeInvalidArgument, fmt.Errorf("nothing to forward: message text is empty"))
	}

	var atts []*sessionv1.Attachment
	if req.IncludeAttachments && len(attRefs) > 0 {
		for _, ref := range attRefs {
			if ref == nil || (ref.Sha256 == "" && ref.Path == "") {
				continue
			}
			got, rerr := o.ReadAttachment(ctx, &sessionv1.ReadAttachmentRequest{
				SessionId: srcID,
				Sha256:    ref.Sha256,
				Path:      ref.Path,
			})
			if rerr != nil { // said before anything goes, not forwarded without it (工单 #297)
				return nil, connect.NewError(connect.CodeOf(rerr), fmt.Errorf("attachment %q can't be read: %w", cmp.Or(ref.Name, ref.Sha256, ref.Path), rerr))
			}
			atts = append(atts, &sessionv1.Attachment{
				Name:      cmp.Or(got.Name, ref.Name),
				MediaType: cmp.Or(got.MediaType, ref.MediaType),
				Data:      got.Data,
			})
		}
	}

	finalText := text
	if note := strings.TrimSpace(req.Note); note != "" {
		if finalText != "" {
			finalText = note + "\n\n" + finalText
		} else {
			finalText = note
		}
	}

	expectReply := req.ExpectReply
	fwd := &sessionv1.ForwardedInfo{
		SourceSessionId:    srcID,
		SourceSessionTitle: srcSess.Title,
		SourceMachineId:    srcSess.MachineId,
		SourceMachineName:  srcMachineName,
		SourceEventSeq:     req.SourceEventSeq,
		SourceAuthor:       sourceAuthor,
		ExpectReply:        expectReply,
	}
	sendReq := &sessionv1.SendMessageRequest{
		SessionId:   dstID,
		Text:        finalText,
		Attachments: atts,
		Forwarded:   fwd,
		ExpectReply: &expectReply,
	}

	var target *sessionv1.Session
	if l := o.localSession(dstID); l != nil {
		target, err = l.SendWithRequest(ctx, sendReq)
	} else {
		n, merr := o.sessionMachine(ctx, dstID)
		if merr != nil {
			return nil, merr
		}
		res, serr := n.Session.SendMessage(ctx, sendReq)
		if serr != nil {
			return nil, serr
		}
		target, err = o.written(dstID)(res.Session, nil)
	}
	if err != nil {
		return nil, err
	}
	return &localv1.ForwardSessionMessageResponse{
		TargetSession:   target,
		ForwardedText:   finalText,
		AttachmentCount: uint32(len(atts)),
	}, nil
}

// enrichFoldersWithOccupancy annotates each returned Folder with used_by labels showing
// which Bots / Saved Agents / active sessions already use that directory (工单 #263).
func (o *Owner) enrichFoldersWithOccupancy(ctx context.Context, machineID string, res *machinev1.ListFoldersResponse) {
	if res == nil || len(res.Folders) == 0 {
		return
	}
	pathToProject := map[string]string{}
	projectToPath := map[string]string{}
	byPath := map[string][]string{}
	addUser := func(p, label string) {
		p = filepath.Clean(strings.TrimSpace(p))
		label = strings.TrimSpace(label)
		if p == "" || p == "." || label == "" {
			return
		}
		if !slices.Contains(byPath[p], label) {
			byPath[p] = append(byPath[p], label)
		}
	}

	if projs, err := o.ListProjects(ctx, machineID); err == nil {
		for _, pr := range projs.GetProjects() {
			if pr.Path == "" {
				continue
			}
			clean := filepath.Clean(pr.Path)
			pathToProject[clean] = pr.ProjectId
			projectToPath[pr.ProjectId] = clean
			for _, ag := range pr.Agents {
				addUser(clean, ag)
			}
		}
	}
	if sess, err := o.ListSessions(ctx, &localv1.ListSessionsRequest{MachineId: machineID, Limit: 80}); err == nil {
		for _, s := range sess.GetSessions() {
			if s.Status == sessionv1.SessionStatus_SESSION_STATUS_ARCHIVED {
				continue
			}
			if p := projectToPath[s.ProjectId]; p != "" && s.Agent != "" {
				addUser(p, s.Agent)
			}
		}
	}
	if c, _, err := o.control(ctx); err == nil && c != nil {
		if personas, perr := c.ListPersonas(ctx, &relayv1.ListPersonasRequest{}); perr == nil {
			for _, p := range personas.GetPersonas() {
				if p.MachineId != machineID {
					continue
				}
				label := cmp.Or(p.Name, p.Agent)
				if p.DefaultWorkspace != "" {
					addUser(p.DefaultWorkspace, label)
				}
				if p.ProjectId != "" {
					if fp := projectToPath[p.ProjectId]; fp != "" {
						addUser(fp, label)
					}
				}
			}
		}
	}

	for _, f := range res.Folders {
		clean := filepath.Clean(f.Path)
		if users := byPath[clean]; len(users) > 0 {
			slices.Sort(users)
			f.UsedBy = users
		}
	}
	_ = pathToProject
}
