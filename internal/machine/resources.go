package machine

import (
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"regexp"
	"slices"
	"strings"

	"connectrpc.com/connect"

	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	"github.com/samir2015dzh/aide/internal/provider"
)

type discoveredMCP struct {
	Name    string
	Source  string
	Command string
	Args    []string
	Env     map[string]string
}

type discoveredSkill struct {
	Name        string
	Description string
	Path        string
	Content     string
}

// ListMachineResources discovers installed skills and MCP servers on this
// machine for Saved Agents configuration and strict validation (工单 #267).
func (n *Machine) ListMachineResources() *machinev1.ListMachineResourcesResponse {
	skills, mcps := n.discoverResources("")
	res := &machinev1.ListMachineResourcesResponse{}
	for _, sk := range skills {
		res.Skills = append(res.Skills, &machinev1.MachineSkill{
			Name:        sk.Name,
			Description: sk.Description,
			Path:        sk.Path,
		})
	}
	for _, m := range mcps {
		res.McpServers = append(res.McpServers, &machinev1.MachineMCPServer{
			Name:   m.Name,
			Source: m.Source,
		})
	}
	return res
}

func (n *Machine) discoverResources(projectPath string) ([]discoveredSkill, []discoveredMCP) {
	home, _ := os.UserHomeDir()
	skillRoots := []string{}
	if projectPath != "" {
		skillRoots = append(skillRoots,
			filepath.Join(projectPath, ".claude", "skills"),
			filepath.Join(projectPath, ".aide", "skills"),
			filepath.Join(projectPath, "skills"),
		)
	}
	if n != nil && n.cfg.DataDir != "" {
		skillRoots = append(skillRoots, filepath.Join(n.cfg.DataDir, "skills"))
	}
	if home != "" {
		skillRoots = append(skillRoots,
			filepath.Join(home, ".aide", "skills"),
			filepath.Join(home, ".claude", "skills"),
			filepath.Join(home, ".codex", "skills"),
		)
	}
	if extra := strings.TrimSpace(os.Getenv("AIDE_SKILLS_DIR")); extra != "" {
		skillRoots = append([]string{extra}, skillRoots...)
	}

	var skills []discoveredSkill
	seenSkills := map[string]bool{}
	for _, root := range skillRoots {
		entries, err := os.ReadDir(root)
		if err != nil {
			continue
		}
		for _, e := range entries {
			name := e.Name()
			if strings.HasPrefix(name, ".") {
				continue
			}
			var skillFile string
			if e.IsDir() {
				candidate := filepath.Join(root, name, "SKILL.md")
				if _, err := os.Stat(candidate); err == nil {
					skillFile = candidate
				}
			} else if strings.HasSuffix(strings.ToLower(name), ".md") {
				skillFile = filepath.Join(root, name)
				name = strings.TrimSuffix(name, filepath.Ext(name))
			}
			if skillFile == "" {
				continue
			}
			key := strings.ToLower(name)
			if seenSkills[key] {
				continue
			}
			raw, err := os.ReadFile(skillFile)
			if err != nil {
				continue
			}
			seenSkills[key] = true
			desc := extractSkillDescription(string(raw))
			skills = append(skills, discoveredSkill{
				Name:        name,
				Description: desc,
				Path:        skillFile,
				Content:     strings.TrimSpace(string(raw)),
			})
		}
	}

	var mcps []discoveredMCP
	seenMCP := map[string]bool{}
	addMCP := func(m discoveredMCP) {
		key := strings.ToLower(strings.TrimSpace(m.Name))
		if key == "" || seenMCP[key] {
			return
		}
		seenMCP[key] = true
		mcps = append(mcps, m)
	}

	jsonConfigs := []struct {
		path   string
		source string
	}{}
	if extra := strings.TrimSpace(os.Getenv("AIDE_MCP_CONFIG")); extra != "" {
		jsonConfigs = append(jsonConfigs, struct{ path, source string }{extra, "aide"})
	}
	if n != nil && n.cfg.DataDir != "" {
		jsonConfigs = append(jsonConfigs, struct{ path, source string }{filepath.Join(n.cfg.DataDir, "mcp.json"), "aide"})
	}
	if projectPath != "" {
		jsonConfigs = append(jsonConfigs, struct{ path, source string }{filepath.Join(projectPath, ".mcp.json"), "project"})
	}
	if home != "" {
		jsonConfigs = append(jsonConfigs,
			struct{ path, source string }{filepath.Join(home, ".aide", "mcp.json"), "aide"},
			struct{ path, source string }{filepath.Join(home, ".claude.json"), "claude"},
			struct{ path, source string }{filepath.Join(home, ".claude", "settings.json"), "claude"},
		)
	}
	for _, cfg := range jsonConfigs {
		for _, m := range parseMCPJSONFile(cfg.path, cfg.source) {
			addMCP(m)
		}
	}
	if home != "" {
		for _, m := range parseCodexMCPToml(filepath.Join(home, ".codex", "config.toml")) {
			addMCP(m)
		}
	}

	slices.SortFunc(skills, func(a, b discoveredSkill) int { return strings.Compare(a.Name, b.Name) })
	slices.SortFunc(mcps, func(a, b discoveredMCP) int { return strings.Compare(a.Name, b.Name) })
	return skills, mcps
}

