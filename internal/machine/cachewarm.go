package machine

import (
	"cmp"
	"context"
	"fmt"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"sync"
	"time"

	"connectrpc.com/connect"
	"google.golang.org/protobuf/types/known/timestamppb"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/agyapp"
	"github.com/samir2015dzh/aide/internal/brandenv"
	"github.com/samir2015dzh/aide/internal/provider"
	"github.com/samir2015dzh/aide/internal/reason"
	"github.com/samir2015dzh/aide/internal/shellenv"
)

const (
	cacheTTLSeconds            = 300
	cacheTTLDuration           = 300 * time.Second
	minCacheContextTokens      = 4096
	cacheRetainedFloor         = 0.70
	gemini4SmallDeltaExemption = 2050
	maxAutoWarmupsPerTurn      = 3

	cacheWarmupPrompt = "Reply OK only to keep the prompt cache warm. Do not call any tools or modify any files."
)

type warmupCapture struct {
	mu    sync.Mutex
	done  chan struct{}
	usage provider.Usage
	err   string
	once  sync.Once
}

func (w *warmupCapture) setErr(msg string) {
	if w == nil {
		return
	}
	w.mu.Lock()
	w.err = msg
	w.mu.Unlock()
}

func (w *warmupCapture) setErrIfEmpty(msg string) {
	if w == nil {
		return
	}
	w.mu.Lock()
	if w.err == "" {
		w.err = msg
	}
	w.mu.Unlock()
}

func (w *warmupCapture) complete(u provider.Usage, isErr bool, errMsg string) {
	if w == nil {
		return
	}
	w.mu.Lock()
	w.usage = u
	if isErr && w.err == "" {
		w.err = errMsg
	}
	w.mu.Unlock()
	w.finish()
}

func (w *warmupCapture) snapshot() (provider.Usage, string) {
	if w == nil {
		return provider.Usage{}, ""
	}
	w.mu.Lock()
	defer w.mu.Unlock()
	return w.usage, w.err
}

func (w *warmupCapture) finish() {
	if w != nil {
		w.once.Do(func() { close(w.done) })
	}
}

func isGemini4Model(model string) bool {
	m := strings.ToLower(strings.TrimSpace(model))
	return strings.Contains(m, "gemini-4") || strings.Contains(m, "gemini 4")
}

// noteAntigravityTurnCache updates prompt cache tracking and classifies cache
// drops on finishTurn for Antigravity sessions (工单 #214). Caller holds l.mu.
func (s *Sessions) noteAntigravityTurnCacheLocked(l *live, tc *sessionv1.TurnCompleted, now time.Time) {
	if l.row.Agent != "antigravity" || tc == nil || tc.Usage == nil {
		return
	}
	if !l.row.metaLoaded {
		l.row.meta = s.loadSessionMeta(l.id)
		l.row.metaLoaded = true
	}
	u := tc.Usage
	curCtx := u.ContextTokens
	if curCtx == 0 {
		curCtx = u.InputTokens
	}
	if u.InputTokens == 0 && u.CacheReadTokens == 0 && curCtx == 0 {
		return
	}
	curModel := cmp.Or(l.row.AgentModel, l.row.Model)
	prevCtx := l.row.meta.PrevContextTokens
	prevModel := l.row.meta.PrevModel
	prevAt := l.row.meta.LastCacheAt

	if prevCtx >= minCacheContextTokens {
		retainedRatio := float64(u.CacheReadTokens) / float64(prevCtx)
		smallGemini4Delta := isGemini4Model(curModel) &&
			u.CacheReadTokens > 0 &&
			prevCtx >= u.CacheReadTokens &&
			prevCtx-u.CacheReadTokens < gemini4SmallDeltaExemption
		if retainedRatio < cacheRetainedFloor && !smallGemini4Delta {
			var wasted uint64
			if prevCtx > u.CacheReadTokens {
				wasted = prevCtx - u.CacheReadTokens
			}
			switch {
			case prevModel != "" && curModel != "" && !strings.EqualFold(prevModel, curModel):
				l.row.meta.LastDropCause = "model_switch"
			case curCtx > 0 && float64(curCtx) < float64(prevCtx)*0.75:
				l.row.meta.LastDropCause = "compaction_or_truncation"
			case !prevAt.IsZero() && now.Sub(prevAt) >= cacheTTLDuration:
				l.row.meta.LastDropCause = "ttl_idle_expiry"
			default:
				l.row.meta.LastDropCause = "prefix_drift"
			}
			l.row.meta.LastDropWastedTokens = wasted
		}
	}

	l.row.meta.LastCacheAt = now
	if curCtx > 0 {
		l.row.meta.PrevContextTokens = curCtx
	}
	if curModel != "" {
		l.row.meta.PrevModel = curModel
	}
	l.row.meta.AutoWarmupsThisTurn = 0
	l.row.meta.ColdMissTripped = false
}

