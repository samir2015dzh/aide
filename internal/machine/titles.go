package machine

import (
	"fmt"

	"github.com/samir2015dzh/aide/internal/provider"
)

// Who titled a session (sessionMeta.TitleBy; "": Aide, by default, from
// its first prompt).
const (
	titleSet   = "set"   // whoever started it named it, or the owner renamed it
	titleAgent = "agent" // its agent named it
)

// agentTitle takes the name the agent gave its conversation
// (所有者 2026-12-18 裁定，工单 #292 跟进：让 Claude Code 自己改名): a
// rename is the session's title, whoever titled it before; a title the
// agent made up replaces only Aide's default. Like the owner's rename it
// is not activity: the session keeps its place in lists.
func (s *Sessions) agentTitle(l *live, e provider.Event) {
	title := provider.CleanTitle(e.Text)
	if title == "" {
		return
	}
	var from string
	took := false
	row, live, err := s.changeRow(l, true, func(r *sessionRow) bool {
		if !r.metaLoaded {
			r.meta = s.loadSessionMeta(r.ID)
			r.metaLoaded = true
		}
		if e.Generated && r.meta.TitleBy != "" {
			return false
		}
		from, took = r.Title, true
		r.Title = title
		if r.meta.TitleBy != titleAgent {
			r.meta.TitleBy = titleAgent
			s.saveSessionMeta(r.ID, r.meta)
		}
		return from != title
	})
	if err != nil {
		s.log.Warn("taking the agent's title", "session", l.id, "err", err)
		return
	}
	if !live || !took || from == title {
		return
	}
	s.audit.Log(AuditRecord{Kind: "session.rename", Subject: row.Agent, Session: row.ID, Decision: "allow",
		Detail: fmt.Sprintf("by=agent generated=%t", e.Generated)})
}
