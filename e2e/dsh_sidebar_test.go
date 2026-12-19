package e2e

import (
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	localv1 "github.com/samir2015dzh/aide/gen/go/aide/local/v1"
)

// The DSH sessions a DSH process of Aide's own ran are in DSH Desktop's
// sidebar too (工单 #279): one from before the Aide plugin was there is put,
// once the plugin answers, in the workspace of the folder it works in (a
// worktree's own, named for its project), through DSH's workspace registry;
// once. (Those started since are DSH Desktop's own: dsh_sessions_test.go.)
// aided writes nothing of DSH's own: the workspaces are the stand-in
// Host's, in memory.
func TestDSHSessionsInDesktopSidebar(t *testing.T) {
	if testing.Short() {
		t.Skip("e2e")
	}
	home := t.TempDir()
	w := newOwnerMac(t, []string{"DSH_HOME=" + home, "AIDE_DEEPSEEK_BIN=" + filepath.Join(binaries(t), "fakeacp"+exe), "FAKE_ACP_STATE=" + t.TempDir()},
		&localv1.GrantSpec{Agents: []string{"deepseek"}})
	// A session Aide starts, and its log as `dsh --profile acp` writes it
	// (the scripted agent here does not, so the test does), in the folder
	// it works in.
	start := func() (ref, cwd string) {
		t.Helper()
		s, r := w.startSession(time.Minute, "--agent", "deepseek", "--prompt", "cwd")
		if r.code != 0 {
			t.Fatalf("start: %+v", r)
		}
		eventually(t, time.Minute, "its turn done", func() bool { s = w.get(s.SessionID); return s.Status == "idle" && s.Ref != "" })
		f := strings.Fields(strings.TrimPrefix(strings.TrimSpace(s.Result), "cwd: "))
		if len(f) == 0 || !filepath.IsAbs(f[0]) {
			t.Fatalf("the agent's folder: %q", s.Result)
		}
		writePlainDSHLog(t, home, s.Ref, f[0])
		return s.Ref, f[0]
	}
	before, beforeCwd := start()
	if same(beforeCwd, w.repo) {
		t.Fatalf("a worktree session works in the project's folder %s", beforeCwd)
	}

	host := startDSHHostIO(t, home, "")
	placed := func(ref string) map[string]any {
		t.Helper()
		m := host.next(t, ref+" in a workspace", func(m map[string]any) bool {
			a, _ := m["workspaceAttached"].(map[string]any)
			return a != nil && a["sessionId"] == ref
		})
		return m["workspaceAttached"].(map[string]any)
	}
	a := placed(before)
	if !same(a["path"].(string), beforeCwd) || !strings.HasSuffix(a["title"].(string), " · Aide") {
		t.Fatalf("placed %v, working in %s", a, beforeCwd)
	}
	// Each once: nothing asked again in the next round.
	deadline := time.After(25 * time.Second)
	for {
		select {
		case m := <-host.lines:
			if m["workspaceAttached"] != nil {
				t.Fatalf("placed again: %v", m)
			}
			continue
		case <-deadline:
		}
		break
	}
	if _, err := os.Stat(filepath.Join(home, "storages", "workspace.json")); !os.IsNotExist(err) {
		t.Fatalf("DSH's workspace storage written: %v", err)
	}
}

// same: a and b name the same folder.
func same(a, b string) bool {
	ra, err1 := filepath.EvalSymlinks(a)
	rb, err2 := filepath.EvalSymlinks(b)
	return err1 == nil && err2 == nil && ra == rb
}