func buildLiveCacheStatus(contextTokens uint64, meta sessionMeta, now time.Time) *sessionv1.SessionCacheStatus {
	if now.IsZero() {
		now = time.Now()
	}
	if contextTokens == 0 {
		contextTokens = meta.PrevContextTokens
	}
	cs := &sessionv1.SessionCacheStatus{
		TtlSeconds:           cacheTTLSeconds,
		ContextTokens:        contextTokens,
		WarmupCount:          meta.WarmupCount,
		WarmupInputTokens:    meta.WarmupInputTokens,
		WarmupOutputTokens:   meta.WarmupOutputTokens,
		AutoWarmup:           meta.AutoWarmup,
		LastDropCause:        meta.LastDropCause,
		LastDropWastedTokens: meta.LastDropWastedTokens,
	}
	if !meta.LastCacheAt.IsZero() {
		cs.LastRequestAt = timestamppb.New(meta.LastCacheAt)
	}
	if contextTokens == 0 && meta.LastCacheAt.IsZero() {
		cs.Warmth = "unknown"
		cs.UnavailableReason = "no token usage or request timestamp recorded yet"
		return cs
	}
	if contextTokens > 0 && contextTokens < minCacheContextTokens {
		cs.Warmth = "under_threshold"
		return cs
	}
	if meta.LastCacheAt.IsZero() {
		cs.Warmth = "unknown"
		cs.UnavailableReason = "last request timestamp unavailable"
		return cs
	}
	expiresAt := meta.LastCacheAt.Add(cacheTTLDuration)
	cs.ExpiresAt = timestamppb.New(expiresAt)
	idle := now.Sub(meta.LastCacheAt)
	if idle < 0 {
		idle = 0
	}
	switch {
	case idle < 60*time.Second:
		cs.Warmth = "hot"
	case idle < cacheTTLDuration:
		cs.Warmth = "warm"
	default:
		cs.Warmth = "cold"
	}
	return cs
}

// SetAutoWarmup toggles automatic prompt cache keepalive on a session (工单 #214).
func (s *Sessions) SetAutoWarmup(_ context.Context, p *Principal, id string, auto bool) (*sessionv1.Session, error) {
	l, _, err := s.find(p, id, p.Kind != PrincipalOwner)
	if err != nil {
		return nil, err
	}
	if l == nil {
		return nil, cerr(connect.CodeFailedPrecondition, "session %s is archived (read-only); unarchive it first", id)
	}
	l.mu.Lock()
	if !l.row.metaLoaded {
		l.row.meta = s.loadSessionMeta(id)
		l.row.metaLoaded = true
	}
	l.row.meta.AutoWarmup = auto
	if auto {
		l.row.meta.ColdMissTripped = false
	}
	s.saveSessionMeta(id, l.row.meta)
	row := snapshotRow(l.row)
	l.mu.Unlock()

	s.audit.Log(AuditRecord{
		Kind:     "session.auto_warmup",
		Subject:  p.ID(),
		Session:  id,
		Decision: "allow",
		Detail:   fmt.Sprintf("auto_warmup=%v", auto),
	})
	s.changed(id)
	return s.toProto(row), nil
}