func extractSkillDescription(raw string) string {
	for _, line := range strings.Split(raw, "\n") {
		line = strings.TrimSpace(line)
		if strings.HasPrefix(strings.ToLower(line), "description:") {
			return strings.Trim(strings.TrimSpace(line[len("description:"):]), `"'`)
		}
	}
	for _, line := range strings.Split(raw, "\n") {
		line = strings.TrimSpace(line)
		if line == "" || line == "---" || strings.HasPrefix(line, "#") {
			continue
		}
		if len(line) > 120 {
			return line[:120] + "…"
		}
		return line
	}
	return ""
}

func parseMCPJSONFile(path, source string) []discoveredMCP {
	b, err := os.ReadFile(path)
	if err != nil {
		return nil
	}
	var root struct {
		MCPServers map[string]struct {
			Command string            `json:"command"`
			Args    []string          `json:"args"`
			Env     map[string]string `json:"env"`
		} `json:"mcpServers"`
	}
	if json.Unmarshal(b, &root) != nil {
		return nil
	}
	var out []discoveredMCP
	for name, srv := range root.MCPServers {
		out = append(out, discoveredMCP{
			Name:    name,
			Source:  source,
			Command: srv.Command,
			Args:    srv.Args,
			Env:     srv.Env,
		})
	}
	return out
}

var codexMCPSectionRE = regexp.MustCompile(`(?m)^\s*\[mcp_servers\.([^\]]+)\]`)

func parseCodexMCPToml(path string) []discoveredMCP {
	b, err := os.ReadFile(path)
	if err != nil {
		return nil
	}
	var out []discoveredMCP
	for _, m := range codexMCPSectionRE.FindAllStringSubmatch(string(b), -1) {
		if len(m) < 2 {
			continue
		}
		name := strings.Trim(strings.TrimSpace(m[1]), `"'`)
		if name != "" {
			out = append(out, discoveredMCP{Name: name, Source: "codex"})
		}
	}
	return out
}

// resolveSavedAgentRecipe strictly validates every requested skill and MCP server
// on this machine (工单 #267). Any missing skill or MCP server fails explicitly
// with FAILED_PRECONDITION instead of silently downgrading.
func (s *Sessions) resolveSavedAgentRecipe(projectPath, systemPrompt string, reqSkills, reqMCP []string) (instructions string, mcpServers []provider.MCPServer, err error) {
	if len(reqSkills) == 0 && len(reqMCP) == 0 {
		return strings.TrimSpace(systemPrompt), nil, nil
	}
	var skills []discoveredSkill
	var mcps []discoveredMCP
	if s.discoverResources != nil {
		skills, mcps = s.discoverResources(projectPath)
	}
	skillByName := map[string]discoveredSkill{}
	for _, sk := range skills {
		skillByName[strings.ToLower(sk.Name)] = sk
	}
	mcpByName := map[string]discoveredMCP{}
	for _, m := range mcps {
		mcpByName[strings.ToLower(m.Name)] = m
	}

	var missingSkills, missingMCP []string
	var skillDocs []string
	for _, name := range reqSkills {
		name = strings.TrimSpace(name)
		if name == "" {
			continue
		}
		sk, ok := skillByName[strings.ToLower(name)]
		if !ok {
			missingSkills = append(missingSkills, name)
			continue
		}
		skillDocs = append(skillDocs, fmt.Sprintf("[Skill: %s]\n%s", sk.Name, sk.Content))
	}
	for _, name := range reqMCP {
		name = strings.TrimSpace(name)
		if name == "" {
			continue
		}
		m, ok := mcpByName[strings.ToLower(name)]
		if !ok {
			missingMCP = append(missingMCP, name)
			continue
		}
		if m.Command != "" {
			mcpServers = append(mcpServers, provider.MCPServer{
				Name:    m.Name,
				Command: m.Command,
				Args:    m.Args,
				Env:     m.Env,
			})
		}
	}
	if len(missingSkills) > 0 || len(missingMCP) > 0 {
		var parts []string
		if len(missingSkills) > 0 {
			parts = append(parts, "missing skills: "+strings.Join(missingSkills, ", "))
		}
		if len(missingMCP) > 0 {
			parts = append(parts, "missing MCP servers: "+strings.Join(missingMCP, ", "))
		}
		return "", nil, cerrReason(
			connect.CodeFailedPrecondition,
			"saved_agent_missing_dependency",
			map[string]string{
				"missing_skills": strings.Join(missingSkills, ", "),
				"missing_mcp":    strings.Join(missingMCP, ", "),
			},
			"saved agent recipe cannot start (%s)", strings.Join(parts, "; "),
		)
	}

	parts := []string{}
	if sp := strings.TrimSpace(systemPrompt); sp != "" {
		parts = append(parts, sp)
	}
	parts = append(parts, skillDocs...)
	return strings.Join(parts, "\n\n"), mcpServers, nil
}
