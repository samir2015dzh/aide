package e2e

import (
	"fmt"
	"os"
	"testing"

	"github.com/samir2015dzh/aide/internal/provider/codex/codextest"
)

// Real Codex runs (AIDE_REAL_CLI, AIDE_CHAOS) must not write threads
// or trusted projects into the user's own Codex state.
func TestMain(m *testing.M) {
	cleanup, err := codextest.IsolateHome()
	if err != nil {
		fmt.Fprintln(os.Stderr, "isolating CODEX_HOME:", err)
		os.Exit(1)
	}
	// Nor may a machine here run its DSH sessions in the user's own DSH
	// Desktop (工单 #303): a test names its DSH home.
	dsh, err := os.MkdirTemp("", "aide-dsh-home-")
	if err != nil {
		fmt.Fprintln(os.Stderr, "isolating DSH_HOME:", err)
		os.Exit(1)
	}
	if os.Getenv("AIDE_REAL_DSH") == "" {
		os.Setenv("DSH_HOME", dsh)
	}
	// These tests' agents stand for agents on other computers, though they
	// run on this one beside the machines: they reach them through the
	// relay. TestLocalAgent turns the local way on for its own.
	os.Setenv("AIDE_LOCAL", "off")
	// Every agent here was let in a moment before: none is new, but in
	// TestHeldForTheOwner, which holds a new one's messages as the owner
	// ruled (docs/agent-messages.md §15.5).
	os.Setenv("AIDE_TEST_NEW_AGENT_DAYS", "0")
	// The CLI's words are read in English here, whatever this computer's
	// language (work order #38); TestCLIInChinese asks for Chinese.
	os.Setenv("AIDE_LANG", "en")
	// The machines started here keep to the built-in model catalog
	// snapshot rather than download models.dev and LiteLLM (#114).
	os.Setenv("AIDE_NO_MODEL_CATALOG_SYNC", "1")
	code := m.Run()
	cleanup()
	os.Exit(code)
}
