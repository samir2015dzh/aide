package machine

import (
	"cmp"
	"context"
	"errors"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"regexp"
	"slices"
	"strings"
	"time"
	"unicode/utf8"

	"connectrpc.com/connect"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/agyignore"
	"github.com/samir2015dzh/aide/internal/provider/claude"
	"github.com/samir2015dzh/aide/pkg/identity"
)

type sessionService struct{ n *Machine }

func (s *sessionService) StartSession(ctx context.Context, req *sessionv1.StartSessionRequest) (*sessionv1.StartSessionResponse, error) {
	sess, err := s.n.sessions.Start(ctx, principalFrom(ctx), req)
	if err != nil {
		return nil, err
	}
	return &sessionv1.StartSessionResponse{Session: sess}, nil
}

func (s *sessionService) GetSession(ctx context.Context, req *sessionv1.GetSessionRequest) (*sessionv1.Session, error) {
	return s.n.sessions.Get(principalFrom(ctx), req.SessionId)
}

func (s *sessionService) ListSessions(ctx context.Context, req *sessionv1.ListSessionsRequest) (*sessionv1.ListSessionsResponse, error) {
	list, next, err := s.n.sessions.List(principalFrom(ctx), req)
	if err != nil {
		return nil, err
	}
	return &sessionv1.ListSessionsResponse{Sessions: list, Next: next}, nil
}

func (s *sessionService) WatchSessions(ctx context.Context, req *sessionv1.WatchSessionsRequest, stream *connect.ServerStream[sessionv1.WatchSessionsResponse]) error {
	send := stream.Send
	if req.View == sessionv1.SessionView_SESSION_VIEW_BASIC {
		send = func(m *sessionv1.WatchSessionsResponse) error {
			return stream.Send(&sessionv1.WatchSessionsResponse{Sessions: BasicSessions(m.Sessions), DeletedSessionIds: m.DeletedSessionIds})
		}
	}
	return s.n.sessions.Watch(ctx, principalFrom(ctx), send)
}

func (s *sessionService) ReadToolOutput(ctx context.Context, req *sessionv1.ReadToolOutputRequest, stream *connect.ServerStream[sessionv1.ToolOutputChunk]) error {
	return s.n.sessions.ReadToolOutput(principalFrom(ctx), req, stream.Send)
}

func (s *sessionService) SetSessionMode(ctx context.Context, req *sessionv1.SetSessionModeRequest) (*sessionv1.Session, error) {
	return s.n.sessions.SetMode(ctx, principalFrom(ctx), req.SessionId, req.Mode)
}

func (s *sessionService) SetSessionModel(ctx context.Context, req *sessionv1.SetSessionModelRequest) (*sessionv1.Session, error) {
	return s.n.sessions.SetModel(ctx, principalFrom(ctx), req.SessionId, req.Model, req.Effort)
}

func (s *sessionService) ReadAttachment(ctx context.Context, req *sessionv1.ReadAttachmentRequest) (*sessionv1.ReadAttachmentResponse, error) {
	return s.n.sessions.ReadAttachment(principalFrom(ctx), req)
}

func (s *sessionService) StreamEvents(ctx context.Context, req *sessionv1.StreamEventsRequest, stream *connect.ServerStream[sessionv1.SessionEvent]) error {
	return s.n.sessions.Stream(ctx, principalFrom(ctx), req, stream.Send)
}

func (s *sessionService) SendMessage(ctx context.Context, req *sessionv1.SendMessageRequest) (*sessionv1.SendMessageResponse, error) {
	sess, err := s.n.sessions.SendWithRequest(ctx, principalFrom(ctx), req)
	if err != nil {
		return nil, err
	}
	return &sessionv1.SendMessageResponse{Session: sess}, nil
}

func (s *sessionService) ListEvents(ctx context.Context, req *sessionv1.ListEventsRequest) (*sessionv1.ListEventsResponse, error) {
	return s.n.sessions.ListEvents(principalFrom(ctx), req)
}

func (s *sessionService) InterruptSession(ctx context.Context, req *sessionv1.InterruptSessionRequest) (*sessionv1.Session, error) {
	return s.n.sessions.Interrupt(ctx, principalFrom(ctx), req.SessionId)
}

func (s *sessionService) ArchiveSession(ctx context.Context, req *sessionv1.ArchiveSessionRequest) (*sessionv1.Session, error) {
	return s.n.sessions.Archive(ctx, principalFrom(ctx), req.SessionId)
}

func (s *sessionService) UnarchiveSession(ctx context.Context, req *sessionv1.UnarchiveSessionRequest) (*sessionv1.Session, error) {
	return s.n.sessions.Unarchive(ctx, principalFrom(ctx), req.SessionId)
}

func (s *sessionService) DeleteSession(ctx context.Context, req *sessionv1.DeleteSessionRequest) (*sessionv1.DeleteSessionResponse, error) {
	if err := s.n.sessions.Delete(ctx, principalFrom(ctx), req.SessionId); err != nil {
		return nil, err
	}
	return &sessionv1.DeleteSessionResponse{}, nil
}

func (s *sessionService) RenameSession(ctx context.Context, req *sessionv1.RenameSessionRequest) (*sessionv1.Session, error) {
	return s.n.sessions.Rename(ctx, principalFrom(ctx), req.SessionId, req.Title)
}

func (s *sessionService) MarkSessionSeen(ctx context.Context, req *sessionv1.MarkSessionSeenRequest) (*sessionv1.Session, error) {
	return s.n.sessions.MarkSeen(ctx, principalFrom(ctx), req)
}

func (s *sessionService) SetSessionPinned(ctx context.Context, req *sessionv1.SetSessionPinnedRequest) (*sessionv1.Session, error) {
	return s.n.sessions.SetPinned(ctx, principalFrom(ctx), req.SessionId, req.Pinned)
}

