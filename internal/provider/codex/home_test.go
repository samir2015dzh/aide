package codex

import (
	"context"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
)

// TestAccountFolderReachesItsCheck (工单 #191): with an account's folder
// set, Codex's check (its version, its sign-in) runs with CODEX_HOME
// naming it, and its sign-in is that folder's.
func TestAccountFolderReachesItsCheck(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("a shell script stands in for codex")
	}
	dir := t.TempDir()
	seen := filepath.Join(dir, "seen")
	bin := filepath.Join(dir, "codex")
	// Signed in only in the account's folder, as Codex keeps it there.
	os.WriteFile(bin, []byte("#!/bin/sh\necho \"$1 ${CODEX_HOME:-none}\" >> "+seen+"\ncase \"$1\" in --version) echo 'codex-cli 0.171.0';; login) [ -e \"$CODEX_HOME/signed-in\" ] && echo 'Logged in using ChatGPT' || { echo 'Not logged in'; exit 1; };; esac\n"), 0o755)
	t.Setenv("CODEX_HOME", "")
	p := &Provider{Binary: bin}
	if p.Discover(context.Background()).LoggedIn {
		t.Fatal("signed in with no account")
	}
	account := filepath.Join(dir, "accounts", "codex", "0123456789abcdef")
	os.MkdirAll(account, 0o700)
	os.WriteFile(filepath.Join(account, "signed-in"), nil, 0o600)
	os.Remove(seen)
	p.SetHome(account)
	if !p.Discover(context.Background()).LoggedIn {
		t.Fatal("not signed in with the account's folder")
	}
	b, _ := os.ReadFile(seen)
	if got := strings.TrimSpace(string(b)); got != "--version "+account+"\nlogin "+account {
		t.Fatalf("what it ran: %q", got)
	}
}

// TestArchiveInTheThreadsAccount (工单 #191): a thread is archived by the Codex of the account its session started
// with (env), not of the account active now; with none, the system default's.
func TestArchiveInTheThreadsAccount(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("a shell script stands in for codex")
	}
	dir := t.TempDir()
	seen := filepath.Join(dir, "seen")
	bin := filepath.Join(dir, "codex")
	os.WriteFile(bin, []byte("#!/bin/sh\necho \"$1 ${CODEX_HOME:-none}\" >> "+seen+"\nexit 1\n"), 0o755)
	t.Setenv("CODEX_HOME", "")
	p := &Provider{Binary: bin}
	p.SetHome(filepath.Join(dir, "active"))
	p.Archive(context.Background(), "t1", true, []string{"CODEX_HOME=" + filepath.Join(dir, "its")})
	p.Archive(context.Background(), "t2", true, nil)
	b, _ := os.ReadFile(seen)
	if got := strings.TrimSpace(string(b)); got != "app-server "+filepath.Join(dir, "its")+"\napp-server none" {
		t.Fatalf("what it ran: %q", got)
	}
}
