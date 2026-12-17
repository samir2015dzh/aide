package acp

import (
	"sync"

	"github.com/samir2015dzh/aide/internal/provider"
	"github.com/samir2015dzh/aide/internal/provider/acp/dshnative"
)

// DSH says nothing over ACP when it compacts a session's context (its
// updates are messages, thoughts, tool calls and usage): it writes the
// compaction in the session's log, and the context it reports next
// (usage_update.used) is smaller. A drop sends Aide to the log, and each
// compaction finished there since this process started is told once
// (工单 #292). The log may be written after DSH reports: one not there
// yet is looked for again as the turn ends.
type dshCompact struct {
	mu      sync.Mutex
	since   int64  // Unix ms: when this process started
	used    uint64 // the last usage_update's used
	told    int    // compactions told
	pending bool   // the context dropped, and no compaction was told since
}

// dshUsed is what a usage_update of DSH's said the context holds.
func (s *session) dshUsed(used uint64) {
	c := &s.compact
	c.mu.Lock()
	defer c.mu.Unlock()
	if used == 0 {
		return
	}
	if c.used > 0 && used < c.used {
		c.pending = true
		s.dshCompactionsLocked(true)
	}
	c.used = used
}

// dshTurnEnded looks again for a compaction the context's drop pointed
// to, as the turn ends.
func (s *session) dshTurnEnded() {
	c := &s.compact
	c.mu.Lock()
	defer c.mu.Unlock()
	if c.pending {
		s.dshCompactionsLocked(false)
		c.pending = false
	}
}

// dshCompactionsLocked tells the compactions in the log not told yet
// (s.compact.mu held); mid-turn, after what the agent wrote before them
// (as a tool call does, its message so far is one).
func (s *session) dshCompactionsLocked(midTurn bool) {
	c := &s.compact
	home, err := dshnative.Home(s.env)
	if err != nil {
		return
	}
	n, err := dshnative.Compactions(home, s.sessionID, c.since)
	if err != nil || n <= c.told {
		return
	}
	if midTurn {
		s.flush()
	}
	for ; c.told < n; c.told++ {
		s.emit(provider.Event{Kind: provider.EventCompacted})
	}
	c.pending = false
}
