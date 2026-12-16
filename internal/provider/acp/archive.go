package acp

import (
	"github.com/samir2015dzh/aide/internal/provider/acp/dshnative"
	"github.com/samir2015dzh/aide/internal/shellenv"
)

// Archived is whether DSH Desktop's sidebar has each of these sessions
// archived (工单 #67); nil for another agent, or without DSH Desktop's
// state. It only reads DSH's workspace file: archiving a session there goes
// the other way through the Aide plugin in DSH Desktop (the machine's
// archiveDSHSessions), never by writing that file.
func (p *Provider) Archived(refs []string) map[string]bool {
	if p.Agent.Name != "deepseek" {
		return nil
	}
	home, err := dshnative.Home(shellenv.Environ())
	if err != nil {
		return nil
	}
	ids, ok := dshnative.ArchivedState(home)
	if !ok {
		return nil
	}
	out := make(map[string]bool, len(refs))
	for _, r := range refs {
		out[r] = ids[r]
	}
	return out
}
