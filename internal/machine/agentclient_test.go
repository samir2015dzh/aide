package machine

import (
	"context"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	"github.com/samir2015dzh/aide/internal/provider"
	"github.com/samir2015dzh/aide/internal/provider/acp"
)

// 工单 #187: the owner has Aide connect to Antigravity as T3 Code: its
// status says so, a restart keeps it, clearing it goes back to Aide's own
// name; a name it does not take, or an agent that takes none, is refused.
func TestAgentClientName(t *testing.T) {
	bin := fakeACP(t)
	t.Setenv("FAKE_ACP_STATE", t.TempDir())
	t.Setenv("GEMINI_HOME", t.TempDir())
	names := filepath.Join(t.TempDir(), "client-names")
	t.Setenv("FAKE_ACP_CLIENT_LOG", names)
	agy := &acp.Provider{Agent: acp.Agent{Name: "antigravity", Command: "fakeacp", Args: []string{"acp"}}, Binary: bin}
	h := newHarnessWith(t, DefaultLimits(), map[string]provider.Provider{"antigravity": agy})
	said := func() string { // the last name it was told
		t.Helper()
		b, _ := os.ReadFile(names)
		lines := strings.Fields(string(b))
		if len(lines) == 0 {
			return ""
		}
		return lines[len(lines)-1]
	}
	n := h.n
	ctx := context.Background()
	set := func(agent, name string) error {
		_, err := n.execAdmin(ctx, &identityv1.AdminCommand{Command: &identityv1.AdminCommand_SetAgentClientName{SetAgentClientName: &identityv1.SetAgentClientName{Agent: agent, ClientName: name}}})
		return err
	}
	clientName := func() string {
		t.Helper()
		<-n.CheckAgents(false, 0)
		for _, a := range n.Status().Agents {
			if a.Name == "antigravity" {
				return a.ClientName
			}
		}
		t.Fatal("antigravity not listed")
		return ""
	}
	if c := clientName(); c != "" || said() != "aide" {
		t.Fatalf("before any say = %q, told %q, want Aide's own", c, said())
	}
	if err := set("antigravity", "t3-code"); err != nil {
		t.Fatal(err)
	}
	// Checked again at once, as T3 Code.
	deadline := time.Now().Add(10 * time.Second)
	for said() != "t3-code" && time.Now().Before(deadline) {
		time.Sleep(20 * time.Millisecond)
	}
	if c := clientName(); c != "t3-code" || said() != "t3-code" {
		t.Fatalf("= %q, told %q, want t3-code", c, said())
	}
	n.loadAgentClientNames() // a restart reads what was kept
	if c := clientName(); c != "t3-code" {
		t.Fatalf("after a restart = %q", c)
	}
	if err := set("antigravity", ""); err != nil {
		t.Fatal(err)
	}
	deadline = time.Now().Add(10 * time.Second)
	for said() != "aide" && time.Now().Before(deadline) {
		time.Sleep(20 * time.Millisecond)
	}
	if c := clientName(); c != "" || said() != "aide" {
		t.Fatalf("once cleared = %q, told %q", c, said())
	}
	if err := set("antigravity", "zed"); err == nil {
		t.Fatal("a name it does not take was set")
	}
	if err := set("fake", "t3-code"); err == nil {
		t.Fatal("an agent that takes no other name was given one")
	}
}
