package machine

import (
	"bytes"
	"os"
	"os/exec"
	"testing"
)

// A secret sealed with the keychain's key opens again, and the file holds no
// trace of it; a value kept from before opens as it is (工单 #232 P1). It
// writes to the login keychain, so it runs where asked (the Mac workflow).
func TestKeychainSecrets(t *testing.T) {
	if os.Getenv("AIDE_KEYCHAIN_TEST") == "" {
		t.Skip("writes to the login keychain: set AIDE_KEYCHAIN_TEST=1")
	}
	keychainService = "com.aide.app.agent-secrets.test"
	t.Cleanup(func() {
		exec.Command("/usr/bin/security", "delete-generic-password", "-s", keychainService, "-a", keychainAccount).Run()
	})
	sealed, err := sealSecret([]byte("sk-test-123"))
	if err != nil {
		t.Fatal(err)
	}
	if bytes.Contains(sealed, []byte("sk-test")) || !bytes.HasPrefix(sealed, []byte(sealedPrefix)) {
		t.Fatalf("sealed: %q", sealed)
	}
	secretKey.key = nil // read the key back from the keychain
	plain, err := openSecret(sealed)
	if err != nil || string(plain) != "sk-test-123" {
		t.Fatalf("opened %q %v", plain, err)
	}
	if old, err := openSecret([]byte("kept-before")); err != nil || string(old) != "kept-before" {
		t.Fatalf("from before: %q %v", old, err)
	}
}
