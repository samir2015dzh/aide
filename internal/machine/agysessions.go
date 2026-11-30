package machine

import (
	"cmp"
	"context"
	"errors"
	"os"
	"path/filepath"
	"runtime"
	"slices"
	"strings"
	"time"

	"connectrpc.com/connect"

	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/agyapp"
	"github.com/samir2015dzh/aide/internal/shellenv"
)

// The conversations the Antigravity app keeps here (工单 #184, #207, #208;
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

func (s *adminService) SearchAntigravitySessions(ctx context.Context, req *machinev1.SearchAntigravitySessionsRequest) (*machinev1.SearchAntigravitySessionsResponse, error) {
	if principalFrom(ctx).Kind != PrincipalOwner {
		return nil, connect.NewError(connect.CodePermissionDenied, errors.New("owner only"))
	}
	return s.n.SearchAntigravitySessions(req), nil
}

func sameCleanPath(a, b string) bool {
	ca, cb := filepath.Clean(a), filepath.Clean(b)
	if runtime.GOOS == "windows" {
		return strings.EqualFold(ca, cb)
	}
	return ca == cb
}

func isPathInside(child, root string) bool {
	if strings.TrimSpace(child) == "" || strings.TrimSpace(root) == "" {
		return false
	}
	cc, cr := filepath.Clean(child), filepath.Clean(root)
	if runtime.GOOS == "windows" {
		cc, cr = strings.ToLower(cc), strings.ToLower(cr)
	}
	if cc == cr {
		return true
	}
	sep := string(filepath.Separator)
	if !strings.HasSuffix(cr, sep) {
		cr += sep
	}
	return strings.HasPrefix(cc, cr)
}

// agyFolders gathers existing Antigravity archive folders from the active
// Antigravity account environment and the login shell environment (工单 #207).
func (n *Machine) agyFolders() []string {
	if n == nil {
		return existingAgyFolders(agyapp.FoldersFor(shellenv.Environ()))
	}
	return n.agyFoldersForAccount(n.activeAccount("antigravity"))
}

func (n *Machine) agyFoldersForAccount(account string) []string {
	var candidates []string
	if n != nil {
		if env, release, err := n.accountEnv("antigravity", account); err == nil {
			if release != nil {
				release()
			}
			if len(env) > 0 {
				merged := append(slices.Clone(shellenv.Environ()), env...)
				candidates = append(candidates, agyapp.FoldersFor(merged)...)
			}
		}
	}
	candidates = append(candidates, agyapp.FoldersFor(shellenv.Environ())...)
	return existingAgyFolders(candidates)
}

func existingAgyFolders(candidates []string) []string {
	var out []string
	for _, dir := range candidates {
		if dir == "" {
			continue
		}
		if st, err := os.Stat(dir); err != nil || !st.IsDir() {
			continue
		}
		if !slices.ContainsFunc(out, func(x string) bool { return sameCleanPath(x, dir) }) {
			out = append(out, dir)
		}
	}
	return out
}

func (n *Machine) managedProviderRefs() map[string]bool {
	refs, err := n.st.ProviderRefs()
	if err != nil || refs == nil {
		refs = map[string]bool{}
	}
	if n.sessions != nil {
		n.sessions.mu.Lock()
		ls := make([]*live, 0, len(n.sessions.live))
		for _, l := range n.sessions.live {
			ls = append(ls, l)
		}
		n.sessions.mu.Unlock()
		for _, l := range ls {
			l.mu.Lock()
			if l.row.ProviderRef != "" {
				refs[l.row.ProviderRef] = true
			}
			l.mu.Unlock()
		}
	}
	return refs
}

func (n *Machine) isManagedAgyWorktree(cwd string) bool {
	if cwd == "" || n == nil || n.sessions == nil || n.sessions.ws == nil || n.sessions.ws.root == "" {
		return false
	}
	return isPathInside(cwd, n.sessions.ws.root)
}