func (s *sessionService) SetInterruptionDismissed(ctx context.Context, req *sessionv1.SetInterruptionDismissedRequest) (*sessionv1.Session, error) {
	return s.n.sessions.SetInterruptionDismissed(principalFrom(ctx), req)
}

func (s *sessionService) SetSessionDraft(ctx context.Context, req *sessionv1.SetSessionDraftRequest) (*sessionv1.Session, error) {
	return s.n.sessions.SetDraft(principalFrom(ctx), req)
}

func (s *sessionService) GetDiff(ctx context.Context, req *sessionv1.GetDiffRequest) (*sessionv1.GetDiffResponse, error) {
	return s.n.sessions.Diff(ctx, principalFrom(ctx), req)
}

func (s *sessionService) GetSessionInsights(ctx context.Context, req *sessionv1.GetSessionInsightsRequest) (*sessionv1.SessionInsights, error) {
	return s.n.sessions.Insights(ctx, principalFrom(ctx), req)
}

func (s *sessionService) AnswerQuestion(ctx context.Context, req *sessionv1.AnswerQuestionRequest) (*sessionv1.Session, error) {
	return s.n.sessions.AnswerQuestion(ctx, principalFrom(ctx), req)
}

func (s *sessionService) GetSessionPullRequest(ctx context.Context, req *sessionv1.GetSessionPullRequestRequest) (*sessionv1.SessionPullRequest, error) {
	return s.n.sessions.PullRequest(ctx, principalFrom(ctx), req)
}

func (s *sessionService) PushSession(ctx context.Context, req *sessionv1.PushSessionRequest) (*sessionv1.PushSessionResponse, error) {
	return s.n.sessions.Push(ctx, principalFrom(ctx), req.SessionId)
}

func (s *sessionService) ForkSession(ctx context.Context, req *sessionv1.ForkSessionRequest) (*sessionv1.Session, error) {
	return s.n.sessions.Fork(ctx, principalFrom(ctx), req)
}

func (s *sessionService) RollbackSession(ctx context.Context, req *sessionv1.RollbackSessionRequest) (*sessionv1.Session, error) {
	return s.n.sessions.Rollback(ctx, principalFrom(ctx), req)
}

func (s *sessionService) PreviewRollback(ctx context.Context, req *sessionv1.PreviewRollbackRequest) (*sessionv1.RollbackPreview, error) {
	return s.n.sessions.PreviewRollback(ctx, principalFrom(ctx), req)
}

func (s *sessionService) ListCheckpoints(ctx context.Context, req *sessionv1.ListCheckpointsRequest) (*sessionv1.ListCheckpointsResponse, error) {
	return s.n.sessions.ListCheckpoints(ctx, principalFrom(ctx), req.SessionId)
}

func (s *sessionService) ClearCheckpoints(ctx context.Context, req *sessionv1.ClearCheckpointsRequest) (*sessionv1.ClearCheckpointsResponse, error) {
	return s.n.sessions.ClearCheckpoints(ctx, principalFrom(ctx), req.SessionId, req.KeepLatest)
}

func (s *sessionService) RescueSession(ctx context.Context, req *sessionv1.RescueSessionRequest) (*sessionv1.Session, error) {
	return s.n.sessions.Rescue(ctx, principalFrom(ctx), req)
}

func (s *sessionService) SetSessionAutoAllow(ctx context.Context, req *sessionv1.SetSessionAutoAllowRequest) (*sessionv1.Session, error) {
	return s.n.sessions.SetAutoAllow(ctx, principalFrom(ctx), req.GetSessionId(), req.GetAcpAutoAllow())
}

func (s *sessionService) WarmSessionCache(ctx context.Context, req *sessionv1.WarmSessionCacheRequest) (*sessionv1.Session, error) {
	return s.n.sessions.WarmCache(ctx, principalFrom(ctx), req.GetSessionId())
}

func (s *sessionService) SetSessionAutoWarmup(ctx context.Context, req *sessionv1.SetSessionAutoWarmupRequest) (*sessionv1.Session, error) {
	return s.n.sessions.SetAutoWarmup(ctx, principalFrom(ctx), req.GetSessionId(), req.GetAutoWarmup())
}

func (s *sessionService) GetSessionStats(ctx context.Context, req *sessionv1.GetSessionStatsRequest) (*sessionv1.AntigravitySessionStats, error) {
	return s.n.sessions.SessionStats(ctx, principalFrom(ctx), req.GetSessionId())
}

func (s *sessionService) RestartSession(ctx context.Context, req *sessionv1.RestartSessionRequest) (*sessionv1.RestartSessionResponse, error) {
	return s.n.sessions.Restart(ctx, principalFrom(ctx), req.GetSessionId())
}

func (s *sessionService) HandoffSession(ctx context.Context, req *sessionv1.HandoffSessionRequest) (*sessionv1.HandoffSessionResponse, error) {
	return s.n.sessions.Handoff(ctx, principalFrom(ctx), req)
}

func (s *sessionService) ListAgentTodos(ctx context.Context, req *sessionv1.ListAgentTodosRequest) (*sessionv1.ListAgentTodosResponse, error) {
	return s.n.sessions.ListAgentTodos(principalFrom(ctx), req)
}

func (s *sessionService) UpsertAgentTodo(ctx context.Context, req *sessionv1.UpsertAgentTodoRequest) (*sessionv1.UpsertAgentTodoResponse, error) {
	return s.n.sessions.UpsertAgentTodo(principalFrom(ctx), req)
}

