package provider

import (
	"context"
	"encoding/json"
	"errors"
	"net/url"
	"os"
	"path/filepath"
	"runtime"
	"slices"
	"strings"
)

// The three-tier permission presets (工单 #89 / #111), least allowed first,
// as Aide's gate enforces them for an agent with no sandbox Aide can
// configure (Antigravity, and Claude Code since 工单 #180): read-only takes
// reads and searches; workspace-write also takes edits inside the session's
// workspace (symlinks resolved), and denies shell commands and network
// fetches, which Aide cannot confine to the workspace or keep offline;
// danger-full-access allows them. Any other mode is not limited here.
const (
	PresetReadOnly       = "read-only"
	PresetWorkspaceWrite = "workspace-write"
	PresetFullAccess     = "danger-full-access"
)

// PresetModes are the presets as an agent offers them.
func PresetModes() []Mode {
	return []Mode{{ID: PresetReadOnly, Name: PresetReadOnly}, {ID: PresetWorkspaceWrite, Name: PresetWorkspaceWrite}, {ID: PresetFullAccess, Name: PresetFullAccess}}
}

// LivePresetGate is PresetGate with the mode the session has now, each call
// (工单 #170: a mode changed while it runs decides its next call).
func LivePresetGate(mode func() string, workDir string, next Gate) Gate {
	return func(ctx context.Context, a ToolAction) Decision {
		return PresetGate(mode(), workDir, next)(ctx, a)
	}
}

// PresetGate enforces mode (one of the presets) before next.
func PresetGate(mode, workDir string, next Gate) Gate {
	if next == nil {
		next = func(context.Context, ToolAction) Decision { return Decision{Allow: true} }
	}
	if mode == PresetFullAccess {
		return next
	}
	cleanWork := CleanWorkspace(workDir)
	deny := func(reason string) Decision { return Decision{Allow: false, Reason: reason} }
	checkEdit := func(a ToolAction) (Decision, bool) {
		if BatchToolName(a.Name) == "apply_edits" && (strings.TrimSpace(a.Command) != "" || ApplyEditsVerify(a.Raw) != "") {
			return deny("workspace-write mode: apply_edits verify runs a shell command, which is not allowed; start the session in danger-full-access to allow it"), false
		}
		if cleanWork == "" {
			return deny("workspace-write mode: the session has no workspace to check the edit against"), false
		}
		paths := editPaths(a)
		if len(paths) == 0 {
			return deny("workspace-write mode: the edit names no file, so Aide cannot check that it stays inside the workspace"), false
		}
		for _, p := range paths {
			if !InsideDir(cleanWork, p) {
				return deny("workspace-write mode: " + p + " is outside the session workspace"), false
			}
		}
		return Decision{}, true
	}
	return func(ctx context.Context, a ToolAction) Decision {
		switch mode {
		case "read-only":
			if a.Kind != ToolRead && a.Kind != ToolSearch {
				return deny("read-only mode: modifying files or running commands is not allowed")
			}
		case "workspace-write":
			switch a.Kind {
			case ToolShell:
				return deny("workspace-write mode: Aide cannot keep shell commands inside the workspace, so they are not allowed; start the session in danger-full-access to allow them")
			case ToolNetwork:
				return deny("workspace-write mode: network access is not allowed; start the session in danger-full-access to allow it")
			case ToolEdit:
				if d, ok := checkEdit(a); !ok {
					return d
				}
			case ToolMCP, ToolOther:
				switch AideMCPToolName(a.Name) {
				case "apply_edits":
					if d, ok := checkEdit(a); !ok {
						return d
					}
				case "message_send", "message_contacts", "workspace_request", "workspace_requests", "workspace_confirm", "batch_search", "quick_outline", "aide_message_send":
					// Aide's own built-in tools enforce their own server-side checks.
				default:
					return deny("workspace-write mode: external or unrecognized tool calls are not allowed; start the session in danger-full-access to allow them")
				}
			}
		}
		return next(ctx, a)
	}
}