// AntigravitySessions lists the app's conversations here, deduplicating
// Aide-managed ACP sessions by provider_ref and Aide worktrees (工单 #184, #207).
func (n *Machine) AntigravitySessions() *machinev1.ListAntigravitySessionsResponse {
	folders := n.agyFolders()
	if len(folders) == 0 {
		return &machinev1.ListAntigravitySessionsResponse{}
	}
	refs := n.managedProviderRefs()
	all := agyapp.ListFolders(folders)
	filtered := make([]*machinev1.AntigravitySession, 0, len(all))
	for _, s := range all {
		if refs[s.GetSessionId()] || n.isManagedAgyWorktree(s.GetCwd()) {
			continue
		}
		filtered = append(filtered, s)
	}
	return &machinev1.ListAntigravitySessionsResponse{Sessions: filtered, Folder: folders[0]}
}

// ReadAntigravitySession reads one and pages through its conversation as
// ListEvents does, attaching detailed AntigravitySessionStats (工单 #207, #208).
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
	folders := n.agyFolders()
	if len(folders) == 0 {
		return nil, cerr(connect.CodeNotFound, "the Antigravity app keeps no conversations on this machine")
	}
	s, evs, stats, err := agyapp.ReadFolders(folders, req.SessionId, time.Now())
	if errors.Is(err, agyapp.ErrNoSession) {
		return nil, cerr(connect.CodeNotFound, "the Antigravity app has no conversation %q here", req.SessionId)
	}
	if err != nil {
		return nil, err
	}
	res := &machinev1.ReadAntigravitySessionResponse{Session: s, Stats: stats}
	res.Events, res.HasMoreBefore, res.HasMoreAfter = eventPage(evs, req.AfterSeq, req.BeforeSeq, limit)
	if req.View == sessionv1.EventView_EVENT_VIEW_BASIC {
		for i, e := range res.Events {
			res.Events[i] = BasicEvent(e)
		}
	}
	return res, nil
}

// SearchAntigravitySessions searches across both local Antigravity app archives
// and Aide-managed Antigravity sessions on this machine (工单 #208).
func (n *Machine) SearchAntigravitySessions(req *machinev1.SearchAntigravitySessionsRequest) *machinev1.SearchAntigravitySessionsResponse {
	query := strings.TrimSpace(req.GetQuery())
	if query == "" {
		return &machinev1.SearchAntigravitySessionsResponse{}
	}
	limit := int(req.GetLimit())
	if limit <= 0 {
		limit = 40
	} else if limit > 200 {
		limit = 200
	}

	folders := n.agyFolders()
	refs := n.managedProviderRefs()
	var hits []*machinev1.AntigravitySearchHit

	if len(folders) > 0 {
		for _, h := range agyapp.SearchArchive(folders, query, req.GetScope(), limit, refs) {
			if n.isManagedAgyWorktree(h.GetCwd()) {
				continue
			}
			hits = append(hits, h)
		}
	}

	if n.sessions != nil && n.st != nil {
		_ = n.sessions.w.sync(writeOp{})
		rows, _ := n.st.Sessions("agent = ?", "antigravity")
		for _, r := range rows {
			evs, err := n.sessions.allEvents(r.ID)
			if err != nil || len(evs) == 0 {
				continue
			}
			sp := n.sessions.toProto(r)
			for _, h := range agyapp.SearchSessionEvents(sp, evs, query, req.GetScope(), 5) {
				if h.Cwd == "" {
					h.Cwd = r.Worktree
				}
				hits = append(hits, h)
			}
		}
	}

	slices.SortStableFunc(hits, func(a, b *machinev1.AntigravitySearchHit) int {
		if c := b.GetTimestamp().AsTime().Compare(a.GetTimestamp().AsTime()); c != 0 {
			return c
		}
		if c := strings.Compare(a.GetSessionId(), b.GetSessionId()); c != 0 {
			return c
		}
		return cmp.Compare(b.GetEventSeq(), a.GetEventSeq())
	})
	if len(hits) > limit {
		hits = hits[:limit]
	}
	return &machinev1.SearchAntigravitySessionsResponse{Hits: hits}
}

