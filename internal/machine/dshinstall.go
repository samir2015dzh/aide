package machine

import (
	"context"
	"os"
	"time"

	"connectrpc.com/connect"
	"google.golang.org/protobuf/types/known/timestamppb"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/provider/acp/dshnative"
	"github.com/samir2015dzh/aide/internal/shellenv"
)

// Installing the bridge plugin is handed to DSH (工单 #59): the owner presses
// Install once; aided prepares the package and starts a DSH session in the
// plugin's folder (a project of its own, aideBridgeProject, that works in
// place) whose task is dshnative.InstallPrompt. DSH reports with
// `aided dsh-bridge report`; serveDSH checks the agents again when the report
// comes, and when the plugin starts answering.
//
// The project is Aide's, not the owner's (工单 #283): the install card says
// it is used and what for, no list of the owner's projects shows it, and it
// is registered only while an install works in it. Once none of its sessions
// is at work (the install reported, or ended without a report) it is let go
// (releaseBridgeProject): only the project's record goes, never the folder,
// which keeps the package, the backups, bridge.json and the install's record
// and report. Its sessions stay as they were, and a later message to one
// registers it again for that turn (Sessions.sessionProject); the next install
// registers it again too.

const aideBridgeProject = "aide-dsh-bridge"

// bridgeProject is aideBridgeProject in dir, the plugin's folder.
func bridgeProject(dir string) Project {
	return Project{ID: aideBridgeProject, Path: dir, Workspace: identityv1.Workspace_WORKSPACE_IN_PLACE,
		Agents: []string{"deepseek"}, Description: "Where DSH installs the Aide bridge plugin (Connect › DSH › Install)"}
}

func (s *adminService) InstallDSHBridge(ctx context.Context, _ *machinev1.InstallDSHBridgeRequest) (*machinev1.InstallDSHBridgeResponse, error) {
	if err := ownerOnly(ctx); err != nil {
		return nil, err
	}
	return s.n.InstallDSHBridge(ctx)
}

// InstallDSHBridge hands installing the bridge plugin to DSH. One already
// under way is returned as it is, not started twice.
func (n *Machine) InstallDSHBridge(ctx context.Context) (*machinev1.InstallDSHBridgeResponse, error) {
	home, err := dshnative.Home(shellenv.Environ())
	if err != nil {
		return nil, cerr(connect.CodeFailedPrecondition, "%s", err.Error())
	}
	owner := &Principal{Kind: PrincipalOwner}
	if rec, rep := dshnative.LastInstall(home); rec != nil && rep == nil {
		if s, err := n.sessions.Get(owner, rec.SessionID); err == nil && installing(s) {
			return &machinev1.InstallDSHBridgeResponse{SessionId: rec.SessionID, PackagePath: rec.Package}, nil
		}
	}
	p, err := dshnative.PrepareBridge(home, time.Now())
	if err != nil {
		return nil, cerr(connect.CodeFailedPrecondition, "%s", err.Error())
	}
	aided, err := os.Executable()
	if err != nil {
		return nil, err
	}
	// Registered and its session started together: never let go in between.
	n.dshProjectMu.Lock()
	proj := bridgeProject(dshnative.BridgeDir(home))
	if err := n.sessions.st.PutProject(proj); err != nil {
		n.dshProjectMu.Unlock()
		return nil, err
	}
	n.sessions.changes().project(proj.ID)
	sess, err := n.sessions.Start(ctx, owner, &sessionv1.StartSessionRequest{
		Agent: "deepseek", ProjectId: aideBridgeProject, Title: "安装 DSH 的 Aide 插件 " + p.Version,
		Prompt: dshnative.InstallPrompt(home, p.Package, p.Version, aided),
	})
	n.dshProjectMu.Unlock()
	if err != nil {
		n.releaseBridgeProject()
		return nil, err
	}
	if err := dshnative.StartInstall(home, dshnative.InstallRecord{SessionID: sess.SessionId, Package: p.Package, StartedAt: time.Now().UTC()}); err != nil {
		return nil, err
	}
	n.audit.Log(AuditRecord{Kind: "dsh.bridge.install", Subject: "owner", Session: sess.SessionId, Decision: "allow", Detail: "package=" + p.Package + " backup=" + p.Backup})
	n.CheckAgents(true, 0) // the Connect page shows DSH at it at once
	return &machinev1.InstallDSHBridgeResponse{SessionId: sess.SessionId, PackagePath: p.Package}, nil
}

// installing: the DSH session is still at it (or waits on the owner).
func installing(s *sessionv1.Session) bool {
	switch s.Status {
	case sessionv1.SessionStatus_SESSION_STATUS_QUEUED, sessionv1.SessionStatus_SESSION_STATUS_PREPARING,
		sessionv1.SessionStatus_SESSION_STATUS_RUNNING, sessionv1.SessionStatus_SESSION_STATUS_WAITING_INPUT:
		return true
	}
	return false
}