func (s *sessionService) DeleteAgentTodo(ctx context.Context, req *sessionv1.DeleteAgentTodoRequest) (*sessionv1.DeleteAgentTodoResponse, error) {
	if err := s.n.sessions.DeleteAgentTodo(principalFrom(ctx), req.GetTodoId()); err != nil {
		return nil, err
	}
	return &sessionv1.DeleteAgentTodoResponse{}, nil
}

type machineService struct{ n *Machine }

func (s *machineService) GetInfo(ctx context.Context, req *machinev1.GetInfoRequest) (*machinev1.GetInfoResponse, error) {
	// An agent about to pick where to work waits for a fresh check of the
	// coding agents; the owner's devices get what is known (and start the
	// first check), or wait for a new one when the person asked (Check
	// Again).
	switch {
	case req.Recheck && principalFrom(ctx).Kind == PrincipalOwner:
		if agent := strings.TrimSpace(req.GetAgent()); agent != "" {
			if err := s.n.CheckSingleAgentOnPurpose(ctx, agent); err != nil {
				return nil, err
			}
			if req.RescanHidden {
				s.n.rescanHidden()
			}
		} else {
			select {
			case <-s.n.CheckAgentsOnPurpose(): // the owner's Check Again (工单 #112)
				if req.RescanHidden { // the owner rescans on purpose
					s.n.rescanHidden()
				}
			case <-ctx.Done():
			}
		}
	case principalFrom(ctx).Kind == PrincipalClient:
		select {
		case <-s.n.CheckAgents(false, AgentsFresh):
		case <-ctx.Done():
		}
	default:
		s.n.CheckAgents(false, AgentsOnce)
	}
	return &machinev1.GetInfoResponse{MachineId: s.n.machineID, MachineName: s.n.Name(), Status: s.n.statusFor(principalFrom(ctx))}, nil
}

func (s *machineService) Watch(ctx context.Context, req *machinev1.WatchRequest, stream *connect.ServerStream[machinev1.WatchResponse]) error {
	return s.n.Watch(ctx, principalFrom(ctx), req, stream.Send)
}

func (s *machineService) PullWork(ctx context.Context, req *machinev1.PullWorkRequest) (*machinev1.PullWorkResponse, error) {
	return s.n.sessions.PullWork(ctx, principalFrom(ctx), req)
}

func (s *machineService) ListProjects(ctx context.Context, _ *machinev1.ListProjectsRequest) (*machinev1.ListProjectsResponse, error) {
	return s.projects(ctx, principalFrom(ctx), true)
}

// projects lists the projects p may see; with base, each one's base branch
// (a git call per project).
func (s *machineService) projects(ctx context.Context, p *Principal, base bool) (*machinev1.ListProjectsResponse, error) {
	projects, err := s.n.st.Projects()
	if err != nil {
		return nil, err
	}
	active := s.n.sessions.ActiveByProject()
	keeps := folderKeeps(projects)
	merged, err := s.n.st.MergedProjects()
	if err != nil {
		return nil, err
	}
	out := &machinev1.ListProjectsResponse{}
	for _, pr := range projects {
		// The DSH plugin's install project is Aide's own, in no one's list,
		// the owner's included (工单 #283): the install card says it is used.
		if pr.ID == aideBridgeProject || p.Kind == PrincipalClient && !identity.Allows(p.Grant.ProjectIds, pr.ID) {
			continue
		}
		mp := &machinev1.Project{ProjectId: pr.ID, DefaultBaseRef: pr.DefaultBaseRef, Workspace: pr.Workspace,
			Path: pr.Path, Description: pr.Description, ActiveSessions: active[pr.ID], Agents: pr.Agents, Name: pr.Name, DshPreset: pr.DSHPreset,
			AcpAutoAllow: s.n.st.ProjectAutoAllow(pr.ID), HasAntigravityIgnore: agyignore.HasRules(pr.Path), DuplicateOf: keeps[pr.ID],
			MergedProjectIds: merged[pr.ID]}
		if base {
			mp.Base = projectBase(ctx, pr)
		}
		out.Projects = append(out.Projects, mp)
	}
	return out, nil
}

// projectAgents checks the coding agents a project is for: known names
// (built in, or custom ones known), each once, in the order given (none:
// all).
func projectAgents(names []string, known func(string) bool) ([]string, error) {
	var out []string
	for _, a := range names {
		if !slices.Contains(AgentNames(), a) && !known(a) {
			return nil, fmt.Errorf("unknown agent %q (one of: %s)", a, strings.Join(AgentNames(), ", "))
		}
		if !slices.Contains(out, a) {
			out = append(out, a)
		}
	}
	return out, nil
}

// projectWorkspace checks a project directory for a workspace mode; an
// unspecified mode is a worktree for a git repository root and in place
// for any other directory.
func projectWorkspace(ctx context.Context, mode identityv1.Workspace, path string) (identityv1.Workspace, string, error) {
	// "~/app", as a device types it or the repositories found are shown
	// (on Windows also "~\app").
	if home, err := os.UserHomeDir(); err == nil && (path == "~" || strings.HasPrefix(path, "~/") || strings.HasPrefix(path, "~"+string(filepath.Separator))) {
		path = filepath.Join(home, path[1:])
	}
	switch mode {
	case identityv1.Workspace_WORKSPACE_WORKTREE:
		p, err := ValidateRepo(ctx, path)
		if err != nil {
			err = fmt.Errorf("%w (a project without git works in place)", err)
		}
		return mode, p, err
	case identityv1.Workspace_WORKSPACE_IN_PLACE:
		p, err := ValidateDir(path)
		return mode, p, err
	}
	if p, err := ValidateRepo(ctx, path); err == nil {
		return identityv1.Workspace_WORKSPACE_WORKTREE, p, nil
	}
	p, err := ValidateDir(path)
	return identityv1.Workspace_WORKSPACE_IN_PLACE, p, err
}

