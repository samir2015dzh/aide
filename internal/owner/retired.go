package owner

import (
	"context"

	"connectrpc.com/connect"

	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
)

// The team workflow canvas (#260) and the Chancellor tickets (#261) were
// retired by #270. Their RPCs stay in local.proto, marked deprecated,
// because the contract only grows (buf breaking against main); an app that
// still calls one is told plainly that it no longer exists.

func retiredRPC(name string) error {
	return connect.NewError(connect.CodeUnimplemented, errRetired(name))
}

type retiredError string

func errRetired(name string) error { return retiredError(name) }

func (e retiredError) Error() string { return string(e) + " was retired by #270" }

func (l *localService) ListWorkflows(context.Context, *localv1.ListWorkflowsRequest) (*localv1.ListWorkflowsResponse, error) {
	return nil, retiredRPC("ListWorkflows")
}

func (l *localService) GetWorkflow(context.Context, *localv1.GetWorkflowRequest) (*localv1.Workflow, error) {
	return nil, retiredRPC("GetWorkflow")
}

func (l *localService) SaveWorkflow(context.Context, *localv1.SaveWorkflowRequest) (*localv1.Workflow, error) {
	return nil, retiredRPC("SaveWorkflow")
}

func (l *localService) DeleteWorkflow(context.Context, *localv1.DeleteWorkflowRequest) (*localv1.DeleteWorkflowResponse, error) {
	return nil, retiredRPC("DeleteWorkflow")
}

func (l *localService) StartWorkflowRun(context.Context, *localv1.StartWorkflowRunRequest) (*localv1.WorkflowRun, error) {
	return nil, retiredRPC("StartWorkflowRun")
}

func (l *localService) StopWorkflowRun(context.Context, *localv1.StopWorkflowRunRequest) (*localv1.WorkflowRun, error) {
	return nil, retiredRPC("StopWorkflowRun")
}

func (l *localService) ListWorkflowRuns(context.Context, *localv1.ListWorkflowRunsRequest) (*localv1.ListWorkflowRunsResponse, error) {
	return nil, retiredRPC("ListWorkflowRuns")
}

func (l *localService) SetWorkflowWatch(context.Context, *localv1.SetWorkflowWatchRequest) (*localv1.Workflow, error) {
	return nil, retiredRPC("SetWorkflowWatch")
}

func (l *localService) CheckWorkflowPermissions(context.Context, *localv1.CheckWorkflowPermissionsRequest) (*localv1.CheckWorkflowPermissionsResponse, error) {
	return nil, retiredRPC("CheckWorkflowPermissions")
}

func (l *localService) AssistWorkflowEdit(context.Context, *localv1.AssistWorkflowEditRequest) (*localv1.AssistWorkflowEditResponse, error) {
	return nil, retiredRPC("AssistWorkflowEdit")
}

func (l *localService) GetChancellor(context.Context, *localv1.GetChancellorRequest) (*localv1.GetChancellorResponse, error) {
	return nil, retiredRPC("GetChancellor")
}

func (l *localService) SaveChancellorConfig(context.Context, *localv1.SaveChancellorConfigRequest) (*localv1.ChancellorConfig, error) {
	return nil, retiredRPC("SaveChancellorConfig")
}

func (l *localService) StartChancellorGoal(context.Context, *localv1.StartChancellorGoalRequest) (*localv1.StartChancellorGoalResponse, error) {
	return nil, retiredRPC("StartChancellorGoal")
}

func (l *localService) ListChancellorTickets(context.Context, *localv1.ListChancellorTicketsRequest) (*localv1.ListChancellorTicketsResponse, error) {
	return nil, retiredRPC("ListChancellorTickets")
}

func (l *localService) CreateChancellorTicket(context.Context, *localv1.CreateChancellorTicketRequest) (*localv1.ChancellorTicket, error) {
	return nil, retiredRPC("CreateChancellorTicket")
}

func (l *localService) ApproveChancellorTicket(context.Context, *localv1.ApproveChancellorTicketRequest) (*localv1.ChancellorTicket, error) {
	return nil, retiredRPC("ApproveChancellorTicket")
}

func (l *localService) UpdateChancellorTicket(context.Context, *localv1.UpdateChancellorTicketRequest) (*localv1.ChancellorTicket, error) {
	return nil, retiredRPC("UpdateChancellorTicket")
}

func (l *localService) InjectChancellorContext(context.Context, *localv1.InjectChancellorContextRequest) (*localv1.ChancellorGoal, error) {
	return nil, retiredRPC("InjectChancellorContext")
}
