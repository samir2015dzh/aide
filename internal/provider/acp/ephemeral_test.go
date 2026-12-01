package acp

import (
	"context"
	"os"
	"path/filepath"
	"testing"

	"github.com/samir2015dzh/aide/internal/provider"
)

// A one-off Antigravity turn (a quota warm-up, 工单 #222) is forgotten by its
// server as it closes: none of its files stay in <GEMINI_HOME>/antigravity-acp;
// a session that is not one-off keeps them.
func TestAntigravityEphemeralSessionForgotten(t *testing.T) {
	for _, ephemeral := range []bool{true, false} {
		home := t.TempDir()
		env := append(os.Environ(), "GEMINI_HOME="+home, "FAKE_ACP_AGY_STORE="+home, "FAKE_ACP_STATE="+t.TempDir())
		p := &Provider{Agent: antigravityAgent("darwin"), Binary: fakeBin}
		dir := t.TempDir()
		s, err := p.Start(context.Background(), provider.StartSpec{WorkDir: dir, TempDir: t.TempDir(), Prompt: "say hi", Env: env, Ephemeral: ephemeral,
			Gate: func(context.Context, provider.ToolAction) provider.Decision {
				return provider.Decision{Reason: "no tools"}
			}})
		if err != nil {
			t.Fatal(err)
		}
		if _, done := collect(t, s); done.IsError {
			t.Fatalf("its turn failed: %+v", done)
		}
		s.Close()
		left, _ := os.ReadDir(filepath.Join(home, "antigravity-acp", "conversations"))
		brain, _ := os.ReadDir(filepath.Join(home, "antigravity-acp", "brain"))
		if ephemeral && (len(left) != 0 || len(brain) != 0) {
			t.Fatalf("one-off: left %v, brain %v", left, brain)
		}
		if !ephemeral && len(left) == 0 {
			t.Fatal("a session that is not one-off was forgotten")
		}
	}
}
