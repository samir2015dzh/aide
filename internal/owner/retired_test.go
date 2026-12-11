package owner

import (
	"context"
	"testing"

	"connectrpc.com/connect"

	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
)

// The RPCs kept in the contract for the pages #270 retired answer
// Unimplemented, without touching the owner.
func TestRetiredRPCsAnswerUnimplemented(t *testing.T) {
	l := &localService{}
	ctx := context.Background()
	for name, call := range map[string]func() error{
		"ListWorkflows":    func() error { _, err := l.ListWorkflows(ctx, &localv1.ListWorkflowsRequest{}); return err },
		"GetWorkflow":      func() error { _, err := l.GetWorkflow(ctx, &localv1.GetWorkflowRequest{}); return err },
		"SaveWorkflow":     func() error { _, err := l.SaveWorkflow(ctx, &localv1.SaveWorkflowRequest{}); return err },
		"DeleteWorkflow":   func() error { _, err := l.DeleteWorkflow(ctx, &localv1.DeleteWorkflowRequest{}); return err },
		"StartWorkflowRun": func() error { _, err := l.StartWorkflowRun(ctx, &localv1.StartWorkflowRunRequest{}); return err },
		"StopWorkflowRun":  func() error { _, err := l.StopWorkflowRun(ctx, &localv1.StopWorkflowRunRequest{}); return err },
		"ListWorkflowRuns": func() error { _, err := l.ListWorkflowRuns(ctx, &localv1.ListWorkflowRunsRequest{}); return err },
		"SetWorkflowWatch": func() error { _, err := l.SetWorkflowWatch(ctx, &localv1.SetWorkflowWatchRequest{}); return err },
		"CheckWorkflowPermissions": func() error {
			_, err := l.CheckWorkflowPermissions(ctx, &localv1.CheckWorkflowPermissionsRequest{})
			return err
		},
		"AssistWorkflowEdit": func() error { _, err := l.AssistWorkflowEdit(ctx, &localv1.AssistWorkflowEditRequest{}); return err },
		"GetChancellor":      func() error { _, err := l.GetChancellor(ctx, &localv1.GetChancellorRequest{}); return err },
		"SaveChancellorConfig": func() error {
			_, err := l.SaveChancellorConfig(ctx, &localv1.SaveChancellorConfigRequest{})
			return err
		},
		"StartChancellorGoal": func() error { _, err := l.StartChancellorGoal(ctx, &localv1.StartChancellorGoalRequest{}); return err },
		"ListChancellorTickets": func() error {
			_, err := l.ListChancellorTickets(ctx, &localv1.ListChancellorTicketsRequest{})
			return err
		},
		"CreateChancellorTicket": func() error {
			_, err := l.CreateChancellorTicket(ctx, &localv1.CreateChancellorTicketRequest{})
			return err
		},
		"ApproveChancellorTicket": func() error {
			_, err := l.ApproveChancellorTicket(ctx, &localv1.ApproveChancellorTicketRequest{})
			return err
		},
		"UpdateChancellorTicket": func() error {
			_, err := l.UpdateChancellorTicket(ctx, &localv1.UpdateChancellorTicketRequest{})
			return err
		},
		"InjectChancellorContext": func() error {
			_, err := l.InjectChancellorContext(ctx, &localv1.InjectChancellorContextRequest{})
			return err
		},
	} {
		if code := connect.CodeOf(call()); code != connect.CodeUnimplemented {
			t.Errorf("%s: code %v, want Unimplemented", name, code)
		}
	}
}