// WarmCache sends a silent keepalive ping on an idle Antigravity session to
// refresh its prompt cache TTL without adding user/agent chat bubbles (工单 #214).
func (s *Sessions) WarmCache(ctx context.Context, p *Principal, id string) (*sessionv1.Session, error) {
	l, r, err := s.find(p, id, p.Kind != PrincipalOwner)
	if err != nil {
		return nil, err
	}
	if r.Agent != "antigravity" {
		return nil, cerr(connect.CodeFailedPrecondition, "prompt cache warmup is only supported for Antigravity sessions")
	}
	if l == nil {
		return nil, cerr(connect.CodeFailedPrecondition, "session %s is archived (read-only); unarchive it first", id)
	}
	return s.execWarmCache(ctx, p.ID(), l, false)
}

func (s *Sessions) maybeAutoWarmLocked(l *live, now time.Time) bool {
	if l.row.Agent != "antigravity" || l.row.Status != sessionv1.SessionStatus_SESSION_STATUS_IDLE {
		return false
	}
	if l.warming || l.rollback != nil || l.row.ProviderRef == "" {
		return false
	}
	if !l.row.metaLoaded {
		l.row.meta = s.loadSessionMeta(l.id)
		l.row.metaLoaded = true
	}
	m := l.row.meta
	if !m.AutoWarmup || m.ColdMissTripped || m.AutoWarmupsThisTurn >= maxAutoWarmupsPerTurn || m.LastCacheAt.IsZero() {
		return false
	}
	ctxTok := max(m.PrevContextTokens, l.row.Progress.GetUsage().GetContextTokens())
	if ctxTok < minCacheContextTokens {
		return false
	}
	rem := m.LastCacheAt.Add(cacheTTLDuration).Sub(now)
	return rem >= 10*time.Second && rem <= 60*time.Second
}

func (s *Sessions) runAutoWarm(ctx context.Context, l *live) {
	if s.paused() {
		return
	}
	if paused, _ := s.agentPausedUntil("antigravity"); paused {
		return
	}
	// One warm-up of the agent at a time (工单 #222): a quota warm-up runs.
	if s.quotaWarming != nil && s.quotaWarming("antigravity") {
		return
	}
	wctx, cancel := context.WithTimeout(ctx, 45*time.Second)
	defer cancel()
	_, _ = s.execWarmCache(wctx, "auto", l, true)
}

