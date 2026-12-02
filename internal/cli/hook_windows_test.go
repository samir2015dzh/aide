package cli

import (
	"os"
	"path/filepath"
	"testing"
)

// A hook names aide in words the agent's Windows shell reads.
func TestHookCommand(t *testing.T) {
	dir := t.TempDir()
	exe := filepath.Join(dir, "aide.exe")
	os.WriteFile(exe, nil, 0o755)
	t.Setenv("PATH", dir)
	if got := hookCommand(exe, "claude"); got != "aide" {
		t.Errorf("claude on the PATH: %q", got)
	}
	if got := hookCommand(exe, "codex"); got != "aide" {
		t.Errorf("codex on the PATH: %q", got)
	}
	t.Setenv("PATH", "")
	if got, want := hookCommand(`C:\Users\dev\bin\aide.exe`, "claude"), "C:/Users/dev/bin/aide.exe"; got != want {
		t.Errorf("claude off the PATH: %q, want %q", got, want)
	}
	if got, want := hookCommand(`C:\Users\A B\bin\aide.exe`, "claude"), `'C:/Users/A B/bin/aide.exe'`; got != want {
		t.Errorf("claude with a space: %q, want %q", got, want)
	}
	if got, want := hookCommand(`C:\Users\A&B\$x\aide.exe`, "claude"), `'C:/Users/A&B/$x/aide.exe'`; got != want {
		t.Errorf("claude with metachars: %q, want %q", got, want)
	}
	if got, want := hookCommand(`C:\Users\A B\bin\aide.exe`, "codex"), `& 'C:\Users\A B\bin\aide.exe'`; got != want {
		t.Errorf("codex with a space: %q, want %q", got, want)
	}
	if got, want := hookCommand(`C:\Users\O'Brien\bin\aide.exe`, "codex"), `& 'C:\Users\O''Brien\bin\aide.exe'`; got != want {
		t.Errorf("codex with single quote: %q, want %q", got, want)
	}
}
