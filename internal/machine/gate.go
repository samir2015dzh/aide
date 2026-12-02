package machine

import (
	"context"

	"github.com/samir2015dzh/aide/internal/provider"
)

// gate returns the tool gate for a session. A grant fully trusts its
// client, so every tool call is allowed except during cache warmup turns;
// each call is audited.
func (s *Sessions) gate(l *live) provider.Gate {
	l.mu.Lock()
	id, by := l.row.ID, l.row.CreatedBy
	l.mu.Unlock()
	return func(_ context.Context, a provider.ToolAction) provider.Decision {
		l.mu.Lock()
		warming := l.warming
		l.mu.Unlock()
		if warming {
			s.audit.Log(AuditRecord{Kind: "tool", Subject: by, Session: id, Action: string(a.Kind) + " " + a.Name + ": " + a.Summary, Decision: "deny", Detail: "cache warmup"})
			return provider.Decision{Allow: false, Reason: "cache warmup turn denies tool calls"}
		}
		s.audit.Log(AuditRecord{Kind: "tool", Subject: by, Session: id, Action: string(a.Kind) + " " + a.Name + ": " + a.Summary, Decision: "allow"})
		return provider.Decision{Allow: true}
	}
}
