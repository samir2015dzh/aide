package machine

import (
	"context"
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"regexp"
	"slices"
	"strings"
	"time"
	"unicode/utf8"

	identityv1 "github.com/samir2015dzh/aide/gen/go/aide/identity/v1"
	"github.com/samir2015dzh/aide/internal/agyignore"
	"github.com/samir2015dzh/aide/internal/provider"
)

const (
	kAgentKickoffPack = "agent_kickoff_pack"

	// MaxKickoffPackBytes bounds the total injected <antigravity_kickoff_pack>
	// block (guidance + startup workspace snapshot) to <= 1500 UTF-8 bytes.
	MaxKickoffPackBytes = 1500
)

// AntigravityKickoffGuidance is the exact startup behavior guidance injected
// for Antigravity turn 1 when kickoff_pack is enabled (工单 #209).
// Note: every line starts with "- " so test stand-ins (fake / fakeacp) never
// treat guidance lines as scripted commands.
const AntigravityKickoffGuidance = "" +
	"- Read the startup workspace snapshot first instead of running exploratory ls or git status commands.\n" +
	"- Output a Markdown checklist (- [ ] / - [/] / - [x]) before multi-step work and emit concise 1-2 sentence progress updates at milestones.\n" +
	"- Issue independent searches and file reads in parallel in the same turn, and prefer batch_search, quick_outline, and apply_edits MCP tools.\n" +
	"- Respect .antigravityignore rules unless a path is explicitly requested."

func (n *Machine) loadAgentKickoffPacks() {
	m := map[string]bool{}
	if b, _ := n.st.Get(kAgentKickoffPack); len(b) > 0 {
		_ = json.Unmarshal(b, &m)
	}
	n.kickoffPacks = m
}

func (n *Machine) kickoffEnabledLocked(agent string) bool {
	if v, ok := n.kickoffPacks[agent]; ok {
		return v
	}
	return agent == "antigravity"
}

func (n *Machine) kickoffEnabled(agent string) bool {
	n.mu.Lock()
	defer n.mu.Unlock()
	return n.kickoffEnabledLocked(agent)
}

func (n *Machine) setAgentKickoffPack(c *identityv1.SetAgentKickoffPack) error {
	if c == nil || strings.TrimSpace(c.Agent) == "" {
		return errors.New("which coding agent?")
	}
	if !n.knownAgent(c.Agent) && !slices.Contains(AgentNames(), c.Agent) {
		return errors.New("no such coding agent")
	}
	n.mu.Lock()
	if n.kickoffPacks == nil {
		n.kickoffPacks = map[string]bool{}
	}
	n.kickoffPacks[c.Agent] = c.Enabled
	cp := make(map[string]bool, len(n.kickoffPacks))
	for k, v := range n.kickoffPacks {
		cp[k] = v
	}
	n.mu.Unlock()
	b, err := json.Marshal(cp)
	if err != nil {
		return err
	}
	if err := n.st.Set(kAgentKickoffPack, b); err != nil {
		return err
	}
	n.kickStatus()
	return nil
}

var makefileTargetRE = regexp.MustCompile(`^([A-Za-z0-9][A-Za-z0-9._-]*)\s*:`)

// buildAntigravityKickoffPack constructs a bounded (<= 1500 UTF-8 bytes)
// <antigravity_kickoff_pack>...</antigravity_kickoff_pack> block combining
// AntigravityKickoffGuidance and a workspace snapshot filtered by .antigravityignore.
func buildAntigravityKickoffPack(projPath, workDir string) string {
	const openTag = "<antigravity_kickoff_pack>\n"
	const closeTag = "\n</antigravity_kickoff_pack>"

	rules := agyignore.Load(projPath, workDir)
	snap := buildWorkspaceSnapshot(workDir, rules)

	var body strings.Builder
	body.WriteString("# Behavior Guidance\n")
	body.WriteString(AntigravityKickoffGuidance)
	if snap != "" {
		body.WriteString("\n# Workspace Snapshot\n")
		body.WriteString(snap)
	}

	budget := MaxKickoffPackBytes - len(openTag) - len(closeTag)
	trimmed := truncateLinesUTF8(body.String(), budget)
	return openTag + trimmed + closeTag
}

func buildWorkspaceSnapshot(workDir string, rules *agyignore.Rules) string {
	if strings.TrimSpace(workDir) == "" {
		return ""
	}
	var lines []string

	// 1. Git status (--porcelain=v1 --branch)
	gctx, gcancel := context.WithTimeout(context.Background(), 2*time.Second)
	if stOut, err := git(gctx, workDir, "status", "--porcelain=v1", "--branch"); err == nil {
		var statusItems []string
		for _, raw := range strings.Split(strings.TrimSpace(stOut), "\n") {
			raw = strings.TrimRight(raw, "\r")
			if raw == "" {
				continue
			}
			if strings.HasPrefix(raw, "## ") {
				lines = append(lines, "- git branch: "+provider.Redact(strings.TrimPrefix(raw, "## ")))
				continue
			}
			if len(raw) >= 4 {
				rel := strings.TrimSpace(raw[3:])
				if idx := strings.Index(rel, " -> "); idx >= 0 {
					rel = rel[idx+4:]
				}
				if rules != nil && rules.Ignored(rel, false) {
					continue
				}
			}
			statusItems = append(statusItems, strings.TrimSpace(raw))
			if len(statusItems) >= 8 {
				break
			}
		}
		if len(statusItems) == 0 {
			lines = append(lines, "- git status: clean")
		} else {
			lines = append(lines, "- git status: "+provider.Redact(strings.Join(statusItems, "; ")))
		}
	}
	gcancel()

	// 2. Recent commits (git log -n 3 --format="%h %s")
	lctx, lcancel := context.WithTimeout(context.Background(), 2*time.Second)
	if logOut, err := git(lctx, workDir, "log", "-n", "3", "--format=%h %s"); err == nil {
		var commits []string
		for _, raw := range strings.Split(strings.TrimSpace(logOut), "\n") {
			raw = strings.TrimSpace(raw)
			if raw != "" {
				commits = append(commits, raw)
			}
		}
		if len(commits) > 0 {
			lines = append(lines, "- recent commits: "+provider.Redact(strings.Join(commits, " | ")))
		}
	}
	lcancel()

	// 3. Build / scripts summary
	if scripts := summarizeBuildTargets(workDir, rules); len(scripts) > 0 {
		lines = append(lines, "- build/scripts: "+provider.Redact(strings.Join(scripts, "; ")))
	}

	// 4. 2-level directory tree filtered by .antigravityignore
	if tree := buildTwoLevelTree(workDir, rules); len(tree) > 0 {
		lines = append(lines, "- workspace tree: "+strings.Join(tree, ", "))
	}

	return strings.Join(lines, "\n")
}