func (s *Sessions) execWarmCache(ctx context.Context, subject string, l *live, auto bool) (*sessionv1.Session, error) {
	if s.paused() {
		return nil, reason.New(connect.CodeUnavailable, "machine_paused", "this machine is paused by its owner")
	}
	if paused, _ := s.agentPausedUntil("antigravity"); paused {
		return nil, reason.New(connect.CodeFailedPrecondition, "agent_paused", "antigravity is paused on this machine")
	}

	l.mu.Lock()
	if !l.row.metaLoaded {
		l.row.meta = s.loadSessionMeta(l.id)
		l.row.metaLoaded = true
	}
	if l.row.Status != sessionv1.SessionStatus_SESSION_STATUS_IDLE && l.row.Status != sessionv1.SessionStatus_SESSION_STATUS_CRASHED {
		st := l.row.Status
		l.mu.Unlock()
		return nil, reason.New(connect.CodeFailedPrecondition, "turn_in_progress", fmt.Sprintf("session %s has a turn in progress (%s)", l.id, phaseOf(st)))
	}
	if l.warming {
		l.mu.Unlock()
		return nil, reason.New(connect.CodeFailedPrecondition, "warmup_in_progress", "a prompt cache warmup is already running")
	}
	if l.rollback != nil {
		l.mu.Unlock()
		return nil, reason.New(connect.CodeFailedPrecondition, "turn_in_progress", fmt.Sprintf("session %s is being rolled back", l.id))
	}
	if l.row.ProviderRef == "" {
		l.mu.Unlock()
		return nil, cerr(connect.CodeFailedPrecondition, "session %s has no provider conversation to warm yet", l.id)
	}
	ps := l.sess
	if ps != nil {
		select {
		case <-ps.Done():
			ps = nil
			l.sess, l.row.Pgid = nil, 0
		default:
		}
	}
	wc := &warmupCapture{done: make(chan struct{})}
	warmDone := make(chan struct{})
	l.warming = true
	l.warmDone = warmDone
	l.warmTurn = wc
	id := l.id
	projectID := l.row.ProjectID
	workDir := l.row.Worktree
	providerRef := l.row.ProviderRef
	model := l.row.Model
	agentModel := l.row.AgentModel
	effort := l.row.Effort
	mode := l.row.Mode
	title := l.row.Title
	autoTitle := l.row.meta.TitleBy == ""
	account := l.row.Account
	autoAllow := l.row.meta.AcpAutoAllow
	prevCtx := max(l.row.meta.PrevContextTokens, l.row.Progress.GetUsage().GetContextTokens())
	l.mu.Unlock()

	defer func() {
		l.mu.Lock()
		if l.warmTurn == wc {
			l.warmTurn = nil
		}
		l.warming = false
		l.warmDone = nil
		l.mu.Unlock()
		close(warmDone)
	}()

	var startErr error
	if ps != nil {
		startErr = ps.Send(ctx, provider.Input{Text: cacheWarmupPrompt})
	} else {
		ps, startErr = s.startWarmupProcess(ctx, l, projectID, workDir, providerRef, model, effort, mode, title, account, autoAllow, autoTitle)
	}

	if startErr != nil {
		wc.setErr(startErr.Error())
		wc.finish()
	} else {
		select {
		case <-wc.done:
		case <-ctx.Done():
			// Detach and close the process before releasing l.warmTurn/l.warming
			// so delayed warmup output cannot leak into a subsequent user turn.
			l.mu.Lock()
			detach := ps != nil && l.sess == ps
			if detach {
				l.sess = nil
				l.row.Pgid = 0
			}
			l.mu.Unlock()
			if ps != nil {
				_ = ps.Interrupt(context.Background())
				if detach {
					_ = ps.Close()
				}
			}
			wc.setErrIfEmpty(ctx.Err().Error())
			wc.finish()
		}
	}

	now := time.Now()
	u, wcErr := wc.snapshot()
	effModel := cmp.Or(agentModel, model)
	costUSD := u.CostUSD
	costEst := false
	if costUSD == 0 && (u.InputTokens > 0 || u.OutputTokens > 0) {
		cached := u.CacheReadTokens + u.CacheWriteTokens
		uncached := uint64(0)
		if u.InputTokens > cached {
			uncached = u.InputTokens - cached
		}
		if est, ok := agyapp.EstimateReferenceCost(effModel, uncached, u.CacheReadTokens, u.CacheWriteTokens, u.OutputTokens); ok {
			costUSD = est
			costEst = true
		}
	}
	uProto := &sessionv1.Usage{
		InputTokens:      u.InputTokens,
		OutputTokens:     u.OutputTokens,
		CacheReadTokens:  u.CacheReadTokens,
		CacheWriteTokens: u.CacheWriteTokens,
		ThinkingTokens:   u.ThinkingTokens,
		CostUsd:          costUSD,
		CostEstimated:    costEst,
		ContextTokens:    u.ContextTokens,
		TtftMs:           u.TtftMs,
		StreamingMs:      u.StreamingMs,
	}

	hit := wcErr == "" && u.CacheReadTokens > 0
	if wcErr == "" && prevCtx >= minCacheContextTokens && u.CacheReadTokens > 0 {
		hit = float64(u.CacheReadTokens) >= float64(prevCtx)*0.5
	}

	l.mu.Lock()
	if wcErr == "" {
		l.row.meta.WarmupCount++
		l.row.meta.WarmupInputTokens += u.InputTokens
		l.row.meta.WarmupOutputTokens += u.OutputTokens
		l.row.meta.LastCacheAt = now
		if u.ContextTokens > 0 {
			l.row.meta.PrevContextTokens = u.ContextTokens
		}
		if auto {
			l.row.meta.AutoWarmupsThisTurn++
		}
		if prevCtx >= minCacheContextTokens && !hit {
			l.row.meta.ColdMissTripped = true
		}
	} else if auto {
		l.row.meta.ColdMissTripped = true
	}
	if auto { // asked for by nobody: the agent at work between turns (工单 #243)
		l.noteOffTurnLocked(now, provider.Usage{InputTokens: u.InputTokens, OutputTokens: u.OutputTokens, CostUSD: costUSD})
	}
	l.idleSince = now
	s.saveSessionMeta(id, l.row.meta)
	row := snapshotRow(l.row)
	l.mu.Unlock()

	s.emit(l, &sessionv1.SessionEvent{
		Kind: &sessionv1.SessionEvent_CacheWarmup{
			CacheWarmup: &sessionv1.CacheWarmupEvent{
				Auto:  auto,
				Usage: uProto,
				Hit:   hit,
				Error: wcErr,
			},
		},
	})
	_ = s.w.sync(writeOp{})
	if !auto {
		s.audit.Log(AuditRecord{
			Kind:     "session.cache_warmup",
			Subject:  subject,
			Session:  id,
			Decision: "allow",
			Detail:   fmt.Sprintf("hit=%v in=%d cache_read=%d err=%q", hit, u.InputTokens, u.CacheReadTokens, wcErr),
		})
	}
	s.changed(id)
	return s.toProto(row), nil
}

