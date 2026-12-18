package machine

import (
	"context"
	"fmt"
	"os"
	"path/filepath"
	"strconv"
	"time"

	"connectrpc.com/connect"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/brandenv"
	"github.com/samir2015dzh/aide/internal/provider"
	"github.com/samir2015dzh/aide/internal/shellenv"
)

// Restart terminates the session's engine process and relaunches it with the
// same conversation context, history and workspace intact (工单 #258).
// Supported by Claude Code, Codex, DSH, Antigravity and any resumable provider;
// returns an explicit FAILED_PRECONDITION error when unsupported.
func (s *Sessions) Restart(ctx context.Context, p *Principal, id string) (*sessionv1.RestartSessionResponse, error) {
	l, _, err := s.find(p, id, p.Kind != PrincipalOwner)
	if err != nil {
		return nil, err
	}
	if l == nil {
		return nil, cerrReason(connect.CodeFailedPrecondition, "session_archived", nil, "session %s is archived", id)
	}

	l.mu.Lock()
	agent := l.row.Agent
	projectID := l.row.ProjectID
	worktree := l.row.Worktree
	l.mu.Unlock()

	prov := s.provider(agent)
	if prov == nil {
		return nil, cerrReason(connect.CodeFailedPrecondition, "restart_unsupported", map[string]string{"agent": agent},
			"engine %q is not available on this machine and cannot be restarted", agent)
	}
	if rs, ok := prov.(interface{ CanRestart() (bool, string) }); ok {
		if okRestart, reason := rs.CanRestart(); !okRestart {
			if reason == "" {
				reason = fmt.Sprintf("engine %q does not support in-place restart", agent)
			}
			return nil, cerrReason(connect.CodeFailedPrecondition, "restart_unsupported", map[string]string{"agent": agent}, "%s", reason)
		}
	} else {
		var caps provider.Capabilities
		if cp, ok := prov.(provider.CapabilitiesProvider); ok {
			if obs, _ := cp.ObservedCapabilities(); obs != nil {
				caps = *obs
			} else {
				caps = defaultCapabilitiesFor(agent, prov)
			}
		} else {
			caps = defaultCapabilitiesFor(agent, prov)
		}
		if !caps.Restart && !caps.Resume {
			return nil, cerrReason(connect.CodeFailedPrecondition, "restart_unsupported", map[string]string{"agent": agent},
				"engine %q does not support resuming a session after restart", agent)
		}
	}

	// Capture existing process & stop active turn / idle process cleanly.
	var prevPID int32
	var oldPS provider.Session
	var wasActive bool
	l.mu.Lock()
	if l.sess != nil {
		oldPS = l.sess
		prevPID = int32(oldPS.Pgid())
	} else if l.row.Pgid > 0 {
		prevPID = int32(l.row.Pgid)
	}
	st := l.row.Status
	switch st {
	case sessionv1.SessionStatus_SESSION_STATUS_RUNNING, sessionv1.SessionStatus_SESSION_STATUS_WAITING_INPUT:
		wasActive = true
		if !l.finishing {
			l.finishing = true
		}
		if l.sess == oldPS {
			l.sess, l.row.Pgid, l.row.PgidStart = nil, 0, 0
		}
		l.mu.Unlock()
	case sessionv1.SessionStatus_SESSION_STATUS_QUEUED, sessionv1.SessionStatus_SESSION_STATUS_PREPARING:
		l.mu.Unlock()
		s.interrupt(l, "restarted by "+p.ID())
		deadline := time.Now().Add(5 * time.Second)
		for time.Now().Before(deadline) {
			l.mu.Lock()
			cur := l.row.Status
			if l.sess != nil && oldPS == nil {
				oldPS = l.sess
				prevPID = int32(oldPS.Pgid())
				l.sess, l.row.Pgid, l.row.PgidStart = nil, 0, 0
			}
			l.mu.Unlock()
			if cur != sessionv1.SessionStatus_SESSION_STATUS_QUEUED && cur != sessionv1.SessionStatus_SESSION_STATUS_PREPARING {
				break
			}
			time.Sleep(20 * time.Millisecond)
		}
	default:
		if l.sess == oldPS {
			l.sess, l.row.Pgid, l.row.PgidStart = nil, 0, 0
		}
		l.mu.Unlock()
	}

	if oldPS != nil {
		_ = oldPS.Close()
		select {
		case <-oldPS.Done():
		case <-time.After(5 * time.Second):
		case <-ctx.Done():
			return nil, ctx.Err()
		}
	}

	if wasActive {
		f := &provider.Failure{Kind: sessionv1.FailureKind_FAILURE_KIND_INTERRUPTED, Message: "restarted by " + p.ID()}
		s.finishTurn(l, provider.Event{Kind: provider.EventTurnCompleted, IsError: true, Text: f.Message, Failure: f}, sessionv1.SessionStatus_SESSION_STATUS_IDLE)
	}

	// Recover crashed/stuck state so the restarted session is clean and usable.
	l.mu.Lock()
	l.row.Error = ""
	if l.row.Progress != nil {
		l.row.Progress.LastFailure = nil
		l.row.Progress.PendingQuestion = nil
		l.row.Progress.CurrentTool = ""
		l.row.Progress.Phase = ""
		l.row.Progress.TurnStartedAt = nil
	}
	if l.row.Status != sessionv1.SessionStatus_SESSION_STATUS_IDLE {
		s.setStatusLocked(l, sessionv1.SessionStatus_SESSION_STATUS_IDLE)
	}
	providerRef := l.row.ProviderRef
	account := l.row.Account
	model := l.row.Model
	effort := l.row.Effort
	speed := l.row.Speed
	mode := l.row.Mode
	title := l.row.Title
	createdBy := l.row.CreatedBy
	if !l.row.metaLoaded {
		l.row.meta = s.loadSessionMeta(id)
		l.row.metaLoaded = true
	}
	acpAutoAllow := l.row.meta.AcpAutoAllow
	autoTitle := l.row.meta.TitleBy == ""
	savedInstructions := l.row.meta.SystemPrompt
	savedMCP := l.row.meta.MCPServers
	l.mu.Unlock()

	// Eagerly relaunch the engine process in Standby mode when the session has
	// a workspace & provider reference so PID changes immediately without
	// spending a turn or altering conversation history.
	var newPID int32
	proj, projErr := s.sessionProject(projectID, worktree)
	if projErr == nil && proj != nil && worktree != "" && providerRef != "" {
		tmp := filepath.Join(s.dataDir, "sessions", id, "tmp")
		_ = os.MkdirAll(tmp, 0o700)
		files := s.attachmentsDir(id)
		_ = os.MkdirAll(files, 0o700)
		env := append(shellenv.Env(tmp), brandenv.Both("SESSION", id)...)
		if base, err := s.st.SessionPorts(id); err == nil {
			env = append(env, brandenv.Prefix+"PORT_BASE="+strconv.Itoa(base), brandenv.Prefix+"PORT_COUNT="+strconv.Itoa(portBlock))
		}
		env = append(env, brandenv.Prefix+"WORKTREE="+worktree)
		spec := provider.StartSpec{
			WorkDir:      worktree,
			ModelScope:   projectID + "/" + id,
			TempDir:      tmp,
			ReadDirs:     []string{files},
			Model:        model,
			Effort:       effort,
			Speed:        speed,
			Mode:         mode,
			ACPAutoAllow: acpAutoAllow,
			Title:        title,
			AutoTitle:    autoTitle,
			Env:          env,
			Gate:         s.gate(l),
			Project:      proj.ID,
			Ceiling:      claudeCeiling(agent, proj),
			ResumeRef:    providerRef,
			Standby:      true,
		}
		if s.mcp != nil {
			spec.MCPServers = append(spec.MCPServers, s.mcp(id)...)
		}
		if len(savedMCP) > 0 {
			spec.MCPServers = append(spec.MCPServers, savedMCP...)
		}
		spec.Instructions = combineInstructions(workspacePrompt(proj.Path), savedInstructions)
		if s.requester != nil {
			spec.Requester = s.requester(createdBy)
		}
		var releaseAccount func()
		if s.accountEnv != nil {
			extra, rel, aerr := s.accountEnv(agent, account)
			if aerr == nil {
				releaseAccount = rel
				spec.Env = append(spec.Env, extra...)
			}
		}
		newPS, startErr := prov.Start(context.Background(), spec)
		if releaseAccount != nil {
			releaseAccount()
		}
		if startErr == nil && newPS != nil {
			pgStart := provider.ProcStart(newPS.Pgid())
			l.mu.Lock()
			if l.sess == nil && l.row.Status == sessionv1.SessionStatus_SESSION_STATUS_IDLE {
				l.sess = newPS
				l.row.Pgid, l.row.PgidStart = newPS.Pgid(), pgStart
				l.idleSince = time.Now()
				newPID = int32(newPS.Pgid())
				l.mu.Unlock()
				go s.pump(l, newPS)
			} else {
				l.mu.Unlock()
				_ = newPS.Close()
			}
		} else if startErr != nil {
			s.log.Warn("standby relaunch after restart deferred to next turn", "session", id, "agent", agent, "err", startErr)
		}
	}

	s.emit(l, &sessionv1.SessionEvent{
		Kind: &sessionv1.SessionEvent_SessionRestarted{
			SessionRestarted: &sessionv1.SessionRestarted{
				PreviousPid: prevPID,
				NewPid:      newPID,
				By:          p.ID(),
			},
		},
	})
	s.storeRow(l, false)
	s.audit.Log(AuditRecord{
		Kind:     "session.restart",
		Subject:  p.ID(),
		Session:  id,
		Decision: "allow",
		Detail:   fmt.Sprintf("agent=%s prev_pid=%d new_pid=%d", agent, prevPID, newPID),
	})
	l.mu.Lock()
	sess := s.toProto(l.row)
	l.mu.Unlock()
	return &sessionv1.RestartSessionResponse{
		Session:     sess,
		PreviousPid: prevPID,
		NewPid:      newPID,
	}, nil
}

func combineInstructions(parts ...string) string {
	var out string
	for _, part := range parts {
		if part == "" {
			continue
		}
		if out != "" {
			out += "\n\n"
		}
		out += part
	}
	return out
}
