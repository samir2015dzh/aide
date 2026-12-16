package machine

import (
	"context"
	"fmt"
	"os"
	"path/filepath"
	"slices"
	"sort"
	"testing"
	"time"

	"github.com/samir2015dzh/aide/internal/provider/acp/dshnative"
)

// TestArchiveDSHSessions (工单 #67): archiving a DSH session in Aide never
// writes DSH's workspace file; it is noted, the latest of an archive and an
// unarchive winning, and the plugin in DSH Desktop is asked when it next
// answers: an older plugin leaves the notes waiting; done, or a session DSH
// does not know, the note goes; a busy session is asked again a minute later.
func TestArchiveDSHSessions(t *testing.T) {
	h := newHarness(t, DefaultLimits())
	home := t.TempDir()
	t.Setenv("DSH_HOME", home)
	fb := startFakeBridge(t, home)
	fb.archErr = map[string]string{"r_unknown": "not-found", "r_busy": "busy"}

	// DSH Desktop's own file, which only DSH writes.
	ws := filepath.Join(home, "storages", "workspace.json")
	os.MkdirAll(filepath.Dir(ws), 0o755)
	const file = `{"global":{"archivedSessionIds":["old"]},"workspaces":[]}`
	os.WriteFile(ws, []byte(file), 0o644)

	ctx := context.Background()
	h.s.archiveInAgent(ctx, &sessionRow{ID: "s1", Agent: dshAgent, ProviderRef: "r1"}, true)
	h.s.archiveInAgent(ctx, &sessionRow{ID: "s2", Agent: dshAgent, ProviderRef: "r2"}, true)
	h.s.archiveInAgent(ctx, &sessionRow{ID: "s2", Agent: dshAgent, ProviderRef: "r2"}, false) // the owner changed their mind
	h.s.archiveInAgent(ctx, &sessionRow{ID: "s3", Agent: dshAgent, ProviderRef: "r_unknown"}, true)
	h.s.archiveInAgent(ctx, &sessionRow{ID: "s4", Agent: dshAgent, ProviderRef: "r_busy"}, true)
	h.s.archiveInAgent(ctx, &sessionRow{ID: "s5", Agent: dshAgent}, true) // never started in DSH
	if b, _ := os.ReadFile(ws); string(b) != file {
		t.Fatalf("aided wrote DSH's workspace file: %s", b)
	}
	notes := func() []string {
		kv, err := h.n.st.WithPrefix(dshArchivePrefix)
		if err != nil {
			t.Fatal(err)
		}
		var out []string
		for k, v := range kv {
			out = append(out, k+"="+string(v))
		}
		sort.Strings(out)
		return out
	}
	if got, want := notes(), []string{"dsh-archive/r1=1", "dsh-archive/r2=0", "dsh-archive/r_busy=1", "dsh-archive/r_unknown=1"}; !slices.Equal(got, want) {
		t.Fatalf("noted %v, want %v", got, want)
	}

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
		for _, p := range fb.archived {
			out = append(out, fmt.Sprintf("%v|%v", p["sessionId"], p["archived"]))
		}
		sort.Strings(out)
		return out
	}
	var a dshAttacher

	// A plugin from before archive: nothing asked, the notes wait.
	h.n.archiveDSHSessions(ctx, dial(), &a)
	if got := asked(); len(got) != 0 || len(notes()) != 4 {
		t.Fatalf("an older plugin: asked %v, notes %v", got, notes())
	}

	fb.features = []string{"options", "selections", "from", "outbox", "attach", "archive"}
	b := dial()
	h.n.archiveDSHSessions(ctx, b, &a)
	if got, want := asked(), []string{"r1|true", "r2|false"}; !slices.Equal(got, want) {
		t.Fatalf("archived %v, want %v", got, want)
	}
	if got, want := notes(), []string{"dsh-archive/r_busy=1"}; !slices.Equal(got, want) {
		t.Fatalf("left %v, want %v", got, want)
	}
	// Again: the busy one waits its minute.
	h.n.archiveDSHSessions(ctx, b, &a)
	if got := asked(); len(got) != 2 {
		t.Fatalf("asked before the minute: %v", got)
	}
	// Once it is at rest, a minute later, it goes too.
	fb.mu.Lock()
	delete(fb.archErr, "r_busy")
	fb.mu.Unlock()
	a.archiveLater["r_busy"] = time.Now().Add(-time.Second)
	h.n.archiveDSHSessions(ctx, b, &a)
	if got := asked(); len(got) != 3 || !slices.Contains(got, "r_busy|true") {
		t.Fatalf("after it came to rest: %v", got)
	}
	if got := notes(); len(got) != 0 {
		t.Fatalf("left %v", got)
	}

	// A note the owner changed while the plugin was asked stays for the next time.
	h.n.st.Set(dshArchiveKey("r9"), []byte("0"))
	h.n.st.deleteIf(dshArchiveKey("r9"), []byte("1"))
	if v, _ := h.n.st.Get(dshArchiveKey("r9")); string(v) != "0" {
		t.Fatalf("a newer note went: %q", v)
	}
	h.n.st.deleteIf(dshArchiveKey("r9"), []byte("0"))
	if v, _ := h.n.st.Get(dshArchiveKey("r9")); v != nil {
		t.Fatalf("a carried-out note stayed: %q", v)
	}
	if b, _ := os.ReadFile(ws); string(b) != file {
		t.Fatalf("aided wrote DSH's workspace file: %s", b)
	}
}
