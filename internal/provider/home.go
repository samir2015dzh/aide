package provider

import (
	"slices"
	"sync/atomic"
)

// Home is the folder a coding agent keeps its own sign-in and settings in,
// when the owner chose one of its accounts in Aide (工单 #191,
// docs/agent-accounts.md): the agent is told it by an environment variable
// (Claude Code's CLAUDE_CONFIG_DIR, Codex's CODEX_HOME, Antigravity's
// GEMINI_HOME) and writes its sign-in there itself. Aide never reads,
// copies or moves what it writes. The zero value is none: the agent's
// normal home, as without accounts.
//
// It applies to what the provider runs on its own (its check, its sign-in,
// its models, its plan usage); a session is given its account's folder by
// the machine, in StartSpec.Env, so one keeps the account it started with.
type Home struct{ dir atomic.Pointer[string] }

// SetHome sets the folder from the next process on ("" the agent's own).
func (h *Home) SetHome(dir string) { h.dir.Store(&dir) }

// HomeDir is the folder set, "" for none.
func (h *Home) HomeDir() string {
	if d := h.dir.Load(); d != nil {
		return *d
	}
	return ""
}

// WithHome is env with name=<the folder> added, when one is set: added
// last, it wins over one env already has.
func (h *Home) WithHome(env []string, name string) []string {
	if d := h.HomeDir(); d != "" && name != "" {
		return append(slices.Clip(env), name+"="+d)
	}
	return env
}

// Homed is a provider whose agent can be pointed at another folder (Home).
// HomeVar names the variable it reads the folder from; "" when this one
// takes none.
type Homed interface {
	HomeVar() string
	SetHome(dir string)
	HomeDir() string
}
