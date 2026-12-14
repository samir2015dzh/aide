package machine

import (
	"context"
	"strings"
	"sync"
	"testing"

	"connectrpc.com/connect"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/provider"
)

// ownModes is an agent offering modes, its own default among them, both as
// the test sets them.
type ownModes struct {
	recorder
	mu    sync.Mutex
	modes []string
	own   string
}

func (a *ownModes) Discover(ctx context.Context) provider.Info {
	i := a.recorder.Discover(ctx)
	a.mu.Lock()
	defer a.mu.Unlock()
	for _, m := range a.modes {
		i.Modes = append(i.Modes, provider.Mode{ID: m, Name: m})
	}
	i.Own.Mode = a.own
	return i
}

func (a *ownModes) set(modes []string, own string) {
	a.mu.Lock()
	a.modes, a.own = modes, own
	a.mu.Unlock()
}

// TestStartNamesTheDefaultMode (工单 #280): a session started naming no
// mode starts with the agent's own default, named to the agent and shown as
// the session's mode, beside what the client asked for; one named is what
// it asked for and runs. A mode none named resolves to that the agent does
// not offer — the machine's default gone stale, or no default at all — is
// refused before the agent starts.
func TestStartNamesTheDefaultMode(t *testing.T) {
	a := &ownModes{modes: []string{"read-only", "workspace-write", "danger-full-access"}, own: "danger-full-access"}
	h := newHarnessWith(t, DefaultLimits(), map[string]provider.Provider{"deepseek": a})
	ctx := context.Background()
	start := func(model, effort, mode string) (*sessionv1.Session, error) {
		t.Helper()
		s, err := h.s.Start(ctx, h.p, &sessionv1.StartSessionRequest{ProjectId: "demo", Agent: "deepseek", Prompt: "say one", Model: model, Effort: effort, Mode: mode})
		if err != nil {
			return nil, err
		}
		h.wait(s.SessionId, idle)
		return h.s.Get(h.p, s.SessionId)
	}

	s, err := start("", "", "")
	if err != nil {
		t.Fatal(err)
	}
	if got := a.spec(-1).Mode; got != "danger-full-access" {
		t.Fatalf("mode passed to the agent: %q", got)
	}
	if s.Mode != "danger-full-access" || s.RequestedModel != "" || s.RequestedEffort != "" || s.RequestedMode != "" {
		t.Fatalf("none named: mode %q, requested %q %q %q", s.Mode, s.RequestedModel, s.RequestedEffort, s.RequestedMode)
	}
	if s, err = start("m1", "", "read-only"); err != nil || a.spec(-1).Mode != "read-only" || s.Mode != "read-only" || s.RequestedMode != "read-only" ||
		s.RequestedModel != "m1" || s.Model != "m1" {
		t.Fatalf("named: %v %+v", err, s)
	}

	// The machine's default, set while the agent offered it, then gone.
	if _, err := h.n.execAdmin(ctx, &identityv1.AdminCommand{Command: &identityv1.AdminCommand_SetAgentDefaults{SetAgentDefaults: &identityv1.AgentDefaults{Agent: "deepseek", Mode: "read-only"}}}); err != nil {
		t.Fatal(err)
	}
	if s, err = start("", "", ""); err != nil || a.spec(-1).Mode != "read-only" || s.Mode != "read-only" || s.RequestedMode != "" {
		t.Fatalf("the machine's default: %v %+v", err, s)
	}
	refused := func(want string) {
		t.Helper()
		<-h.n.CheckAgents(true, 0) // checked again
		before := a.count()
		if _, err := start("", "", ""); connect.CodeOf(err) != connect.CodeFailedPrecondition || !strings.Contains(err.Error(), want) {
			t.Fatalf("got %v, want refused: %s", err, want)
		}
		if a.count() != before {
			t.Fatal("the agent started anyway")
		}
	}
	a.set([]string{"workspace-write", "danger-full-access"}, "workspace-write")
	refused(`no mode named, and deepseek's default mode on this machine, "read-only", is not one it offers (one of: workspace-write, danger-full-access)`)
	if s, err = start("", "", "workspace-write"); err != nil || s.Mode != "workspace-write" {
		t.Fatalf("one named still goes: %v %+v", err, s)
	}

	// No default of its own, and none set.
	if _, err := h.n.execAdmin(ctx, &identityv1.AdminCommand{Command: &identityv1.AdminCommand_SetAgentDefaults{SetAgentDefaults: &identityv1.AgentDefaults{Agent: "deepseek"}}}); err != nil {
		t.Fatal(err)
	}
	a.set([]string{"workspace-write"}, "")
	refused(`no mode named, and deepseek has no default mode on this machine (one of: workspace-write): name a mode`)
}
