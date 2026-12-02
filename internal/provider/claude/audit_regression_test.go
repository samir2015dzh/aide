package claude

import (
	"context"
	"encoding/json"
	"os"
	"path/filepath"
	"runtime"
	"slices"
	"strings"
	"testing"
	"time"

	"github.com/samir2015dzh/aide/internal/provider"
)

func TestAuditMCPConfigFileHidesSecretsFromArgv(t *testing.T) {
	spec := provider.StartSpec{
		TempDir: t.TempDir(),
		MCPServers: []provider.MCPServer{{
			Name:    "aide",
			Command: "/usr/local/bin/aided",
			Args:    []string{"message-mcp"},
			Env:     map[string]string{"AIDE_TOOLS_TOKEN": "super-secret-token", "AIDE_TOOLS_SOCKET": "/tmp/s.sock"},
		}},
	}
	path, err := writeMCPConfigFile(spec)
	if err != nil {
		t.Fatalf("writeMCPConfigFile: %v", err)
	}
	defer os.Remove(path)

	if runtime.GOOS != "windows" {
		st, err := os.Stat(path)
		if err != nil {
			t.Fatal(err)
		}
		if perm := st.Mode().Perm(); perm != 0o600 {
			t.Fatalf("mcp config perm = %o, want 0600", perm)
		}
	}

	args := argsWithMCPConfig(spec, path)
	joined := strings.Join(args, " ")
	if strings.Contains(joined, "super-secret-token") {
		t.Fatalf("argv must not contain AIDE_TOOLS_TOKEN: %s", joined)
	}
	if idx := slices.Index(args, "--mcp-config"); idx < 0 || idx+1 >= len(args) || args[idx+1] != path {
		t.Fatalf("expected --mcp-config %q in %v", path, args)
	}
}

func TestAuditParseEpochMillisRFC3339AndArchiveRefGuard(t *testing.T) {
	// Bug 2.22: RFC 3339 string must not be parsed as integer 2026 via fmt.Sscanf.
	raw := json.RawMessage(`"2026-12-01T12:34:56Z"`)
	want := time.Date(2026, 12, 1, 12, 34, 56, 0, time.UTC).UnixMilli()
	if got := parseEpochMillis(raw); got != want {
		t.Fatalf("parseEpochMillis(RFC3339) = %d, want %d", got, want)
	}
	if got := parseEpochMillis(json.RawMessage(`"1700000000"`)); got != 1700000000*1000 {
		t.Fatalf("parseEpochMillis(quoted seconds) = %d", got)
	}

	// Bug 2.22: Archive must ignore glob/traversal characters in ref.
	home := t.TempDir()
	t.Setenv("HOME", home)
	dir := filepath.Join(home, ".claude", "desktop-sessions", "a", "b")
	if err := os.MkdirAll(dir, 0o755); err != nil {
		t.Fatal(err)
	}
	rec := filepath.Join(dir, "local_real.json")
	if err := os.WriteFile(rec, []byte(`{"isArchived":false}`), 0o600); err != nil {
		t.Fatal(err)
	}
	var p Provider
	for _, bad := range []string{"*", "?", "[a-z]", "../real", "a/b"} {
		if err := p.Archive(context.Background(), bad, true, nil); err != nil {
			t.Fatalf("Archive(%q): %v", bad, err)
		}
	}
	b, _ := os.ReadFile(rec)
	if !strings.Contains(string(b), `"isArchived":false`) {
		t.Fatalf("Archive with glob ref modified unrelated record: %s", b)
	}
}