type adminService struct{ n *Machine }

var projectIDRE = regexp.MustCompile(`^[a-z0-9][a-z0-9._-]{0,63}$`)

// maxDescription is the longest project description, in characters.
const maxDescription = 200

// maxProjectName is the longest name the owner gives a project, in characters.
const maxProjectName = 64

func (s *adminService) ApplyAdminCommand(ctx context.Context, req *machinev1.ApplyAdminCommandRequest) (*machinev1.ApplyAdminCommandResponse, error) {
	if principalFrom(ctx).Kind != PrincipalOwner {
		return nil, connect.NewError(connect.CodePermissionDenied, errors.New("owner only"))
	}
	apply := s.n.ApplyAdminCommand
	if req.Settings != nil {
		apply = func(ctx context.Context, _ *identityv1.Signed) (string, error) {
			return s.n.ApplySettings(ctx, req.Settings)
		}
	}
	msg, err := apply(ctx, req.Command)
	if err != nil {
		return nil, err
	}
	return &machinev1.ApplyAdminCommandResponse{Message: msg}, nil
}

func (s *adminService) PushRevocations(ctx context.Context, req *machinev1.PushRevocationsRequest) (*machinev1.PushRevocationsResponse, error) {
	if principalFrom(ctx).Kind != PrincipalOwner {
		return nil, connect.NewError(connect.CodePermissionDenied, errors.New("owner only"))
	}
	if req.RootChain != nil {
		s.n.acceptRootChain(req.RootChain)
	}
	s.n.applyRevocations(req.Revocations)
	return &machinev1.PushRevocationsResponse{Applied: true}, nil
}

func (s *adminService) ListRepos(ctx context.Context, _ *machinev1.ListReposRequest) (*machinev1.ListReposResponse, error) {
	if principalFrom(ctx).Kind != PrincipalOwner {
		return nil, connect.NewError(connect.CodePermissionDenied, errors.New("owner only"))
	}
	return &machinev1.ListReposResponse{Repos: FindRepos(ctx, s.n.WorkspaceRoots())}, nil
}

func (s *adminService) ListFolders(ctx context.Context, req *machinev1.ListFoldersRequest) (*machinev1.ListFoldersResponse, error) {
	if principalFrom(ctx).Kind != PrincipalOwner {
		return nil, connect.NewError(connect.CodePermissionDenied, errors.New("owner only"))
	}
	return ListFolders(s.n.WorkspaceRoots(), req.Path, req.Hidden)
}

func (s *adminService) StartAgentLogin(ctx context.Context, req *machinev1.StartAgentLoginRequest) (*machinev1.StartAgentLoginResponse, error) {
	if principalFrom(ctx).Kind != PrincipalOwner {
		return nil, connect.NewError(connect.CodePermissionDenied, errors.New("owner only"))
	}
	l, err := s.n.StartAgentLoginTo(req.Agent, req.Account, req.Cancel, req.Code, req.Relogin)
	if err != nil {
		return nil, err
	}
	return &machinev1.StartAgentLoginResponse{Login: l}, nil
}

// ChangeAgentAccount: an account of a coding agent here (工单 #191). Owner
// only: it makes and deletes folders here, and picks whose sign-in the
// agent runs with.
func (s *adminService) ChangeAgentAccount(ctx context.Context, req *machinev1.ChangeAgentAccountRequest) (*machinev1.ChangeAgentAccountResponse, error) {
	if principalFrom(ctx).Kind != PrincipalOwner {
		return nil, connect.NewError(connect.CodePermissionDenied, errors.New("owner only"))
	}
	return s.n.ChangeAgentAccount(req)
}

func (s *adminService) TestAgent(ctx context.Context, req *machinev1.TestAgentRequest) (*machinev1.TestAgentResponse, error) {
	if principalFrom(ctx).Kind != PrincipalOwner {
		return nil, connect.NewError(connect.CodePermissionDenied, errors.New("owner only"))
	}
	return s.n.TestAgent(ctx, req.Agent)
}

func (s *adminService) ListCustomAgents(ctx context.Context, _ *machinev1.ListCustomAgentsRequest) (*machinev1.ListCustomAgentsResponse, error) {
	if principalFrom(ctx).Kind != PrincipalOwner {
		return nil, connect.NewError(connect.CodePermissionDenied, errors.New("owner only"))
	}
	return s.n.CustomAgents(), nil
}

func (s *adminService) SaveCustomAgent(ctx context.Context, req *machinev1.SaveCustomAgentRequest) (*machinev1.SaveCustomAgentResponse, error) {
	if principalFrom(ctx).Kind != PrincipalOwner {
		return nil, connect.NewError(connect.CodePermissionDenied, errors.New("owner only"))
	}
	return &machinev1.SaveCustomAgentResponse{}, s.n.SaveCustomAgent(req.Agent)
}

func (s *adminService) RemoveCustomAgent(ctx context.Context, req *machinev1.RemoveCustomAgentRequest) (*machinev1.RemoveCustomAgentResponse, error) {
	if principalFrom(ctx).Kind != PrincipalOwner {
		return nil, connect.NewError(connect.CodePermissionDenied, errors.New("owner only"))
	}
	return &machinev1.RemoveCustomAgentResponse{}, s.n.RemoveCustomAgent(req.Name)
}

func (s *adminService) TestCustomAgent(ctx context.Context, req *machinev1.TestCustomAgentRequest) (*machinev1.TestCustomAgentResponse, error) {
	if principalFrom(ctx).Kind != PrincipalOwner {
		return nil, connect.NewError(connect.CodePermissionDenied, errors.New("owner only"))
	}
	return s.n.TestCustomAgent(ctx, req.Agent)
}

