package machine

import (
	"fmt"
	"sync"
	"testing"

	"google.golang.org/protobuf/proto"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
)

// 工单 #239 R-L05: a project added (its agents adopting it as their default
// workspace) at the moment the owner sets an agent's defaults: what is kept
// on disk is what the machine runs with, never an older one under it.
func TestRL05DefaultsKeptAsHeld(t *testing.T) {
	h := newHarness(t, Limits{})
	n := h.n
	if err := n.st.PutProject(Project{ID: "other", Path: testRepo(t), DefaultBaseRef: "HEAD"}); err != nil {
		t.Fatal(err)
	}
	for i := range 300 {
		if err := n.setAgentDefaults(&identityv1.AgentDefaults{Agent: "fake"}); err != nil {
			t.Fatal(err)
		}
		var wg sync.WaitGroup
		wg.Add(2)
		go func() { defer wg.Done(); n.adoptDefaultProject("demo", []string{"fake"}) }()
		go func() {
			defer wg.Done()
			if err := n.setAgentDefaults(&identityv1.AgentDefaults{Agent: "fake", Model: fmt.Sprintf("m%d", i), Project: "other"}); err != nil {
				t.Error(err)
			}
		}()
		wg.Wait()
		n.mu.Lock()
		held := n.defaults["fake"]
		n.mu.Unlock()
		kept := &identityv1.AgentDefaults{}
		if _, err := n.st.GetProto(kAgentDefaults+"fake", kept); err != nil {
			t.Fatal(err)
		}
		if !proto.Equal(held, kept) {
			t.Fatalf("round %d: runs with %v, kept %v", i, held, kept)
		}
	}
}
