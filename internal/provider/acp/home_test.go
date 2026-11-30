package acp

import (
	"bytes"
	"context"
	"os"
	"path/filepath"
	"testing"
)

// TestAntigravityAccountFolder (工单 #191): with an account's folder set,
// Antigravity's check reads its sign-in from that folder, and a sign-in
// from Aide to an account has its server write there, not in the home
// folder; another ACP agent takes no folder.
func TestAntigravityAccountFolder(t *testing.T) {
	home := t.TempDir()
	t.Setenv("GEMINI_HOME", home)
	t.Setenv("FAKE_ACP_STATE", t.TempDir())
	t.Setenv("FAKE_ACP_AUTH", "oauth-personal")
	t.Setenv("FAKE_ACP_AUTH_HOME", "1")
	p := &Provider{Agent: Agent{Name: "antigravity", Command: "fakeacp", Args: []string{"acp"}}, Binary: fakeBin}
	if p.HomeVar() != "GEMINI_HOME" || (&Provider{Agent: Agent{Name: "gemini"}}).HomeVar() != "" {
		t.Fatal("only Antigravity takes an account folder")
	}
	account := filepath.Join(t.TempDir(), "accounts", "antigravity", "0123456789abcdef")
	os.MkdirAll(account, 0o700)

	if err := p.Login(context.Background(), "oauth-personal", &bytes.Buffer{}, "GEMINI_HOME="+account); err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(filepath.Join(account, "antigravity-acp", "settings.json")); err != nil {
		t.Fatalf("its server kept no sign-in in the account's folder: %v", err)
	}
	if _, err := os.Stat(filepath.Join(home, "antigravity-acp")); err == nil {
		t.Fatal("a sign-in to an account wrote in the home folder")
	}
	if i := p.Discover(context.Background()); i.LoggedIn {
		t.Fatalf("the home folder has no sign-in: %+v", i)
	}
	p.SetHome(account)
	if i := p.Discover(context.Background()); !i.LoggedIn || i.LoginUnconfirmed {
		t.Fatalf("the account's folder has its sign-in: %+v", i)
	}
}
