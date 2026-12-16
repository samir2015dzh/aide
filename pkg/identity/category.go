package identity

import (
	"regexp"
	"strings"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
)

// The two kinds of agent (所有者 2026-11-22, 工单 #26/#49/#52): a personal
// agent (Muse, Grok Bot) is the owner's and follows the account; a coding
// agent on a machine (DSH, Claude Code, Codex, …) follows that machine.
var (
	kindOnMachine   = regexp.MustCompile(`(?i)^(.+?)\s+on\s+(.+)$`)
	kindAtMachine   = regexp.MustCompile(`^[^@\s]+@(\S+)$`)
	kindCodingAgent = regexp.MustCompile(`(?i)\b(dsh|deepseek|claude code|codex|workbuddy|codebuddy|gemini cli|copilot cli|opencode|qwen code|kimi cli|aide cli)\b`)
	kindSuffix      = regexp.MustCompile(`\s*\([^()]*\)$`)
	// The personal agents the apps know by name (@aide/ui personalAgents).
	kindPersonalNames = []string{"grok bot", "muse", "chatgpt", "claude", "openclaw", "cursor"}
)

// PersonalAgent reports whether g's client is one of the owner's personal
// agents: the kind the owner set for it (Grant.client_category), else what
// its name tells, as the apps tell it (@aide/core clientCategory and
// grantCategory). A machine does not know every machine name the apps match
// "X on <machine>" and "x@<machine>" against, so here such a name is a
// coding agent on a machine unless it is a personal agent's own name; the
// owner can file any agent as personal. Aide's own command line
// (client@<machine>) is never one.
//
// The kind decides one thing (工单 #284, 所有者 2026-12-16): a personal agent
// acts for the owner, so it may interrupt and archive the account's sessions
// as the owner may, not only those it started.
func PersonalAgent(g *identityv1.Grant) bool {
	if g == nil {
		return false
	}
	label := strings.TrimSpace(g.GetClientLabel())
	if IsAideClient(label) {
		return false
	}
	switch g.GetClientCategory() {
	case "personal":
		return true
	case "local":
		return false
	}
	base := strings.ToLower(strings.TrimSpace(kindSuffix.ReplaceAllString(label, "")))
	for _, n := range kindPersonalNames {
		if base == n {
			return true
		}
	}
	if kindOnMachine.MatchString(label) || kindAtMachine.MatchString(label) || kindCodingAgent.MatchString(label) {
		return false
	}
	return label != ""
}
