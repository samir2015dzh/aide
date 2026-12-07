// Package memguard keeps each coding agent aided starts, with every program
// it runs, inside a memory limit of its own on Linux (工单 #249): one agent
// that runs away is stopped alone, and the machine, aided and the other
// sessions keep running. Each agent gets a cgroup v2 group under aided's
// delegated one; the kernel stops the whole group at its limit, and the
// agent's process ends with an error that says so (Stopped), which the
// session reports as FAILURE_KIND_MEMORY_LIMIT. docs/aided.md "Memory
// guard" has the limits and why.
//
// Elsewhere, and where aided's cgroup is not delegated to it, there is no
// guard: New returns nil, and a nil *Group does nothing.
package memguard

import "fmt"

// Group is one agent's cgroup.
type Group struct {
	dir string
	max int64 // bytes
}

// Stopped starts the error an agent's process ends with when the guard
// stopped it; provider.Classify knows the failure by it.
const Stopped = "the memory guard stopped the agent"

func stopped(max int64) error {
	return fmt.Errorf("%s: it and the programs it ran went over %d MB, the limit for each agent on this machine", Stopped, max>>20)
}
