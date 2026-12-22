package machine

import (
	"context"
	"errors"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/samir2015dzh/aide/internal/provider"
	"github.com/samir2015dzh/aide/internal/provider/acp"
	"github.com/samir2015dzh/aide/internal/provider/acp/dshnative"
)

// TestDSHNative (工单 #303): where the plugin is in DSH Desktop's profile a
// DSH session runs there, in a workspace named for its project, and fails,
// saying why, while it can't; a DSH of Aide's own runs where it never was,
// the plugin's install, and a one-off turn.
func TestDSHNative(t *testing.T) {
	h := newHarness(t, DefaultLimits())
	home := t.TempDir()
	t.Setenv("DSH_HOME", home)
	ctx := context.Background()
	proj := filepath.Join(t.TempDir(), "app")
	if err := h.n.st.PutProject(Project{ID: "app", Path: proj, Name: "demo-app"}); err != nil {
		t.Fatal(err)
	}
	worktree := provider.StartSpec{Project: "app", WorkDir: filepath.Join(t.TempDir(), "wt")}
	own := func(when string, spec provider.StartSpec) {
		t.Helper()
		if n, err := h.n.dshNative(ctx, spec); n != nil || err != nil {
			t.Fatalf("%s: %+v %v", when, n, err)
		}
	}
	own("never installed", worktree)
	// Its sessions take a message mid-turn only where DSH Desktop runs them
	// (工单 #302).
	dsh := &acp.Provider{Native: h.n.dshNative}
	if c, _ := h.n.truthfulCapabilities("deepseek", dsh, provider.Info{}); c.Steer {
		t.Fatal("over ACP, DSH takes nothing mid-turn")
	}

	profile := filepath.Join(home, "profiles", "desktop")
	if err := os.MkdirAll(profile, 0o700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(profile, "package.json"), []byte(`{"dependencies":{"@aide/dsh-bridge":"file:x.tgz"}}`), 0o600); err != nil {
		t.Fatal(err)
	}
	if c, _ := h.n.truthfulCapabilities("deepseek", dsh, provider.Info{}); !c.Steer {
		t.Fatal("in DSH Desktop, DSH takes a message mid-turn")
	}
	if _, err := h.n.dshNative(ctx, worktree); !errors.Is(err, dshnative.ErrBridgeNotRunning) {
		t.Fatalf("DSH Desktop closed: %v", err)
	}
	fb := startFakeBridge(t, home)
	if _, err := h.n.dshNative(ctx, worktree); !errors.Is(err, dshnative.ErrBridgeNoNative) {
		t.Fatalf("an older plugin: %v", err)
	}
	fb.mu.Lock()
	fb.features = []string{"native"}
	fb.mu.Unlock()
	n, err := h.n.dshNative(ctx, worktree)
	if err != nil || n == nil || strings.Join(n.Command[1:], " ") != "dsh-bridge acp --home "+home || n.WorkspaceTitle != "demo-app · Aide" {
		t.Fatalf("%+v %v", n, err)
	}
	if n, err := h.n.dshNative(ctx, provider.StartSpec{Project: "app", WorkDir: proj}); err != nil || n == nil || n.WorkspaceTitle != "" {
		t.Fatalf("in the project's folder: %+v %v", n, err)
	}
	own("the plugin's install", provider.StartSpec{Project: aideBridgeProject, WorkDir: dshnative.BridgeDir(home)})
	own("a one-off turn", provider.StartSpec{Project: "app", WorkDir: worktree.WorkDir, Ephemeral: true})
}