func (s *adminService) ListACPRegistry(ctx context.Context, req *machinev1.ListACPRegistryRequest) (*machinev1.ListACPRegistryResponse, error) {
	if principalFrom(ctx).Kind != PrincipalOwner {
		return nil, connect.NewError(connect.CodePermissionDenied, errors.New("owner only"))
	}
	return s.n.ListACPRegistry(ctx, req.GetRefresh()), nil
}

func (s *adminService) InstallACPRegistryAgent(ctx context.Context, req *machinev1.InstallACPRegistryAgentRequest) (*machinev1.InstallACPRegistryAgentResponse, error) {
	if principalFrom(ctx).Kind != PrincipalOwner {
		return nil, connect.NewError(connect.CodePermissionDenied, errors.New("owner only"))
	}
	return s.n.InstallACPRegistryAgent(ctx, req)
}

func (s *adminService) UpdateAgent(ctx context.Context, req *machinev1.UpdateAgentRequest) (*machinev1.UpdateAgentResponse, error) {
	if principalFrom(ctx).Kind != PrincipalOwner {
		return nil, connect.NewError(connect.CodePermissionDenied, errors.New("owner only"))
	}
	return s.n.UpdateAgent(ctx, req.GetName())
}

func (s *adminService) UpdateMachine(ctx context.Context, req *machinev1.UpdateMachineRequest) (*machinev1.UpdateMachineResponse, error) {
	if principalFrom(ctx).Kind != PrincipalOwner {
		return nil, connect.NewError(connect.CodePermissionDenied, errors.New("owner only"))
	}
	return s.n.UpdateMachine(ctx, req.GetNow())
}

func (s *adminService) PrepareContinue(ctx context.Context, req *machinev1.PrepareContinueRequest) (*machinev1.PrepareContinueResponse, error) {
	p := principalFrom(ctx)
	if p.Kind != PrincipalOwner {
		return nil, connect.NewError(connect.CodePermissionDenied, errors.New("owner only"))
	}
	return s.n.PrepareContinue(ctx, p, req)
}

func (s *adminService) CheckContinue(ctx context.Context, req *machinev1.CheckContinueRequest) (*machinev1.CheckContinueResponse, error) {
	if principalFrom(ctx).Kind != PrincipalOwner {
		return nil, connect.NewError(connect.CodePermissionDenied, errors.New("owner only"))
	}
	return s.n.CheckContinue(ctx, req)
}

func (s *adminService) ReadContinueBundle(ctx context.Context, req *machinev1.ReadContinueBundleRequest, stream *connect.ServerStream[machinev1.ContinueChunk]) error {
	if principalFrom(ctx).Kind != PrincipalOwner {
		return connect.NewError(connect.CodePermissionDenied, errors.New("owner only"))
	}
	return s.n.ReadContinue(ctx, req, stream.Send)
}

func (s *adminService) ReceiveContinue(ctx context.Context, stream *connect.ClientStream[machinev1.ContinueChunk]) (*machinev1.ReceiveContinueResponse, error) {
	p := principalFrom(ctx)
	if p.Kind != PrincipalOwner {
		return nil, connect.NewError(connect.CodePermissionDenied, errors.New("owner only"))
	}
	return s.n.ReceiveContinue(ctx, p, func() (*machinev1.ContinueChunk, error) {
		if stream.Receive() {
			return stream.Msg(), nil
		}
		if err := stream.Err(); err != nil {
			return nil, err
		}
		return nil, io.EOF
	})
}

func (s *adminService) FinishContinue(ctx context.Context, req *machinev1.FinishContinueRequest) (*machinev1.FinishContinueResponse, error) {
	p := principalFrom(ctx)
	if p.Kind != PrincipalOwner {
		return nil, connect.NewError(connect.CodePermissionDenied, errors.New("owner only"))
	}
	return s.n.FinishContinue(ctx, p, req)
}

func (s *adminService) AbortContinue(ctx context.Context, req *machinev1.AbortContinueRequest) (*machinev1.AbortContinueResponse, error) {
	if principalFrom(ctx).Kind != PrincipalOwner {
		return nil, connect.NewError(connect.CodePermissionDenied, errors.New("owner only"))
	}
	return s.n.AbortContinue(ctx, req.ContinueId)
}

// ApplyAdminCommand verifies a root-signed command and executes it.
func (n *Machine) ApplyAdminCommand(ctx context.Context, signed *identityv1.Signed) (string, error) {
	cmd, err := n.trust.VerifyAdminCommand(signed, n.machineID, time.Now())
	if err != nil {
		n.audit.Log(AuditRecord{Kind: "admin", Decision: "deny", Reason: err.Error()})
		return "", connect.NewError(connect.CodePermissionDenied, err)
	}
	return n.applyAdmin(ctx, cmd, "owner")
}

