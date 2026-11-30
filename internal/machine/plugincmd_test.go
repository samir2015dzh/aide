package machine

import (
	"os"
	"path/filepath"
	"strings"
	"testing"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

func TestPluginCommand(t *testing.T) {
	for _, c := range []struct {
		text, cmd string
		ok        bool
	}{
		{"/plugin install demo@market", "/plugin install demo@market", true},
		{"  /plugins\nlist them", "/plugins", true},
		{"/marketplace add https://example.com/m.git", "/marketplace add https://example.com/m.git", true},
		{"/pluginx", "", false},
		{"please run /plugin install x", "", false},
		{"say hi", "", false},
	} {
		if cmd, ok := pluginCommand(c.text); cmd != c.cmd || ok != c.ok {
			t.Errorf("%q: %q %v", c.text, cmd, ok)
		}
	}
}

// TestPluginCommandAudited (工单 #182): a message that is a plugin command —
// which claude-agent-acp runs itself, outside Aide's gate — goes through
// (the owner's ruling) and is audited with who sent it; others are not.
func TestPluginCommandAudited(t *testing.T) {
	h := newHarness(t, DefaultLimits())
	id := h.start("/plugin install demo@market")
	h.wait(id, sessionv1.SessionStatus_SESSION_STATUS_IDLE)
	h.send(id, "say ordinary")
	h.wait(id, sessionv1.SessionStatus_SESSION_STATUS_IDLE)
	var all string
	files, _ := filepath.Glob(filepath.Join(h.n.audit.dir, "*.jsonl"))
	for _, f := range files {
		b, _ := os.ReadFile(f)
		all += string(b)
	}
	if n := strings.Count(all, `"agent.plugin"`); n != 1 || !strings.Contains(all, `"action":"/plugin install demo@market"`) || !strings.Contains(all, h.p.ID()) {
		t.Fatalf("%d plugin records in:\n%s", n, all)
	}
}
