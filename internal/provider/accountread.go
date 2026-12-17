package provider

import "context"

// AccountReader is a coding agent that takes accounts (Homed) and can be
// asked of one of them apart from the one its checks run with (工单 #294):
// home is that account's folder ("" the agent's normal one), given to what
// it runs for this alone, never set on the provider (Home), so its checks,
// sign-in and sessions go on with the active account. What it says is only
// what the agent itself says; no credential is read.
type AccountReader interface {
	// ReadAccount asks the agent at home whether it is signed in and as
	// whom and, when usage and it is signed in, its plan usage. version is
	// the agent's version as its last check found it ("" unknown).
	ReadAccount(ctx context.Context, home, version string, usage bool) AccountReading
}

// AccountReading is what an agent said of one of its accounts
// (AccountReader). Told: it said whether it is signed in (In); As: the
// account as it names it, "" none named. Usage: its plan usage, nil when
// not asked (not signed in, or the machine reads it another way: Claude
// Code's, docs/claude-usage.md).
type AccountReading struct {
	In, Told bool
	As       string
	Usage    *PlanUsage
}