func summarizeBuildTargets(workDir string, rules *agyignore.Rules) []string {
	var out []string
	allowed := func(name string) bool {
		if rules != nil && rules.Ignored(name, false) {
			return false
		}
		lst, err := os.Lstat(filepath.Join(workDir, name))
		return err == nil && lst.Mode()&os.ModeSymlink == 0 && lst.Mode().IsRegular() && lst.Size() <= 256<<10
	}

	if allowed("package.json") {
		if b, err := os.ReadFile(filepath.Join(workDir, "package.json")); err == nil {
			var pkg struct {
				Scripts map[string]string `json:"scripts"`
			}
			if json.Unmarshal(b, &pkg) == nil && len(pkg.Scripts) > 0 {
				keys := make([]string, 0, len(pkg.Scripts))
				for k := range pkg.Scripts {
					keys = append(keys, k)
				}
				slices.Sort(keys)
				if len(keys) > 6 {
					keys = keys[:6]
				}
				out = append(out, "package.json("+strings.Join(keys, ",")+")")
			}
		}
	}
	if allowed("Makefile") {
		if b, err := os.ReadFile(filepath.Join(workDir, "Makefile")); err == nil {
			var targets []string
			for _, line := range strings.Split(string(b), "\n") {
				if m := makefileTargetRE.FindStringSubmatch(line); m != nil && m[1] != ".PHONY" {
					if !slices.Contains(targets, m[1]) {
						targets = append(targets, m[1])
					}
					if len(targets) >= 6 {
						break
					}
				}
			}
			if len(targets) > 0 {
				out = append(out, "Makefile("+strings.Join(targets, ",")+")")
			}
		}
	}
	if allowed("go.mod") {
		if b, err := os.ReadFile(filepath.Join(workDir, "go.mod")); err == nil {
			var modName string
			for _, line := range strings.Split(string(b), "\n") {
				line = strings.TrimSpace(line)
				if v, ok := strings.CutPrefix(line, "module "); ok {
					modName = strings.TrimSpace(v)
					break
				}
			}
			if modName != "" {
				out = append(out, "go.mod("+filepath.Base(modName)+")")
			} else {
				out = append(out, "go.mod")
			}
		}
	}
	for _, mf := range []string{"Cargo.toml", "pyproject.toml", "build.gradle", "build.gradle.kts"} {
		if allowed(mf) {
			out = append(out, mf)
		}
	}
	return out
}

func buildTwoLevelTree(workDir string, rules *agyignore.Rules) []string {
	entries, err := os.ReadDir(workDir)
	if err != nil {
		return nil
	}
	var out []string
	for _, ent := range entries {
		name := ent.Name()
		if name == ".git" || name == agyignore.FileName {
			continue
		}
		isDir := ent.IsDir()
		if rules != nil && rules.Ignored(name, isDir) {
			continue
		}
		if !isDir {
			out = append(out, name)
			if len(out) >= 24 {
				break
			}
			continue
		}
		subEntries, err := os.ReadDir(filepath.Join(workDir, name))
		if err != nil || len(subEntries) == 0 {
			out = append(out, name+"/")
		} else {
			var subs []string
			for _, sub := range subEntries {
				subName := sub.Name()
				if subName == ".git" {
					continue
				}
				rel := name + "/" + subName
				subDir := sub.IsDir()
				if rules != nil && rules.Ignored(rel, subDir) {
					continue
				}
				if subDir {
					subs = append(subs, subName+"/")
				} else {
					subs = append(subs, subName)
				}
				if len(subs) >= 5 {
					break
				}
			}
			if len(subs) > 0 {
				out = append(out, name+"/{"+strings.Join(subs, ",")+"}")
			} else {
				out = append(out, name+"/")
			}
		}
		if len(out) >= 24 {
			break
		}
	}
	return out
}

func truncateLinesUTF8(s string, maxBytes int) string {
	if maxBytes <= 0 {
		return ""
	}
	if len(s) <= maxBytes {
		return s
	}
	cut := maxBytes
	for cut > 0 && !utf8.RuneStart(s[cut]) {
		cut--
	}
	sub := s[:cut]
	if nl := strings.LastIndexByte(sub, '\n'); nl > maxBytes/2 {
		return sub[:nl]
	}
	return strings.TrimRight(sub, "\r\n ")
}