func (s *Sessions) agyFoldersFor(account string) []string {
	if s != nil && s.agyFolders != nil {
		return s.agyFolders(account)
	}
	return existingAgyFolders(agyapp.FoldersFor(shellenv.Environ()))
}

func (s *Sessions) allEvents(sessionID string) ([]*sessionv1.SessionEvent, error) {
	if s == nil || s.st == nil {
		return nil, nil
	}
	var all []*sessionv1.SessionEvent
	var after uint64
	for {
		batch, err := s.st.Events(sessionID, after, 1000)
		if err != nil {
			return all, err
		}
		all = append(all, batch...)
		if len(batch) < 1000 {
			break
		}
		after = batch[len(batch)-1].Seq
	}
	return all, nil
}

// SessionStats computes detailed AntigravitySessionStats for an Aide-managed
// session, merging local archive metadata and sessionMeta warmup counters (工单 #208, #214).
func (s *Sessions) SessionStats(_ context.Context, p *Principal, id string) (*sessionv1.AntigravitySessionStats, error) {
	l, r, err := s.find(p, id, false)
	if err != nil {
		return nil, err
	}
	_ = s.w.sync(writeOp{})
	var meta sessionMeta
	var model, providerRef, account, agent string
	var ctxTok uint64
	if l != nil {
		l.mu.Lock()
		if !l.row.metaLoaded {
			l.row.meta = s.loadSessionMeta(id)
			l.row.metaLoaded = true
		}
		meta = l.row.meta
		model = cmp.Or(l.row.AgentModel, l.row.Model)
		providerRef = l.row.ProviderRef
		account = l.row.Account
		agent = l.row.Agent
		ctxTok = l.row.Progress.GetUsage().GetContextTokens()
		l.mu.Unlock()
	} else {
		meta = s.metaOfRow(r)
		model = cmp.Or(r.AgentModel, r.Model)
		providerRef = r.ProviderRef
		account = r.Account
		agent = r.Agent
		ctxTok = r.Progress.GetUsage().GetContextTokens()
	}

	evs, err := s.allEvents(id)
	if err != nil {
		return nil, err
	}
	now := time.Now()
	folders := s.agyFoldersFor(account)
	stats := agyapp.ComputeStatsFromEvents(id, model, evs, folders, providerRef, meta.AutoWarmup, now)
	if meta.WarmupCount > stats.WarmupCount {
		stats.WarmupCount = meta.WarmupCount
	}
	if meta.WarmupInputTokens > stats.WarmupInputTokens {
		stats.WarmupInputTokens = meta.WarmupInputTokens
	}
	if meta.WarmupOutputTokens > stats.WarmupOutputTokens {
		stats.WarmupOutputTokens = meta.WarmupOutputTokens
	}
	if agent == "antigravity" {
		effCtx := max(ctxTok, stats.ContextUsedTokens, meta.PrevContextTokens)
		cs := buildLiveCacheStatus(effCtx, meta, now)
		if !meta.LastCacheAt.IsZero() || stats.CacheStatus == nil {
			stats.CacheStatus = cs
		} else if stats.CacheStatus != nil {
			stats.CacheStatus.AutoWarmup = meta.AutoWarmup
			stats.CacheStatus.WarmupCount = max(stats.CacheStatus.WarmupCount, meta.WarmupCount)
			stats.CacheStatus.WarmupInputTokens = max(stats.CacheStatus.WarmupInputTokens, meta.WarmupInputTokens)
			stats.CacheStatus.WarmupOutputTokens = max(stats.CacheStatus.WarmupOutputTokens, meta.WarmupOutputTokens)
			if meta.LastDropCause != "" {
				stats.CacheStatus.LastDropCause = meta.LastDropCause
				stats.CacheStatus.LastDropWastedTokens = meta.LastDropWastedTokens
			}
		}
	}
	return stats, nil
}
