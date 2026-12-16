package identity

import (
	"regexp"
	"strings"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
)

// The two kinds of agent (所有者 2026-11-22, 工单 #26/#49): a personal agent
// (Muse, Grok Bot) is the owner's and follows the account; a coding agent on
// a machine (DSH, Claude Desktop, Claude Code, Codex, WorkBuddy) follows that
// machine. The same rule as the apps' (@aide/core grantCategory), from the
// name an agent was given: "DSH on work-pc" or "client@work-pc" is a coding
// agent on the machine work-pc, a coding agent's name alone (Codex) is one
// too, anything else is personal.

const (
	CategoryPersonal = "personal"
	CategoryLocal    = "local"
)

var (
	onMachine   = regexp.MustCompile(`(?i)^(.+?)\s+on\s+(.+)$`)
	atMachine   = regexp.MustCompile(`^[^@\s]+@(\S+)$`)
	codingAgent = regexp.MustCompile(`(?i)\b(dsh|deepseek|claude code|codex|workbuddy|codebuddy|gemini cli|copilot cli|opencode|qwen code|kimi cli|aide cli)\b`)
	trailing    = regexp.MustCompile(`\s*\([^()]*\)$`)
	// The personal agents the apps know by name (@aide/ui personalAgents).
	personalNames = []string{"grok bot", "muse", "chatgpt", "claude", "openclaw", "cursor"}
)

// AgentCategory is the kind of agent named name, and the machine (of
// machines) it runs on when the name says.
func AgentCategory(name string, machines []string) (category, machine string) {
	tail := ""
	if m := onMachine.FindStringSubmatch(name); m != nil {
		tail = m[2]
	} else if m := atMachine.FindStringSubmatch(name); m != nil {
		tail = m[1]
	}
	for _, n := range machines {
		if tail != "" && strings.EqualFold(strings.TrimSpace(tail), n) {
			return CategoryLocal, n
		}
	}
	base := strings.ToLower(strings.TrimSpace(trailing.ReplaceAllString(name, "")))
	for _, p := range personalNames {
		if base == p {
			return CategoryPersonal, ""
		}
	}
	if codingAgent.MatchString(name) || strings.HasPrefix(strings.ToLower(name), "client@") {
		return CategoryLocal, strings.TrimSpace(tail)
	}
	return CategoryPersonal, ""
}

// IsPersonalAgent reports whether the client a grant is for is a personal
// agent of the owner's: what the owner filed it as (client_category), else
// what its name tells (AgentCategory). Aide's own command line on a machine
// is a connection, never one. A machine does not know every machine name the
// apps match "X on <machine>" and "x@<machine>" against, so here such a name
// is a coding agent on a machine unless the owner filed it as personal: what
// the kind allows (工单 #284, #285) is never given on a guess.
func IsPersonalAgent(label, category string) bool {
	if IsAideClient(label) {
		return false
	}
	switch category {
	case CategoryPersonal:
		return true
	case CategoryLocal:
		return false
	}
	if strings.TrimSpace(label) == "" || onMachine.MatchString(label) || atMachine.MatchString(label) {
		return false
	}
	c, _ := AgentCategory(label, nil)
	return c == CategoryPersonal
}

// PersonalAgent is IsPersonalAgent for g's client (false for no grant). The
// kind decides two things: a personal agent acts for the owner, so it may
// interrupt and archive the account's sessions as the owner may, not only
// those it started (工单 #284, 所有者 2026-12-16); and its handling of a
// turn's receipt counts as the owner having seen the turn (工单 #285).
func PersonalAgent(g *identityv1.Grant) bool {
	return g != nil && IsPersonalAgent(g.GetClientLabel(), g.GetClientCategory())
}
