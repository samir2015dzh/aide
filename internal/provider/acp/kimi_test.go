package acp

import (
	"os"
	"path/filepath"
	"testing"
)

func TestDiscoverKimiModelsAndBatchAgents(t *testing.T) {
	dir := t.TempDir()
	cfg := `
default_model = "kimi-k2-thinking"

[models.kimi-k2-thinking]
provider = "moonshot"
model = "kimi-k2-thinking"

[models.kimi-k2-0905-preview]
provider = "moonshot"
model = "kimi-k2-0905-preview"
`
	if err := os.WriteFile(filepath.Join(dir, "config.toml"), []byte(cfg), 0o600); err != nil {
		t.Fatal(err)
	}
	t.Setenv("KIMI_CODE_HOME", dir)

	models, defModel := discoverKimiModels()
	if defModel != "kimi-k2-thinking" {
		t.Fatalf("expected default model kimi-k2-thinking, got %q", defModel)
	}
	if len(models) != 2 {
		t.Fatalf("expected 2 kimi models, got %d: %+v", len(models), models)
	}

	// Verify #259 and #269 ACP catalog registrations exist.
	for _, want := range []string{"kimi", "cursor", "opencode", "gemini", "kiro", "qoder", "qodercn", "mcode"} {
		found := false
		for _, a := range Agents {
			if a.Name == want {
				found = true
				break
			}
		}
		if !found {
			t.Fatalf("expected ACP agent %q registered in Agents catalog", want)
		}
	}
}
