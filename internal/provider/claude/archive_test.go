package claude

import (
	"context"
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"testing"
)

// TestDesktopArchive (工单 #67): a session listed in the Claude desktop app is archived there in its record and its
// folder's archived-sessions.idx, the rest of the record kept; and read back; a session not listed is not known.
func TestDesktopArchive(t *testing.T) {
	home := t.TempDir()
	t.Setenv("HOME", home)
	t.Setenv("USERPROFILE", home)
	dir := filepath.Join(home, "Library", "Application Support", "Claude", "claude-code-sessions", "acct", "org")
	os.MkdirAll(dir, 0o755)
	os.WriteFile(filepath.Join(dir, "local_abc.json"), []byte(`{"sessionId":"local_abc","cliSessionId":"abc","cwd":"/w","title":"t","extra":1}`), 0o644)
	p := &Provider{}
	if got := p.Archived([]string{"abc", "zzz"}); len(got) != 1 || got["abc"] {
		t.Fatalf("before: %v", got)
	}
	if err := p.Archive(context.Background(), "abc", true, nil); err != nil {
		t.Fatal(err)
	}
	if got := p.Archived([]string{"abc"}); !got["abc"] {
		t.Fatalf("after: %v", got)
	}
	var r map[string]any
	b, _ := os.ReadFile(filepath.Join(dir, "local_abc.json"))
	json.Unmarshal(b, &r)
	if r["isArchived"] != true || r["extra"] != float64(1) {
		t.Fatalf("record: %s", b)
	}
	idx, _ := os.ReadFile(filepath.Join(dir, "archived-sessions.idx"))
	if !json.Valid(idx) || !contains(string(idx), "local_abc") {
		t.Fatalf("index: %s", idx)
	}
	p.Archive(context.Background(), "abc", false, nil)
	if got := p.Archived([]string{"abc"}); got["abc"] {
		t.Fatalf("unarchived: %v", got)
	}
	if err := p.Archive(context.Background(), "not-listed", true, nil); err != nil {
		t.Fatal(err)
	}
}

func contains(s, sub string) bool { return strings.Contains(s, sub) }

// Sessions of one folder archived at the same time are all in its
// archived-sessions.idx: each read it, added its own and wrote it whole, so
// one could write over another's (工单 #239 P-L04).
func TestPL04ConcurrentArchivesAllIndexed(t *testing.T) {
	dir := t.TempDir()
	const n = 32
	var wg sync.WaitGroup
	for i := range n {
		wg.Add(1)
		go func() {
			defer wg.Done()
			if err := setIndexArchived(dir, fmt.Sprintf("local_%d", i), true); err != nil {
				t.Error(err)
			}
		}()
	}
	wg.Wait()
	var idx struct{ Archived []string }
	b, _ := os.ReadFile(filepath.Join(dir, "archived-sessions.idx"))
	if err := json.Unmarshal(b, &idx); err != nil || len(idx.Archived) != n {
		t.Fatalf("%d of %d archived sessions indexed: %s %v", len(idx.Archived), n, b, err)
	}
}