// ApplyEditsVerify extracts a non-empty verify command from an apply_edits
// tool payload, if present.
func ApplyEditsVerify(raw json.RawMessage) string {
	var in map[string]any
	if len(raw) == 0 || json.Unmarshal(raw, &in) != nil {
		return ""
	}
	switch v := in["verify"].(type) {
	case string:
		return strings.TrimSpace(v)
	case []any:
		var parts []string
		for _, x := range v {
			if s, ok := x.(string); ok && strings.TrimSpace(s) != "" {
				parts = append(parts, strings.TrimSpace(s))
			}
		}
		return strings.Join(parts, " ")
	case map[string]any:
		for _, k := range []string{"command", "cmd", "script"} {
			if s, ok := v[k].(string); ok && strings.TrimSpace(s) != "" {
				return strings.TrimSpace(s)
			}
		}
		if len(v) > 0 {
			b, _ := json.Marshal(v)
			return string(b)
		}
	case bool:
		if v {
			return "verify"
		}
	}
	return ""
}

// editPaths are all files an edit names across its locations, diffs, and the
// path fields of its raw input (Antigravity's, Claude's, or other agents'
// spelling). Both a.Paths and a.Raw are inspected so a safe location cannot
// mask an out-of-workspace destination or edit entry in a.Raw.
func editPaths(a ToolAction) []string {
	var out []string
	add := func(p string) {
		p = strings.TrimSpace(p)
		if p != "" && !slices.Contains(out, p) {
			out = append(out, p)
		}
	}
	for _, p := range a.Paths {
		add(p)
	}
	var in map[string]any
	if len(a.Raw) == 0 || json.Unmarshal(a.Raw, &in) != nil {
		return out
	}
	baseCwd := ""
	for _, ck := range []string{"cwd", "Cwd", "working_directory", "workingDirectory"} {
		if s, ok := in[ck].(string); ok && strings.TrimSpace(s) != "" {
			baseCwd = strings.TrimSpace(s)
			add(baseCwd)
			break
		}
	}
	resolveRel := func(p string) string {
		p = strings.TrimSpace(p)
		if p == "" || baseCwd == "" {
			return p
		}
		if strings.HasPrefix(strings.ToLower(p), "file:") || strings.HasPrefix(p, "~") ||
			filepath.IsAbs(p) || strings.HasPrefix(p, "/") || strings.HasPrefix(p, `\`) || isWindowsDriveRelative(p) {
			return p
		}
		return baseCwd + string(filepath.Separator) + p
	}
	for _, k := range []string{"path", "file_path", "filePath", "TargetFile", "target_file", "AbsolutePath", "absolute_path", "source", "destination", "new_path", "file", "filename", "notebook_path"} {
		if v, ok := in[k].(string); ok {
			add(resolveRel(v))
		}
	}
	for _, k := range []string{"paths", "files"} {
		for _, item := range jsonList(in[k]) {
			if s, ok := item.(string); ok {
				add(resolveRel(s))
			}
		}
	}
	for _, item := range jsonList(in["edits"]) {
		if m, ok := item.(map[string]any); ok {
			for _, k := range []string{"path", "file_path", "filePath", "file", "TargetFile", "target_file", "source", "destination", "new_path"} {
				if s, ok := m[k].(string); ok && strings.TrimSpace(s) != "" {
					add(resolveRel(s))
				}
			}
		}
	}
	return out
}

// CleanWorkspace resolves symlinks and NTFS junctions in workDir and returns
// its clean absolute path, or "" if workDir is empty or cannot be resolved.
func CleanWorkspace(workDir string) string {
	if strings.TrimSpace(workDir) == "" {
		return ""
	}
	abs, err := filepath.Abs(workDir)
	if err != nil {
		return ""
	}
	r, ok := resolvePath("", abs)
	if !ok {
		return ""
	}
	return canonicalExistingDir(r)
}

func isDriveLetter(b byte) bool {
	return (b >= 'a' && b <= 'z') || (b >= 'A' && b <= 'Z')
}

// ParseFileURI converts a local file: URI to an absolute OS path, or ("", false)
// if invalid, non-local, or not absolute on the current OS.
func ParseFileURI(raw string) (string, bool) {
	u, err := url.Parse(raw)
	if err != nil || !strings.EqualFold(u.Scheme, "file") || (u.Host != "" && !strings.EqualFold(u.Host, "localhost")) {
		return "", false
	}
	p := u.Path
	if runtime.GOOS == "windows" {
		if len(p) >= 3 && p[0] == '/' && isDriveLetter(p[1]) && p[2] == ':' {
			p = p[1:]
		}
		p = filepath.FromSlash(p)
	}
	if p == "" || strings.ContainsRune(p, 0) || !filepath.IsAbs(p) {
		return "", false
	}
	return p, true
}

// InsideDir reports whether p (relative to dir when not absolute) stays at or
// below dir once symlinks and junctions are resolved component-by-component
// before collapsing ".." segments (matching OS kernel path lookup). dir must
// be resolved.
func InsideDir(dir, p string) bool {
	if dir == "" {
		return false
	}
	p = strings.TrimSpace(p)
	if p == "" || strings.ContainsRune(p, 0) || strings.HasPrefix(p, "~") {
		return false
	}
	if strings.HasPrefix(strings.ToLower(p), "file:") {
		parsed, ok := ParseFileURI(p)
		if !ok {
			return false
		}
		p = parsed
	}
	if isWindowsDriveRelative(p) {
		return false
	}
	if !filepath.IsAbs(p) && (strings.HasPrefix(p, "/") || strings.HasPrefix(p, `\`)) {
		return false
	}
	resolved, ok := resolvePath(dir, p)
	if !ok {
		return false
	}
	if runtime.GOOS == "windows" && !strings.EqualFold(filepath.VolumeName(dir), filepath.VolumeName(resolved)) {
		return false
	}
	rel, err := filepath.Rel(dir, resolved)
	return err == nil && rel != ".." && !strings.HasPrefix(rel, ".."+string(filepath.Separator)) && !filepath.IsAbs(rel)
}

func insideDir(dir, p string) bool { return InsideDir(dir, p) }

func isWindowsDriveRelative(p string) bool {
	if filepath.VolumeName(p) != "" && !filepath.IsAbs(p) {
		return true
	}
	if len(p) >= 2 && isDriveLetter(p[0]) && p[1] == ':' {
		if len(p) == 2 || (p[2] != '/' && p[2] != '\\') {
			return true
		}
	}
	return false
}

func splitPathComponents(s string) []string {
	if runtime.GOOS == "windows" {
		s = strings.ReplaceAll(s, `\`, "/")
	}
	return strings.Split(s, "/")
}

// ResolvePath resolves p component-by-component from base (or p's volume root
// when absolute), following symlinks and Windows NTFS junctions before
// collapsing ".." segments.
func ResolvePath(base, p string) (string, bool) {
	return resolvePath(base, p)
}

// resolvePath walks p component-by-component from base (or p's volume root if
// absolute), resolving each symlink/junction before applying subsequent ".."
// segments. Non-existent trailing segments are kept lexically after their
// resolved parent; loops or unstat-able errors fail closed (ok=false).
func resolvePath(base, p string) (string, bool) {
	if isWindowsDriveRelative(p) {
		return "", false
	}
	var cur string
	var comps []string
	if filepath.IsAbs(p) {
		vol := filepath.VolumeName(p)
		cur = vol + string(filepath.Separator)
		comps = splitPathComponents(p[len(vol):])
	} else {
		cur = base
		comps = splitPathComponents(p)
	}
	depth := 0
	for i := 0; i < len(comps); i++ {
		c := comps[i]
		if c == "" || c == "." {
			continue
		}
		if c == ".." {
			cur = filepath.Dir(cur)
			continue
		}
		next := filepath.Join(cur, c)
		fi, err := os.Lstat(next)
		if err == nil {
			target, isLink, ok := readLinkOrReparse(next, fi)
			if !ok {
				return "", false
			}
			if isLink {
				depth++
				if depth > 40 {
					return "", false
				}
				if isWindowsDriveRelative(target) {
					return "", false
				}
				var tComps []string
				if filepath.IsAbs(target) {
					tVol := filepath.VolumeName(target)
					cur = tVol + string(filepath.Separator)
					tComps = splitPathComponents(target[len(tVol):])
				} else if strings.HasPrefix(target, "/") || strings.HasPrefix(target, `\`) {
					// Root-relative target on Windows (e.g. \Windows\System32):
					// rebase onto the current drive root instead of cur.
					cur = filepath.VolumeName(cur) + string(filepath.Separator)
					tComps = splitPathComponents(target)
				} else {
					tComps = splitPathComponents(target)
				}
				rest := comps[i+1:]
				merged := make([]string, 0, len(tComps)+len(rest))
				merged = append(merged, tComps...)
				merged = append(merged, rest...)
				comps = merged
				i = -1
				continue
			}
		} else if !errors.Is(err, os.ErrNotExist) {
			return "", false
		}
		cur = next
	}
	return filepath.Clean(cur), true
}
