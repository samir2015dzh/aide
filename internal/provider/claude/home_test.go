package claude

import (
	"context"
	"os"
	"path/filepath"
	"runtime"
	"slices"
	"strings"
	"testing"
)

// TestAccountFolderReachesWhatItRuns (工单 #191): with an account's folder
// set, Claude Code's check and its sign-in run with CLAUDE_CONFIG_DIR
// naming it; a sign-in to another account names that one; with none set,
// what they run is told no folder.
func TestAccountFolderReachesWhatItRuns(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("a shell script stands in for claude")
	}
	dir := t.TempDir()
	seen := filepath.Join(dir, "seen")
	bin := filepath.Join(dir, "claude")
	os.WriteFile(bin, []byte("#!/bin/sh\necho \"$1 ${CLAUDE_CONFIG_DIR:-none}\" >> "+seen+"\ncase \"$1\" in --version) echo '2.1.330 (Claude Code)';; auth) echo '{\"loggedIn\":true}';; esac\n"), 0o755)
	t.Setenv("CLAUDE_CONFIG_DIR", "")
	p := &Provider{Binary: bin}
	read := func() []string {
		b, _ := os.ReadFile(seen)
		os.Remove(seen)
		return strings.Split(strings.TrimSpace(string(b)), "\n")
	}

	p.Discover(context.Background())
	if got := read(); !slices.Equal(got, []string{"--version none", "auth none"}) {
		t.Fatalf("no account: %q", got)
	}
	account := filepath.Join(dir, "accounts", "claude", "0123456789abcdef")
	p.SetHome(account)
	p.Discover(context.Background())
	if got := read(); !slices.Equal(got, []string{"--version " + account, "auth " + account}) {
		t.Fatalf("an account: %q", got)
	}
	if env := p.LoginCommand(context.Background(), "").Env; env[len(env)-1] != HomeVar+"="+account {
		t.Fatalf("its sign-in: %q", env[len(env)-1])
	}
	other := filepath.Join(dir, "accounts", "claude", "fedcba9876543210")
	if env := p.LoginCommand(context.Background(), other).Env; env[len(env)-1] != HomeVar+"="+other {
		t.Fatalf("a sign-in to another account: %q", env[len(env)-1])
	}
	if !p.SignedIn(context.Background(), other) || !slices.Equal(read(), []string{"auth " + other}) {
		t.Fatal("another account's sign-in is asked with its folder")
	}
}

// TestAccountCacheReadsItsFolderAlone (工单 #191): the usage Claude Code
// cached is read from an account's folder alone, never from the home's,
// which is another account's.
func TestAccountCacheReadsItsFolderAlone(t *testing.T) {
	home := t.TempDir()
	os.WriteFile(filepath.Join(home, ".claude.json"), []byte(`{"cachedUsageUtilization":{"fetchedAtMs":1763640000000,"utilization":{"five_hour":{"utilization":20}}}}`), 0o600)
	if u := (&CacheUsage{Home: home}).Read(); u.Unavailable != "" {
		t.Fatalf("the home's: %+v", u)
	}
	if u := (&CacheUsage{Home: home, Account: t.TempDir()}).Read(); u.Unavailable != CacheNone {
		t.Fatalf("an account without one read the home's: %+v", u)
	}
}