// ApplySettings applies an unsigned command from one of the owner's
// trusted devices (the caller checked the principal): only the machine's
// settings, which grant nothing (projects, pausing, the name, agent
// defaults).
func (n *Machine) ApplySettings(ctx context.Context, cmd *identityv1.AdminCommand) (string, error) {
	switch cmd.Command.(type) {
	case *identityv1.AdminCommand_AddProject, *identityv1.AdminCommand_RemoveProject, *identityv1.AdminCommand_SetPaused, *identityv1.AdminCommand_SetName,
		*identityv1.AdminCommand_SetAgentDefaults, *identityv1.AdminCommand_SetAgentHidden, *identityv1.AdminCommand_SetAgentPaused,
		*identityv1.AdminCommand_SetProjectName, *identityv1.AdminCommand_SetProjectPermission,
		*identityv1.AdminCommand_SetAgentCategory, *identityv1.AdminCommand_SetAgentClientName,
		*identityv1.AdminCommand_SetAgentKickoffPack, *identityv1.AdminCommand_SetProjectAutoAllow,
		*identityv1.AdminCommand_SetAgentQuotaWarmup, *identityv1.AdminCommand_MergeProjects:
	default:
		n.audit.Log(AuditRecord{Kind: "admin", Decision: "deny", Reason: "unsigned command that is not a setting"})
		return "", connect.NewError(connect.CodePermissionDenied, errors.New("only settings (projects and their names, pausing, the name, agent defaults, hiding or pausing an agent) may be sent without a signature"))
	}
	if cmd.OwnerId != n.OwnerID() || cmd.TargetMachineId != n.machineID {
		return "", connect.NewError(connect.CodePermissionDenied, errors.New("settings for another owner or machine"))
	}
	if cmd.ExpiresAt == nil || time.Now().After(cmd.ExpiresAt.AsTime()) {
		return "", connect.NewError(connect.CodePermissionDenied, errors.New("expired command"))
	}
	return n.applyAdmin(ctx, cmd, "owner device")
}

func (n *Machine) applyAdmin(ctx context.Context, cmd *identityv1.AdminCommand, subject string) (string, error) {
	n.mu.Lock()
	for id, t := range n.adminSeen {
		if time.Since(t) > 10*time.Minute {
			delete(n.adminSeen, id)
		}
	}
	if _, dup := n.adminSeen[cmd.CommandId]; dup {
		n.mu.Unlock()
		return "", connect.NewError(connect.CodeAlreadyExists, errors.New("command already applied"))
	}
	n.adminSeen[cmd.CommandId] = time.Now()
	n.mu.Unlock()
	msg, err := n.execAdmin(ctx, cmd)
	dec := "allow"
	reason := ""
	if err != nil {
		dec, reason = "error", err.Error()
	}
	n.audit.Log(AuditRecord{Kind: "admin", Subject: subject, Action: fmt.Sprintf("%T", cmd.Command), Decision: dec, Reason: reason, Detail: msg})
	return msg, err
}

