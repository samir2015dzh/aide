package dshnative

import (
	"os"
	"path/filepath"
	"testing"
)

// TestArchivedState (工单 #67): the sessions archived in DSH Desktop's sidebar are read from its
// workspace file's global.archivedSessionIds; with no file (DSH Desktop never ran) there is no state.
func TestArchivedState(t *testing.T) {
	home := t.TempDir()
	if _, ok := ArchivedState(home); ok {
		t.Fatal("a state made up where DSH Desktop never ran")
	}
	path := filepath.Join(home, "storages", "workspace.json")
	os.MkdirAll(filepath.Dir(path), 0o755)
	os.WriteFile(path, []byte(`{"global":{"archivedSessionIds":["old","s1"],"theme":"dark"},"workspaces":[{"id":"w"}]}`), 0o644)
	ids, ok := ArchivedState(home)
	if !ok || !ids["s1"] || !ids["old"] || ids["s2"] {
		t.Fatalf("archived: %v", ids)
	}
	os.WriteFile(path, []byte(`{"global":{}}`), 0o644)
	if ids, ok := ArchivedState(home); !ok || len(ids) != 0 {
		t.Fatalf("none archived: %v %v", ids, ok)
	}
}
