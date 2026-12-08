package acp

import (
	"os"
	"path/filepath"
	"regexp"
	"strings"

	"github.com/samir2015dzh/aide/internal/provider"
)

var kimiModelSectionRE = regexp.MustCompile(`(?m)^\s*\[models\.([^\]]+)\]`)
var kimiDefaultModelRE = regexp.MustCompile(`(?m)^\s*default_model\s*=\s*"([^"]+)"`)

// discoverKimiModels reads configured models from $KIMI_CODE_HOME/config.toml
// or ~/.kimi/config.toml so Kimi Code shows its model list immediately upon
// discovery without needing an extra handshake (工单 #259).
func discoverKimiModels() ([]provider.Model, string) {
	home, _ := os.UserHomeDir()
	candidates := []string{}
	if kh := strings.TrimSpace(os.Getenv("KIMI_CODE_HOME")); kh != "" {
		candidates = append(candidates, filepath.Join(kh, "config.toml"))
	}
	if home != "" {
		candidates = append(candidates,
			filepath.Join(home, ".kimi", "config.toml"),
			filepath.Join(home, ".kimi-code", "config.toml"),
		)
	}
	for _, p := range candidates {
		b, err := os.ReadFile(p)
		if err != nil {
			continue
		}
		return parseKimiConfigModels(string(b))
	}
	return nil, ""
}

func parseKimiConfigModels(raw string) ([]provider.Model, string) {
	var models []provider.Model
	seen := map[string]bool{}
	var defModel string
	if m := kimiDefaultModelRE.FindStringSubmatch(raw); len(m) == 2 {
		defModel = strings.TrimSpace(m[1])
	}
	for _, m := range kimiModelSectionRE.FindAllStringSubmatch(raw, -1) {
		if len(m) < 2 {
			continue
		}
		id := strings.Trim(strings.TrimSpace(m[1]), `"'`)
		if id == "" || seen[id] {
			continue
		}
		seen[id] = true
		models = append(models, provider.Model{ID: id, Name: id})
	}
	if defModel != "" && !seen[defModel] {
		models = append([]provider.Model{{ID: defModel, Name: defModel}}, models...)
	}
	return models, defModel
}
