package machine

import (
	"cmp"
	"context"
	"encoding/json"
	"fmt"
	"strings"
	"time"

	"connectrpc.com/connect"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/provider"
)

func sessionMetaKey(id string) string      { return "session_meta/" + id }
func projectAutoAllowKey(id string) string { return "project_auto_allow/" + id }

// sessionMeta stores auxiliary per-session metadata in the kv table without
// altering existing SQLite schema migrations. Store.DeleteSession deletes
// sessionMetaKey(id) in the same transaction as sessions/events/insights.
type sessionMeta struct {
	ForkedFromSessionID  string    `json:"forked_from_session_id,omitempty"`
	ForkedFromTurn       uint32    `json:"forked_from_turn,omitempty"`
	ForkNative           bool      `json:"fork_native,omitempty"`
	RescuedFromSessionID string    `json:"rescued_from_session_id,omitempty"`
	AcpAutoAllow         string    `json:"acp_auto_allow,omitempty"`
	AutoWarmup           bool      `json:"auto_warmup,omitempty"`
	LastCacheAt          time.Time `json:"last_cache_at,omitzero"`
	PrevContextTokens    uint64    `json:"prev_context_tokens,omitempty"`
	PrevModel            string    `json:"prev_model,omitempty"`
	LastDropCause        string    `json:"last_drop_cause,omitempty"`
	LastDropWastedTokens uint64    `json:"last_drop_wasted_tokens,omitempty"`
	WarmupCount          uint32    `json:"warmup_count,omitempty"`
	WarmupInputTokens    uint64    `json:"warmup_input_tokens,omitempty"`
	WarmupOutputTokens   uint64    `json:"warmup_output_tokens,omitempty"`
	AutoWarmupsThisTurn  uint32    `json:"auto_warmups_this_turn,omitempty"`
	ColdMissTripped      bool      `json:"cold_miss_tripped,omitempty"`
	TurnEpoch            uint32    `json:"turn_epoch,omitempty"`
	// Continue On (工单 #250): where it came from, where it went on.
	ContinuedFromSessionID string `json:"continued_from_session_id,omitempty"`
	ContinuedFromMachineID string `json:"continued_from_machine_id,omitempty"`
	ContinuedToSessionID   string `json:"continued_to_session_id,omitempty"`
	ContinuedToMachineID   string `json:"continued_to_machine_id,omitempty"`
	// Cross-engine handoff (工单 #266).
	HandedOffFromSessionID string `json:"handed_off_from_session_id,omitempty"`
	HandedOffFromAgent     string `json:"handed_off_from_agent,omitempty"`
	HandedOffToSessionID   string `json:"handed_off_to_session_id,omitempty"`
	HandedOffToAgent       string `json:"handed_off_to_agent,omitempty"`
	// Saved Agent recipe metadata & runtime overrides (工单 #267).
	SavedAgentID string               `json:"saved_agent_id,omitempty"`
	SystemPrompt string               `json:"system_prompt,omitempty"`
	Skills       []string             `json:"skills,omitempty"`
	MCPServers   []provider.MCPServer `json:"mcp_servers,omitempty"`
	// Expected outputs and their last check (工单 #274, outputs.go).
	ExpectedOutputs []string         `json:"expected_outputs,omitempty"`
	OutputCheck     *outputCheckMeta `json:"output_check,omitempty"`
	// A pull request expected, why the last turn is not the end of the
	// work, and where its receipt went (工单 #277, receipts277.go).
	ExpectPullRequest bool            `json:"expect_pull_request,omitempty"`
	Unfinished        *unfinishedMeta `json:"unfinished,omitempty"`
	Receipt           *receiptMeta    `json:"receipt,omitempty"`
	// Which agents fetched the last turn's whole result (工单 #317, dshtidy.go).
	ResultRead *resultRead `json:"result_read,omitempty"`
	// What the client that started it asked for (工单 #280): its model,
	// effort and mode, "" for one it named none of.
	RequestedModel  string `json:"requested_model,omitempty"`
	RequestedEffort string `json:"requested_effort,omitempty"`
	RequestedMode   string `json:"requested_mode,omitempty"`
	// Pinned to the top of the owner's lists (工单 #295, SetPinned).
	Pinned bool `json:"pinned,omitempty"`
	// The owner put away what the last turn left broken off (工单 #306,
	// interruptions.go), until the next turn.
	InterruptionDismissed bool `json:"interruption_dismissed,omitempty"`
	// The owner's draft of its next message (工单 #296, drafts.go).
	Draft *draftMeta `json:"draft,omitempty"`
	// Who titled it (titles.go): "" Aide, by default, from its first
	// prompt; titleSet whoever started it, or the owner renaming it;
	// titleAgent its agent.
	TitleBy string `json:"title_by,omitempty"`
}

