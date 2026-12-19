package machine

import (
	"context"
	"path/filepath"
	"slices"
	"testing"
	"time"

	"github.com/samir2015dzh/aide/internal/provider/acp/dshnative"
)

// TestAttachDSHSessions (工单 #279): aided asks the plugin in DSH Desktop to
// put each DSH session Aide started in DSH Desktop's sidebar, the ones from
// before as the new ones, once each: a worktree's with a workspace title
// naming its project, one in the project's folder without; not the
// plugin's own install session, not another agent's; a session DSH has not
// written yet again soon, one whose folder is gone never again.
func TestAttachDSHSessions(t *testing.T) {
	h := newHarness(t, DefaultLimits())
	home := t.TempDir()
	t.Setenv("DSH_HOME", home)
	fb := startFakeBridge(t, home)
	fb.attachErr = map[string]string{"r_new": "not-found", "r_gone": "gone"}

	proj := filepath.Join(t.TempDir(), "app")
	if err := h.n.st.PutProject(Project{ID: "app", Path: proj, Name: "demo-app"}); err != nil {
		t.Fatal(err)
	}
	if err := h.n.st.PutProject(Project{ID: aideBridgeProject, Path: dshnative.BridgeDir(home)}); err != nil {
		t.Fatal(err)
	}
	for i, r := range []sessionRow{
		{ID: "s_wt", ProjectID: "app", Agent: dshAgent, ProviderRef: "r_wt", Worktree: filepath.Join(t.TempDir(), "s_wt")},
		{ID: "s_ip", ProjectID: "app", Agent: dshAgent, ProviderRef: "r_ip", Worktree: proj},
		{ID: "s_inst", ProjectID: aideBridgeProject, Agent: dshAgent, ProviderRef: "r_inst", Worktree: dshnative.BridgeDir(home)},
		{ID: "s_fake", ProjectID: "app", Agent: "fake", ProviderRef: "r_fake", Worktree: proj},
		{ID: "s_none", ProjectID: "app", Agent: dshAgent, Worktree: proj},
		{ID: "s_new", ProjectID: "app", Agent: dshAgent, ProviderRef: "r_new", Worktree: proj},
		{ID: "s_gone", ProjectID: "app", Agent: dshAgent, ProviderRef: "r_gone", Worktree: proj},
	} {
		r.CreatedAt = time.Unix(int64(1000+i), 0)
		if err := putSession(h.n.st.db, &r); err != nil {
			t.Fatal(err)
		}
	}
	ctx := context.Background()
	dial := func() *dshnative.Bridge {
		b, err := dshnative.DialBridge(ctx, home)
		if err != nil {
			t.Fatal(err)
		}
		t.Cleanup(func() { b.Close() })
		return b
	}
	asked := func() []string {
		fb.mu.Lock()
		defer fb.mu.Unlock()
		var out []string
		for _, p := range fb.attached {
			out = append(out, p["sessionId"].(string)+"|"+p["title"].(string))
		}
		return out
	}
	var a dshAttacher

	// A plugin from before attach: nothing asked.
	h.n.attachDSHSessions(ctx, dial(), &a)
	if got := asked(); len(got) != 0 {
		t.Fatalf("an older plugin was asked: %v", got)
	}

	fb.features = []string{"options", "selections", "from", "outbox", "attach"}
	b := dial()
	h.n.attachDSHSessions(ctx, b, &a)
	if got, want := asked(), []string{"r_wt|demo-app · Aide", "r_ip|"}; !slices.Equal(got, want) {
		t.Fatalf("attached %v, want %v", got, want)
	}
	if v, _ := h.n.st.Get(dshAttachedKey("r_gone")); string(v) != "gone" {
		t.Fatalf("a gone session is not set aside: %q", v)
	}
	// Again: each once; the unwritten one waits.
	h.n.attachDSHSessions(ctx, b, &a)
	if got := asked(); len(got) != 2 {
		t.Fatalf("asked twice: %v", got)
	}
	todo, _ := h.n.st.dshUnplaced()
	if len(todo) != 1 || todo[0].ref != "r_new" {
		t.Fatalf("left to place: %+v", todo)
	}
	// Once DSH wrote it, a minute later, it goes too.
	fb.mu.Lock()
	delete(fb.attachErr, "r_new")
	fb.mu.Unlock()
	// A new one is asked for again in a second, not a minute (工单 #300).
	if d := time.Until(a.later["r_new"]); d > dshAttachSoon {
		t.Fatalf("a new session waits %s", d)
	}
	a.later["r_new"] = time.Now().Add(-time.Second)
	h.n.attachDSHSessions(ctx, b, &a)
	if got := asked(); len(got) != 3 || got[2] != "r_new|" {
		t.Fatalf("after DSH wrote it: %v", got)
	}
	if todo, _ := h.n.st.dshUnplaced(); len(todo) != 0 {
		t.Fatalf("left to place: %+v", todo)
	}
}
