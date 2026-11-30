package e2e

import (
	"os"
	"path/filepath"
	"testing"
)

// accountsWorld is the environment of a machine with Antigravity's server
// (the scripted agent) keeping its sign-in where GEMINI_HOME says, as the
// real one does (工单 #191): signed in in its normal folder; an account the
// owner adds is signed in to from Aide, the server writing its sign-in in
// that account's folder.
func accountsWorld(t *testing.T) []string {
	t.Helper()
	gemini := t.TempDir()
	os.Mkdir(filepath.Join(gemini, "antigravity-acp"), 0o700)
	os.WriteFile(filepath.Join(gemini, "antigravity-acp", "settings.json"), []byte(`{"auth":{"type":"oauth-personal"}}`), 0o600)
	bin := filepath.Join(t.TempDir(), "antigravity")
	os.WriteFile(bin, []byte("#!/bin/sh\n"+
		"export FAKE_ACP_AUTH=oauth-personal FAKE_ACP_AUTH_HOME=1\n"+
		"exec '"+filepath.Join(binaries(t), "fakeacp")+"' \"$@\"\n"), 0o755)
	return []string{"GEMINI_HOME=" + gemini, "AIDE_ANTIGRAVITY_BIN=" + bin}
}