func (n *Machine) execAdmin(ctx context.Context, cmd *identityv1.AdminCommand) (string, error) {
	switch c := cmd.Command.(type) {
	case *identityv1.AdminCommand_AddProject:
		p := c.AddProject
		if !projectIDRE.MatchString(p.ProjectId) {
			return "", connect.NewError(connect.CodeInvalidArgument, errors.New("project id must be lowercase letters, digits, '.', '_' or '-'"))
		}
		if utf8.RuneCountInString(p.Description) > maxDescription {
			return "", connect.NewError(connect.CodeInvalidArgument, fmt.Errorf("the description is longer than %d characters", maxDescription))
		}
		agents, err := projectAgents(p.Agents, n.knownAgent)
		if err != nil {
			return "", connect.NewError(connect.CodeInvalidArgument, err)
		}
		mode, path, err := projectWorkspace(ctx, p.Workspace, p.Path)
		if err != nil {
			return "", connect.NewError(connect.CodeInvalidArgument, err)
		}
		if err := checkRoots(n.WorkspaceRoots(), path); err != nil {
			return "", err
		}
		base := p.DefaultBaseRef
		if mode == identityv1.Workspace_WORKSPACE_IN_PLACE {
			if base != "" {
				return "", connect.NewError(connect.CodeInvalidArgument, errors.New("an in-place project has no base ref (sessions work in the directory as it is)"))
			}
		} else if base == "" {
			base = "HEAD"
		}
		// A new one is named by its folder (工单 #88); one added again keeps its name.
		projects, err := n.st.Projects()
		if err != nil {
			return "", err
		}
		name := ""
		if !slices.ContainsFunc(projects, func(x Project) bool { return x.ID == p.ProjectId }) {
			// One folder is one project (工单 #297): a folder that is a project
			// already takes these agents too, kept as it is otherwise.
			if ex := folderProject(projects, path); ex != nil {
				defer n.sessions.changes().project(ex.ID)
				ex.Agents = unionAgents(ex.Agents, agents)
				if err := n.st.PutProject(*ex); err != nil {
					return "", err
				}
				n.adoptDefaultProject(ex.ID, ex.Agents)
				return folderIsProject + ex.ID + " already: its agents are " + cmpOr(strings.Join(ex.Agents, ", "), "all"), nil
			}
			name = folderName(p.ProjectId, path, projects)
		}
		defer n.sessions.changes().project(p.ProjectId)
		if err := n.st.PutProject(Project{ID: p.ProjectId, Path: path, DefaultBaseRef: base, Workspace: mode, Description: strings.TrimSpace(p.Description), Agents: agents, Name: name}); err != nil {
			return "", err
		}
		// An agent with no default workspace takes the first it is given (工单 #230): set, shown and changed as any
		// default; one with a default keeps it.
		n.adoptDefaultProject(p.ProjectId, agents)
		n.pruneDefaultProject(p.ProjectId, agents)
		if mode == identityv1.Workspace_WORKSPACE_IN_PLACE {
			return "project " + p.ProjectId + " added (sessions work in place)", nil
		}
		return "project " + p.ProjectId + " added (a worktree per session)", nil
	case *identityv1.AdminCommand_RemoveProject:
		defer n.sessions.changes().project(c.RemoveProject.ProjectId)
		if err := n.st.DeleteProject(c.RemoveProject.ProjectId); err != nil {
			return "", err
		}
		// An agent whose default workspace it was has none now (工单 #230): said so at its next session, never another.
		n.forgetDefaultProject(c.RemoveProject.ProjectId)
		return "project removed", nil
	case *identityv1.AdminCommand_MergeProjects:
		return n.mergeProjects(c.MergeProjects)
	case *identityv1.AdminCommand_SetName:
		if err := n.SetName(c.SetName.Name); err != nil {
			return "", err
		}
		n.kickStatus()
		return "renamed to " + n.Name(), nil
	case *identityv1.AdminCommand_SetAgentDefaults:
		if err := n.setAgentDefaults(c.SetAgentDefaults); err != nil {
			return "", connect.NewError(connect.CodeInvalidArgument, err)
		}
		return "defaults set for " + c.SetAgentDefaults.Agent, nil
	case *identityv1.AdminCommand_SetAgentHidden:
		if err := n.setAgentHidden(c.SetAgentHidden); err != nil {
			return "", connect.NewError(connect.CodeInvalidArgument, err)
		}
		if c.SetAgentHidden.Hidden {
			return c.SetAgentHidden.Agent + " hidden", nil
		}
		return c.SetAgentHidden.Agent + " shown", nil
	case *identityv1.AdminCommand_SetProjectName:
		name := strings.TrimSpace(c.SetProjectName.Name)
		if utf8.RuneCountInString(name) > maxProjectName {
			return "", connect.NewError(connect.CodeInvalidArgument, fmt.Errorf("the name is longer than %d characters", maxProjectName))
		}
		ok, err := n.st.SetProjectName(c.SetProjectName.ProjectId, name)
		if err != nil {
			return "", err
		}
		if !ok {
			return "", connect.NewError(connect.CodeNotFound, fmt.Errorf("no project %q here", c.SetProjectName.ProjectId))
		}
		n.sessions.changes().project(c.SetProjectName.ProjectId)
		if name == "" {
			return "project " + c.SetProjectName.ProjectId + " shown by its id", nil
		}
		return "project " + c.SetProjectName.ProjectId + " named " + name, nil
	case *identityv1.AdminCommand_SetProjectPermission:
		c2 := c.SetProjectPermission
		if err := checkMode(dshAgent, n.sessions.info(dshAgent), c2.DshPreset); err != nil {
			return "", err
		}
		ok, err := n.st.SetProjectDSHPreset(c2.ProjectId, c2.DshPreset)
		if err != nil {
			return "", err
		}
		if !ok {
			return "", connect.NewError(connect.CodeNotFound, fmt.Errorf("no project %q here", c2.ProjectId))
		}
		n.sessions.changes().project(c2.ProjectId)
		if c2.DshPreset == "" {
			return "project " + c2.ProjectId + ": DSH sessions start with DSH's own permission preset", nil
		}
		// Claude Code's sessions are held to it too (工单 #200): said, as a
		// change to them.
		held := ""
		if claude.Tier(c2.DshPreset) == c2.DshPreset {
			held = "; Claude Code sessions start with it when none is chosen, and none goes past it"
		}
		if hasMode(n.sessions.info("antigravity"), c2.DshPreset) {
			return "project " + c2.ProjectId + ": DSH and Antigravity sessions start with " + c2.DshPreset + held, nil
		}
		return "project " + c2.ProjectId + ": DSH sessions start with " + c2.DshPreset + held, nil
	case *identityv1.AdminCommand_SetProjectAutoAllow:
		c2 := c.SetProjectAutoAllow
		scope, err := normalizeAutoAllowScope(c2.AcpAutoAllow)
		if err != nil {
			return "", err
		}
		ok, err := n.st.SetProjectAutoAllow(c2.ProjectId, scope)
		if err != nil {
			return "", err
		}
		if !ok {
			return "", connect.NewError(connect.CodeNotFound, fmt.Errorf("no project %q here", c2.ProjectId))
		}
		n.sessions.changes().project(c2.ProjectId)
		return "project " + c2.ProjectId + ": ACP auto-allow=" + cmp.Or(scope, "off"), nil
	case *identityv1.AdminCommand_SetAgentQuotaWarmup:
		c2 := c.SetAgentQuotaWarmup
		if err := n.setQuotaWarmup(c2); err != nil {
			return "", connect.NewError(connect.CodeInvalidArgument, err)
		}
		if c2.Enabled {
			return c2.Agent + " quota warm-up on", nil
		}
		return c2.Agent + " quota warm-up off", nil
	case *identityv1.AdminCommand_SetAgentKickoffPack:
		c2 := c.SetAgentKickoffPack
		if err := n.setAgentKickoffPack(c2); err != nil {
			return "", connect.NewError(connect.CodeInvalidArgument, err)
		}
		if c2.Enabled {
			return c2.Agent + " kickoff pack enabled", nil
		}
		return c2.Agent + " kickoff pack disabled", nil
	case *identityv1.AdminCommand_SetAgentClientName:
		if err := n.setAgentClientName(c.SetAgentClientName); err != nil {
			return "", connect.NewError(connect.CodeInvalidArgument, err)
		}
		return c.SetAgentClientName.Agent + " is told Aide is " + cmp.Or(c.SetAgentClientName.ClientName, "aide"), nil
	case *identityv1.AdminCommand_SetAgentCategory:
		if err := n.setAgentCategory(c.SetAgentCategory); err != nil {
			return "", connect.NewError(connect.CodeInvalidArgument, err)
		}
		return c.SetAgentCategory.Agent + " filed as " + cmp.Or(c.SetAgentCategory.Category, "told from what it is"), nil
	case *identityv1.AdminCommand_SetAgentPaused:
		if err := n.setAgentPaused(c.SetAgentPaused); err != nil {
			return "", connect.NewError(connect.CodeInvalidArgument, err)
		}
		if c.SetAgentPaused.Paused {
			return c.SetAgentPaused.Agent + " paused", nil
		}
		return c.SetAgentPaused.Agent + " resumed", nil
	case *identityv1.AdminCommand_SetPaused:
		n.mu.Lock()
		n.paused = c.SetPaused.Paused
		n.mu.Unlock()
		v := "0"
		if c.SetPaused.Paused {
			v = "1"
		}
		n.st.Set(kPaused, []byte(v))
		if !c.SetPaused.Paused {
			select {
			case n.inboxWake <- struct{}{}:
			default:
			}
		}
		return "paused=" + v, nil
	case *identityv1.AdminCommand_SetWorkspaceRoots:
		return n.setWorkspaceRoots(c.SetWorkspaceRoots.Roots)
	case *identityv1.AdminCommand_SetHer:
		return n.setHer(c.SetHer.Enabled, c.SetHer.Erase)
	}
	return "", errUnknownAdmin
}