// dshBridgeState is the bridge as the owner is shown it: dshBridge, with how
// the last install handed to DSH went, and why it does not answer (工单 #307).
// Whether it is out of date is noted (工单 #283), and the install's project
// let go once no install works in it.
func (n *Machine) dshBridgeState(ctx context.Context, home string) *machinev1.DSHBridge {
	b := dshBridge(ctx, home)
	b.Install = n.dshBridgeInstall(home, b.State == machinev1.DSHBridgeState_DSH_BRIDGE_STATE_RUNNING)
	n.noteDSHBridgeOffline(home, b, time.Now())
	n.noteDSHBridgeOutdated(b, time.Now())
	n.releaseBridgeProject()
	return b
}

// releaseBridgeProject lets the install's project go when it is registered
// and none of its sessions is at work (queued, starting, running, or asking
// the owner): the install ended, reported or not. Only its record goes;
// its folder and its sessions stay (工单 #283).
func (n *Machine) releaseBridgeProject() {
	n.dshProjectMu.Lock()
	defer n.dshProjectMu.Unlock()
	if p, err := n.st.Project(aideBridgeProject); err != nil || p == nil {
		return
	}
	if n.sessions.ActiveByProject()[aideBridgeProject] > 0 {
		return
	}
	if err := n.st.DeleteProject(aideBridgeProject); err != nil {
		n.log.Warn("the DSH plugin's install project not let go", "err", err)
		return
	}
	n.forgetDefaultProject(aideBridgeProject)
	n.sessions.changes().project(aideBridgeProject)
	n.audit.Log(AuditRecord{Kind: "dsh.bridge.project", Subject: "machine", Decision: "allow", Detail: "unregistered " + aideBridgeProject + " (install ended; its folder kept)"})
}

// sessionProject is the project a session works in: its own record, or, for
// the DSH plugin's install project let go after its install
// (releaseBridgeProject), that project registered again in the folder the
// session works in, for a turn the owner asks of it after.
func (s *Sessions) sessionProject(projectID, worktree string) (*Project, error) {
	proj, err := s.st.Project(projectID)
	if err == nil && proj == nil && projectID != aideBridgeProject {
		// Merged into another while the session was on its way (工单 #298,
		// #299): the start that read the old id before the merge moved its
		// row goes on in the project kept, the same folder.
		to, err := s.st.MergedInto(projectID)
		if err != nil || to == "" {
			return nil, err
		}
		return s.st.Project(to)
	}
	if err != nil || proj != nil || projectID != aideBridgeProject {
		return proj, err
	}
	dir := worktree
	if dir == "" {
		home, err := dshnative.Home(shellenv.Environ())
		if err != nil {
			return nil, nil
		}
		dir = dshnative.BridgeDir(home)
	}
	p := bridgeProject(dir)
	if err := s.st.PutProject(p); err != nil {
		return nil, err
	}
	s.changes().project(p.ID)
	return &p, nil
}

func (n *Machine) dshBridgeInstall(home string, running bool) *machinev1.DSHBridgeInstall {
	rec, rep := dshnative.LastInstall(home)
	if rec == nil {
		return nil
	}
	in := &machinev1.DSHBridgeInstall{SessionId: rec.SessionID, StartedAt: timestamppb.New(rec.StartedAt)}
	switch {
	case rep != nil && rep.OK && running:
		in.State = machinev1.DSHBridgeInstallState_DSH_BRIDGE_INSTALL_STATE_DONE
	case rep != nil && rep.OK:
		in.State = machinev1.DSHBridgeInstallState_DSH_BRIDGE_INSTALL_STATE_RESTART
		in.Reason = rep.Reason
	case rep != nil:
		in.State = machinev1.DSHBridgeInstallState_DSH_BRIDGE_INSTALL_STATE_FAILED
		in.Reason = rep.Reason
	case running:
		// No report, but the plugin answers: installed all the same.
		in.State = machinev1.DSHBridgeInstallState_DSH_BRIDGE_INSTALL_STATE_DONE
	default:
		s, err := n.sessions.Get(&Principal{Kind: PrincipalOwner}, rec.SessionID)
		if err == nil && installing(s) {
			in.State = machinev1.DSHBridgeInstallState_DSH_BRIDGE_INSTALL_STATE_RUNNING
		} else {
			in.State = machinev1.DSHBridgeInstallState_DSH_BRIDGE_INSTALL_STATE_FAILED
			in.Reason = "DSH 的安装任务已经结束，但没有回报结果：打开那个任务看它做到了哪一步。"
		}
	}
	if rep != nil {
		in.ReportedAt = timestamppb.New(rep.At)
	}
	return in
}