func (s *Sessions) startWarmupProcess(
	ctx context.Context,
	l *live,
	projectID, workDir, providerRef, model, effort, mode, title, account, autoAllow string, autoTitle bool,
) (provider.Session, error) {
	prov := s.provider("antigravity")
	if prov == nil {
		return nil, fmt.Errorf("antigravity provider unavailable")
	}
	proj, err := s.st.Project(projectID)
	if err != nil || proj == nil {
		return nil, fmt.Errorf("project %q no longer exists", projectID)
	}
	if workDir == "" {
		if proj.InPlace() {
			workDir = proj.Path
		} else {
			if !s.ws.Exists(l.id) {
				if err := s.ws.Restore(ctx, proj.Path, l.id); err != nil {
					return nil, err
				}
			}
			workDir = s.ws.Path(l.id)
		}
	}
	tmp := filepath.Join(s.dataDir, "sessions", l.id, "tmp")
	_ = os.MkdirAll(tmp, 0o700)
	files := s.attachmentsDir(l.id)
	_ = os.MkdirAll(files, 0o700)
	env := append(shellenv.Env(tmp), brandenv.Both("SESSION", l.id)...)
	if base, perr := s.st.SessionPorts(l.id); perr == nil {
		env = append(env, brandenv.Prefix+"PORT_BASE="+strconv.Itoa(base), brandenv.Prefix+"PORT_COUNT="+strconv.Itoa(portBlock))
	}
	env = append(env, brandenv.Prefix+"WORKTREE="+workDir)
	if s.accountEnv != nil {
		extra, release, aerr := s.accountEnv("antigravity", account)
		if aerr != nil {
			return nil, aerr
		}
		defer release()
		env = append(env, extra...)
	}

	l.mu.Lock()
	rowSpeed := l.row.Speed
	createdBy := l.row.CreatedBy
	l.mu.Unlock()

	spec := provider.StartSpec{
		WorkDir:      workDir,
		ModelScope:   projectID + "/" + l.id,
		TempDir:      tmp,
		Prompt:       cacheWarmupPrompt,
		ReadDirs:     []string{files},
		Model:        model,
		Effort:       effort,
		Speed:        rowSpeed,
		Mode:         mode,
		ResumeRef:    providerRef,
		ACPAutoAllow: autoAllow,
		Title:        title,
		AutoTitle:    autoTitle,
		Env:          env,
		Gate:         s.gate(l),
		Instructions: workspacePrompt(proj.Path),
		Project:      proj.ID,
	}
	if s.mcp != nil {
		spec.MCPServers = s.mcp(l.id)
	}
	if s.requester != nil {
		spec.Requester = s.requester(createdBy)
	}
	ps, err := prov.Start(ctx, spec)
	if err != nil {
		return nil, err
	}
	pgStart := provider.ProcStart(ps.Pgid())
	l.mu.Lock()
	l.sess = ps
	l.row.Pgid, l.row.PgidStart = ps.Pgid(), pgStart
	l.procStarted = time.Now()
	l.idleSince = time.Now()
	mProcs.Add(1)
	l.mu.Unlock()
	go s.pump(l, ps)
	return ps, nil
}
