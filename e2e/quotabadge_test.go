package e2e

import (
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"testing"
)

// quotaBadgeWorld is a machine's environment for the desktop's quotabadge
// spec (所有者 2026-12-19：会话顶栏额度徽章): Claude Code signed in, its plan
// usage cached as it keeps it, the week 64% used with three days left of it,
// a pace at which it runs out before it resets; its sessions run by the
// stand-in Claude Code. The usage endpoint, never to be asked, answers 429.
func quotaBadgeWorld(t *testing.T) []string {
	t.Helper()
	endpoint := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.WriteHeader(http.StatusTooManyRequests)
	}))
	t.Cleanup(endpoint.Close)
	dir := t.TempDir()
	home := filepath.Join(dir, "claude-home")
	os.MkdirAll(home, 0o700)
	os.WriteFile(filepath.Join(home, "email"), []byte("home@example.com"), 0o600)
	os.WriteFile(filepath.Join(home, ".claude.json"), claudeCache(t, "00000000-0000-4000-8000-0000000000b0", 20, 64), 0o600)
	claude := filepath.Join(dir, "claude")
	os.WriteFile(claude, []byte(`#!/bin/sh
d="$CLAUDE_CONFIG_DIR"
case "$1 $2" in
"--version ") echo "2.1.330 (Claude Code)";;
"auth status") echo "{\"loggedIn\":true,\"authMethod\":\"claude.ai\",\"email\":\"$(cat "$d/email")\"}";;
*) exec `+filepath.Join(binaries(t), "fakeclaude"+exe)+` "$@";;
esac
`), 0o755)
	return []string{"AIDE_CLAUDE_BIN=" + claude, "CLAUDE_CONFIG_DIR=" + home, "FAKE_CLAUDE_DIR=" + home, "AIDE_CLAUDE_USAGE_URL=" + endpoint.URL}
}