// errUnknownAdmin answers a command this version doesn't know: one from a
// device newer than this machine (docs/version-skew.md §6.3).
var errUnknownAdmin = connect.NewError(connect.CodeUnimplemented, errors.New("unknown admin command"))

// statusFor is the machine's status as p may see it: the screen's carries
// the name of a device, for the owner's devices only.
func (n *Machine) statusFor(p *Principal) *machinev1.MachineStatus {
	st := n.Status()
	if p == nil || p.Kind != PrincipalOwner {
		st.Her, st.Screen, st.Rooms, st.RoomOutbox, st.SilentBurns, st.SelfUpdate = nil, nil, nil, nil, nil, nil
		for _, a := range st.Agents {
			a.Login = nil     // its address to open is the owner's alone (工单 #118)
			a.SignedInAs = "" // the owner's account, theirs alone (工单 #238)
			for _, x := range a.Accounts {
				x.SignedInAs = "" // and each of the others (工单 #294)
			}
			a.ModelCatalogs = slices.DeleteFunc(a.ModelCatalogs, func(c *machinev1.AgentModelCatalog) bool {
				if p == nil || p.Grant == nil || !identity.Allows(p.Grant.Agents, a.Name) {
					return true
				}
				if c.Scope == "isolated" {
					return false
				}
				_, id, ok := strings.Cut(c.Scope, "/")
				if !ok {
					return true
				}
				_, _, err := n.sessions.find(p, id, false)
				return err != nil
			})
		}
	}
	return st
}

func (s *adminService) PauseRoom(ctx context.Context, req *machinev1.PauseRoomRequest) (*machinev1.Room, error) {
	if err := ownerOnly(ctx); err != nil {
		return nil, err
	}
	return s.n.PauseRoom(ctx, req.GetRoomId())
}

func (s *adminService) ResumeRoom(ctx context.Context, req *machinev1.ResumeRoomRequest) (*machinev1.Room, error) {
	if err := ownerOnly(ctx); err != nil {
		return nil, err
	}
	return s.n.ResumeRoom(ctx, req.GetRoomId())
}

func (s *adminService) RevealIndependentRound(ctx context.Context, req *machinev1.RevealIndependentRoundRequest) (*machinev1.Room, error) {
	if err := ownerOnly(ctx); err != nil {
		return nil, err
	}
	return s.n.RevealIndependentRound(ctx, req.GetRoomId())
}

func (s *adminService) GetQuotaRecoveryPolicy(ctx context.Context, req *machinev1.GetQuotaRecoveryPolicyRequest) (*machinev1.GetQuotaRecoveryPolicyResponse, error) {
	if err := ownerOnly(ctx); err != nil {
		return nil, err
	}
	return s.n.GetQuotaRecoveryPolicy(req)
}

func (s *adminService) SetQuotaRecoveryPolicy(ctx context.Context, req *machinev1.SetQuotaRecoveryPolicyRequest) (*machinev1.SetQuotaRecoveryPolicyResponse, error) {
	if err := ownerOnly(ctx); err != nil {
		return nil, err
	}
	return s.n.SetQuotaRecoveryPolicy(req)
}

func (s *adminService) ListAccountSwitchLog(ctx context.Context, req *machinev1.ListAccountSwitchLogRequest) (*machinev1.ListAccountSwitchLogResponse, error) {
	if err := ownerOnly(ctx); err != nil {
		return nil, err
	}
	return s.n.ListAccountSwitchLog(req)
}

func (s *adminService) TriggerQuotaRecovery(ctx context.Context, req *machinev1.TriggerQuotaRecoveryRequest) (*machinev1.TriggerQuotaRecoveryResponse, error) {
	if err := ownerOnly(ctx); err != nil {
		return nil, err
	}
	return s.n.TriggerQuotaRecovery(ctx, principalFrom(ctx), req)
}

func (s *adminService) ListCLISessions(ctx context.Context, req *machinev1.ListCLISessionsRequest) (*machinev1.ListCLISessionsResponse, error) {
	if err := ownerOnly(ctx); err != nil {
		return nil, err
	}
	return s.n.ListCLISessions(req)
}

func (s *adminService) ImportCLISession(ctx context.Context, req *machinev1.ImportCLISessionRequest) (*machinev1.ImportCLISessionResponse, error) {
	if err := ownerOnly(ctx); err != nil {
		return nil, err
	}
	return s.n.ImportCLISession(ctx, principalFrom(ctx), req)
}

func (s *adminService) ListMachineResources(ctx context.Context, _ *machinev1.ListMachineResourcesRequest) (*machinev1.ListMachineResourcesResponse, error) {
	if err := ownerOnly(ctx); err != nil {
		return nil, err
	}
	return s.n.ListMachineResources(), nil
}

func (s *adminService) RunMiniAssistant(ctx context.Context, req *machinev1.RunMiniAssistantRequest) (*machinev1.RunMiniAssistantResponse, error) {
	if err := ownerOnly(ctx); err != nil {
		return nil, err
	}
	return s.n.RunMiniAssistant(ctx, req)
}