func (m sessionMeta) isZero() bool {
	if len(m.Skills) > 0 || len(m.MCPServers) > 0 || len(m.ExpectedOutputs) > 0 || m.OutputCheck != nil ||
		m.ExpectPullRequest || m.Unfinished != nil || m.Receipt != nil || m.ResultRead != nil || m.Pinned || m.InterruptionDismissed || m.Draft != nil {
		return false
	}
	return m.ForkedFromSessionID == "" && m.ForkedFromTurn == 0 && !m.ForkNative &&
		m.RescuedFromSessionID == "" && m.AcpAutoAllow == "" && !m.AutoWarmup &&
		m.LastCacheAt.IsZero() && m.PrevContextTokens == 0 && m.PrevModel == "" &&
		m.LastDropCause == "" && m.LastDropWastedTokens == 0 && m.WarmupCount == 0 &&
		m.WarmupInputTokens == 0 && m.WarmupOutputTokens == 0 && m.AutoWarmupsThisTurn == 0 &&
		!m.ColdMissTripped && m.TurnEpoch == 0 && m.ContinuedFromSessionID == "" &&
		m.ContinuedFromMachineID == "" && m.ContinuedToSessionID == "" && m.ContinuedToMachineID == "" &&
		m.HandedOffFromSessionID == "" && m.HandedOffFromAgent == "" &&
		m.HandedOffToSessionID == "" && m.HandedOffToAgent == "" &&
		m.SavedAgentID == "" && m.SystemPrompt == "" &&
		m.RequestedModel == "" && m.RequestedEffort == "" && m.RequestedMode == "" && m.TitleBy == ""
}

func (s *Sessions) loadSessionMeta(id string) sessionMeta {
	if s == nil || s.st == nil || id == "" {
		return sessionMeta{}
	}
	b, err := s.st.Get(sessionMetaKey(id))
	if err != nil || len(b) == 0 {
		return sessionMeta{}
	}
	var m sessionMeta
	if json.Unmarshal(b, &m) != nil {
		return sessionMeta{}
	}
	return m
}

func (s *Sessions) saveSessionMeta(id string, m sessionMeta) {
	if s == nil || s.st == nil || id == "" {
		return
	}
	if m.isZero() {
		_, _ = s.st.db.Exec(`DELETE FROM kv WHERE key=?`, sessionMetaKey(id))
		return
	}
	b, err := json.Marshal(m)
	if err != nil {
		return
	}
	if err := s.st.Set(sessionMetaKey(id), b); err != nil && s.log != nil {
		s.log.Warn("storing session metadata", "session", id, "err", err)
	}
}

func (s *Sessions) metaOfRow(r *sessionRow) sessionMeta {
	if r == nil {
		return sessionMeta{}
	}
	if r.metaLoaded {
		return r.meta
	}
	return s.loadSessionMeta(r.ID)
}

func normalizeAutoAllowScope(raw string) (string, error) {
	v := strings.ToLower(strings.TrimSpace(raw))
	switch v {
	case "", "off":
		return "", nil
	case "once", "session":
		return v, nil
	default:
		return "", connect.NewError(connect.CodeInvalidArgument, fmt.Errorf("acp_auto_allow must be \"\", \"off\", \"once\" or \"session\" (got %q)", raw))
	}
}

func resolveStartAutoAllow(rawReq, fallback string) (string, error) {
	v := strings.ToLower(strings.TrimSpace(rawReq))
	switch v {
	case "off":
		return "", nil
	case "":
		return fallback, nil
	default:
		return normalizeAutoAllowScope(rawReq)
	}
}

func (s *Store) ProjectAutoAllow(id string) string {
	if s == nil || id == "" {
		return ""
	}
	b, err := s.Get(projectAutoAllowKey(id))
	if err != nil || len(b) == 0 {
		return ""
	}
	scope, err := normalizeAutoAllowScope(string(b))
	if err != nil {
		return ""
	}
	return scope
}

func (s *Store) SetProjectAutoAllow(id, scope string) (bool, error) {
	p, err := s.Project(id)
	if err != nil || p == nil {
		return false, err
	}
	if scope == "" {
		_, err := s.db.Exec(`DELETE FROM kv WHERE key=?`, projectAutoAllowKey(id))
		return true, err
	}
	return true, s.Set(projectAutoAllowKey(id), []byte(scope))
}

// SetAutoAllow updates a live session's ACP scoped read-only auto-allow setting
// (工单 #210).
func (s *Sessions) SetAutoAllow(ctx context.Context, p *Principal, id, rawScope string) (*sessionv1.Session, error) {
	l, _, err := s.find(p, id, p.Kind != PrincipalOwner)
	if err != nil {
		return nil, err
	}
	if l == nil {
		return nil, cerr(connect.CodeFailedPrecondition, "session %s is archived (read-only); unarchive it first", id)
	}
	scope, err := normalizeAutoAllowScope(rawScope)
	if err != nil {
		return nil, connect.NewError(connect.CodeInvalidArgument, err)
	}
	l.mu.Lock()
	if !l.row.metaLoaded {
		l.row.meta = s.loadSessionMeta(id)
		l.row.metaLoaded = true
	}
	from := l.row.meta.AcpAutoAllow
	l.row.meta.AcpAutoAllow = scope
	s.saveSessionMeta(id, l.row.meta)
	ps := l.sess
	row := snapshotRow(l.row)
	l.mu.Unlock()

	if ps != nil {
		if setter, ok := ps.(provider.AutoAllowSetter); ok {
			setter.SetAutoAllow(scope)
		}
	}
	s.audit.Log(AuditRecord{
		Kind:     "session.auto_allow",
		Subject:  p.ID(),
		Session:  id,
		Decision: "allow",
		Detail:   fmt.Sprintf("from=%s to=%s live=%v", cmp.Or(from, "off"), cmp.Or(scope, "off"), ps != nil),
	})
	s.changed(id)
	return s.toProto(row), nil
}
