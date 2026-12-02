package acp

import (
	"encoding/json"
	"path/filepath"
	"slices"
	"strings"

	"github.com/samir2015dzh/aide/internal/provider"
)

// Owner permission choices emitted on EventQuestion in workspace-write mode
// when ACPAutoAllow is "once" or "session" (工单 #210).
const (
	PermAllowOnce    = "Allow once"
	PermAllowSession = "Allow similar in this session"
	PermDeny         = "Deny"
)

// ClassifyAutoAllow classifies a normalized ACP tool action against Aide's
// deterministic read-only whitelist and computes a session-memory key for
// non-destructive owner approvals (工单 #210).
//
// Whitelisted readOnlySafe categories (all strictly confined to workDir):
//   - "read_workspace":   read tool calls whose paths stay inside workDir
//   - "search_workspace": search tool calls whose paths stay inside workDir
//   - "git_readonly":     single non-chained git read-only subcommands
//   - "shell_readonly":   single non-chained read-only shell utilities
func ClassifyAutoAllow(act provider.ToolAction, rawKind string, workDir string) (category string, readOnlySafe bool, sessionKey string) {
	cleanWork := cleanWorkspace(workDir)
	rk := strings.ToLower(strings.TrimSpace(rawKind))
	isApplyEdits := provider.BatchToolName(act.Name) == "apply_edits"

	// 1 & 2: Workspace-confined reads and searches.
	if !isApplyEdits && rk != "edit" && rk != "delete" && rk != "move" && rk != "execute" && rk != "fetch" {
		if rk == "read" || act.Kind == provider.ToolRead {
			if cleanWork != "" && pathsWithinWorkspace(cleanWork, actionPaths(act)) {
				return "read_workspace", true, "read_workspace"
			}
		}
		if rk == "search" || act.Kind == provider.ToolSearch {
			if cleanWork != "" && pathsWithinWorkspace(cleanWork, actionPaths(act)) {
				return "search_workspace", true, "search_workspace"
			}
		}
	}

	// 3 & 4: Workspace-confined read-only git and shell commands.
	// apply_edits always writes files, so it is never readOnlySafe even when
	// paired with a read-only verify command.
	if !isApplyEdits && (act.Kind == provider.ToolShell || rk == "execute") {
		if baseDir, ok := shellEffectiveCwd(cleanWork, act.Raw); ok {
			if tokens, ok := parseSimpleCommand(act.Command); ok && len(tokens) > 0 {
				if isGitReadOnly(cleanWork, baseDir, tokens) {
					return "git_readonly", true, "git_readonly"
				}
				if isShellReadOnly(cleanWork, baseDir, tokens) {
					return "shell_readonly", true, "shell_readonly"
				}
			}
		}
	}

	// Non-whitelisted calls: compute sessionKey only when non-destructive.
	if isDestructive(act, rk, workDir) {
		return "", false, ""
	}
	if isApplyEdits {
		if strings.TrimSpace(act.Command) != "" {
			if tokens, ok := parseSimpleCommand(act.Command); ok && len(tokens) > 0 {
				base := filepath.Base(tokens[0])
				if base != "" && base != "." && base != "/" && base != `\` {
					return "", false, "apply_edits_verify:" + base
				}
			}
			return "", false, ""
		}
		return "", false, "edit_workspace"
	}
	switch {
	case rk == "edit" || rk == "move" || act.Kind == provider.ToolEdit:
		return "", false, "edit_workspace"
	case act.Kind == provider.ToolShell || rk == "execute":
		if tokens, ok := parseSimpleCommand(act.Command); ok && len(tokens) > 0 {
			base := filepath.Base(tokens[0])
			if base != "" && base != "." && base != "/" && base != `\` {
				return "", false, "shell:" + base
			}
		}
	case act.Kind == provider.ToolNetwork || rk == "fetch":
		return "", false, "network"
	case act.Kind == provider.ToolMCP && act.Name != "":
		return "", false, "mcp:" + act.Name
	}
	return "", false, ""
}

// isDestructive reports whether act is destructive or escapes workDir, in
// which case session-wide approval memory must never be offered or applied.
func isDestructive(act provider.ToolAction, rawKind string, workDir string) bool {
	rk := strings.ToLower(strings.TrimSpace(rawKind))
	if rk == "delete" {
		return true
	}
	cleanWork := cleanWorkspace(workDir)
	if provider.BatchToolName(act.Name) == "apply_edits" {
		if cleanWork == "" {
			return true
		}
		paths := actionPaths(act)
		if len(paths) == 0 || !pathsWithinWorkspace(cleanWork, paths) {
			return true
		}
		if strings.TrimSpace(act.Command) != "" && isDestructiveCommand(act.Command) {
			return true
		}
	}
	switch {
	case rk == "edit" || rk == "move" || act.Kind == provider.ToolEdit:
		if cleanWork == "" {
			return true
		}
		paths := actionPaths(act)
		if len(paths) == 0 || !pathsWithinWorkspace(cleanWork, paths) {
			return true
		}
		if patchHasDelete(act.Raw) {
			return true
		}
		return false
	case rk == "read" || act.Kind == provider.ToolRead || rk == "search" || act.Kind == provider.ToolSearch:
		if cleanWork == "" {
			return true
		}
		return !pathsWithinWorkspace(cleanWork, actionPaths(act))
	case act.Kind == provider.ToolShell || rk == "execute":
		if cleanWork != "" {
			if _, ok := shellEffectiveCwd(cleanWork, act.Raw); !ok {
				return true
			}
		}
		return isDestructiveCommand(act.Command)
	}
	return false
}

func stripWinExeSuffix(name string) string {
	for _, ext := range []string{".exe", ".cmd", ".bat", ".com"} {
		if strings.HasSuffix(name, ext) {
			return strings.TrimSuffix(name, ext)
		}
	}
	return name
}

func isDestructiveCommand(cmd string) bool {
	trimmed := strings.TrimSpace(cmd)
	if trimmed == "" {
		return true
	}
	low := strings.ToLower(trimmed)
	for _, sub := range []string{
		"reset --hard",
		"push --force",
		"push -f",
		"checkout --",
		"clean -f",
		"clean -fd",
		"clean -fx",
		"clean -df",
		"clean --force",
	} {
		if strings.Contains(low, sub) {
			return true
		}
	}
	// Split on shell separators as well as whitespace so chained commands
	// like "echo ok && rm -rf build" are always recognized as destructive.
	fields := strings.FieldsFunc(low, func(r rune) bool {
		switch r {
		case ' ', '\t', '\n', '\r', ';', '|', '&', '(', ')', '`', '<', '>':
			return true
		}
		return false
	})
	for i, f := range fields {
		base := stripWinExeSuffix(filepath.Base(strings.Trim(f, `"'`)))
		switch base {
		case "rm", "rmdir", "rd", "ri", "unlink", "shred", "del", "erase", "remove-item",
			"mkfs", "fdisk", "dd", "format", "wipe", "drop", "truncate",
			"sudo", "su":
			return true
		case "git":
			if gitTokensDestructive(fields[i+1:]) {
				return true
			}
		}
	}
	return false
}

func gitTokensDestructive(args []string) bool {
	for i, a := range args {
		switch a {
		case "clean":
			for _, x := range args[i+1:] {
				if x == "--force" || (strings.HasPrefix(x, "-") && !strings.HasPrefix(x, "--") && strings.Contains(x, "f")) {
					return true
				}
			}
		case "reset":
			if slices.Contains(args[i+1:], "--hard") {
				return true
			}
		case "push":
			for _, x := range args[i+1:] {
				if x == "-f" || x == "--force" || strings.HasPrefix(x, "--force") {
					return true
				}
			}
		case "branch":
			if slices.Contains(args[i+1:], "-d") || slices.Contains(args[i+1:], "-D") || slices.Contains(args[i+1:], "--delete") {
				return true
			}
		}
	}
	return false
}

func patchHasDelete(raw json.RawMessage) bool {
	var in struct {
		Patch  string `json:"patch"`
		Action string `json:"action"`
	}
	if json.Unmarshal(raw, &in) != nil {
		return false
	}
	if strings.EqualFold(strings.TrimSpace(in.Action), "delete") {
		return true
	}
	for _, op := range strings.Split(in.Patch, ";;") {
		if strings.HasPrefix(strings.ToLower(strings.TrimSpace(op)), "delete ") {
			return true
		}
	}
	return false
}

// parseSimpleCommand tokenizes a single command line, rejecting any shell
// chaining, redirection, subshells, command substitution, parameter expansion,
// unquoted escapes/globs, brace expansion, Windows cmd.exe expansion/escapes
// (% ^ !), newlines, or unclosed quotes.
func parseSimpleCommand(cmd string) ([]string, bool) {
	s := strings.TrimSpace(cmd)
	if s == "" {
		return nil, false
	}
	if strings.ContainsAny(s, ";&|><`\n\r\x00%^!") || strings.Contains(s, "$(") || strings.Contains(s, "${") {
		return nil, false
	}
	var tokens []string
	var cur strings.Builder
	inToken := false
	quote := rune(0)
	runes := []rune(s)
	for i := 0; i < len(runes); i++ {
		r := runes[i]
		switch {
		case quote == '\'':
			if r == '\'' {
				quote = 0
			} else {
				cur.WriteRune(r)
			}
		case quote == '"':
			if r == '"' {
				quote = 0
			} else if r == '\\' && i+1 < len(runes) && (runes[i+1] == '"' || runes[i+1] == '\\') {
				i++
				cur.WriteRune(runes[i])
			} else if r == '$' {
				return nil, false
			} else {
				cur.WriteRune(r)
			}
		default:
			switch r {
			case '\'', '"':
				quote = r
				inToken = true
			case ' ', '\t':
				if inToken {
					tokens = append(tokens, cur.String())
					cur.Reset()
					inToken = false
				}
			case '$', '(', ')', '\\', '{', '}', '*', '?', '[', ']':
				return nil, false
			default:
				cur.WriteRune(r)
				inToken = true
			}
		}
	}
	if quote != 0 {
		return nil, false
	}
	if inToken {
		tokens = append(tokens, cur.String())
	}
	return tokens, len(tokens) > 0
}

func resolveWithinWork(cleanWork, baseDir, p string) (string, bool) {
	if cleanWork == "" {
		return "", false
	}
	p = strings.TrimSpace(p)
	if p == "" || strings.ContainsRune(p, 0) || strings.HasPrefix(p, "~") {
		return "", false
	}
	if strings.HasPrefix(strings.ToLower(p), "file:") {
		parsed, ok := provider.ParseFileURI(p)
		if !ok {
			return "", false
		}
		p = parsed
	}
	if hasWindowsDrivePrefix(p) && !filepath.IsAbs(p) {
		return "", false
	}
	if !filepath.IsAbs(p) && (strings.HasPrefix(p, "/") || strings.HasPrefix(p, `\`)) {
		return "", false
	}
	root := baseDir
	if root == "" {
		root = cleanWork
	}
	resolved, ok := provider.ResolvePath(root, p)
	if !ok || !provider.InsideDir(cleanWork, resolved) {
		return "", false
	}
	return resolved, true
}

func isGitReadOnly(cleanWork, baseDir string, tokens []string) bool {
	if len(tokens) < 2 || tokens[0] != "git" {
		return false
	}
	curDir := baseDir
	if curDir == "" {
		curDir = cleanWork
	}
	i := 1
	for i < len(tokens) && strings.HasPrefix(tokens[i], "-") {
		f := tokens[i]
		switch {
		case f == "--no-pager", f == "-p", f == "--paginate", f == "--no-optional-locks":
			i++
		case f == "-C":
			if i+1 >= len(tokens) {
				return false
			}
			nextDir, ok := resolveWithinWork(cleanWork, curDir, tokens[i+1])
			if !ok {
				return false
			}
			curDir = nextDir
			i += 2
		case strings.HasPrefix(f, "-C") && len(f) > 2:
			nextDir, ok := resolveWithinWork(cleanWork, curDir, f[2:])
			if !ok {
				return false
			}
			curDir = nextDir
			i++
		default:
			// Reject -c, --config-env, --exec-path, --git-dir, --work-tree,
			// --output, --ext-diff, and any unknown global git flag.
			return false
		}
	}
	if i >= len(tokens) {
		return false
	}
	sub := tokens[i]
	args := tokens[i+1:]
	return provider.ValidateReadOnlyGit(cleanWork, curDir, sub, args, true) == nil
}

func hasWindowsDrivePrefix(p string) bool {
	if filepath.VolumeName(p) != "" {
		return true
	}
	return len(p) >= 2 && ((p[0] >= 'a' && p[0] <= 'z') || (p[0] >= 'A' && p[0] <= 'Z')) && p[1] == ':'
}

type shellCmdSpec struct {
	boolLong   map[string]bool
	valLong    map[string]bool
	optValLong map[string]bool
	boolShort  string
	valShort   string
	allowNum   bool // legacy -<digits> (head/tail)
}

func flagSet(names ...string) map[string]bool {
	m := make(map[string]bool, len(names))
	for _, n := range names {
		m[n] = true
	}
	return m
}

var readonlyShellSpecs = map[string]shellCmdSpec{
	"pwd": {
		boolShort: "LP",
	},
	"ls": {
		boolLong: flagSet(
			"--all", "--almost-all", "--human-readable", "--recursive", "--reverse",
			"--classify", "--directory", "--inode", "--numeric-uid-gid", "--no-group",
			"--size", "--full-time", "--group-directories-first", "--color", "--no-color",
		),
		valLong: flagSet(
			"--ignore", "--hide", "--width", "--tabsize", "--sort", "--time",
			"--time-style", "--quoting-style", "--format", "--indicator-style", "--block-size",
		),
		optValLong: flagSet(
			"--color", "--classify", "--sort", "--time", "--time-style",
			"--quoting-style", "--format", "--indicator-style", "--block-size",
		),
		// Deliberately excludes -L / --dereference so recursive listings never follow symlinks outside workDir.
		boolShort: "laAhRrtS1dFipqCGkmnosuvx",
		valShort:  "IwT",
	},
	"stat": {
		boolLong:  flagSet("--terse", "--file-system"),
		valLong:   flagSet("--format", "--printf"),
		boolShort: "tfx",
		valShort:  "c",
	},
	"wc": {
		boolLong:  flagSet("--bytes", "--chars", "--lines", "--max-line-length", "--words"),
		boolShort: "clmwL",
	},
	"head": {
		boolLong:  flagSet("--quiet", "--silent", "--verbose", "--zero-terminated"),
		valLong:   flagSet("--lines", "--bytes"),
		boolShort: "qvz",
		valShort:  "nc",
		allowNum:  true,
	},
	"tail": {
		boolLong:  flagSet("--quiet", "--silent", "--verbose", "--zero-terminated"),
		valLong:   flagSet("--lines", "--bytes"),
		boolShort: "qvz",
		valShort:  "nc",
		allowNum:  true,
	},
	"cat": {
		boolLong: flagSet(
			"--show-all", "--number-nonblank", "--show-ends", "--number",
			"--squeeze-blank", "--show-tabs", "--show-nonprinting",
		),
		boolShort: "AbEenstTuv",
	},
	"rg": {
		boolLong: flagSet(
			"--ignore-case", "--smart-case", "--case-sensitive", "--line-number",
			"--no-line-number", "--files-with-matches", "--files-without-match",
			"--count", "--count-matches", "--word-regexp", "--line-regexp",
			"--invert-match", "--fixed-strings", "--quiet", "--hidden", "--no-ignore",
			"--no-ignore-vcs", "--no-ignore-dot", "--no-heading", "--heading",
			"--with-filename", "--no-filename", "--only-matching", "--files",
			"--stats", "--json", "--vimgrep", "--column", "--multiline",
			"--multiline-dotall", "--pcre2", "--trim", "--passthrough", "--null",
			"--null-data", "--text", "--binary", "--one-file-system", "--no-messages",
			"--sort-files", "--type-list", "--version",
		),
		valLong: flagSet(
			"--regexp", "--glob", "--iglob", "--type", "--type-not", "--type-add",
			"--after-context", "--before-context", "--context", "--max-count",
			"--max-depth", "--max-filesize", "--encoding", "--threads", "--color",
			"--colors", "--path-separator", "--field-match-separator",
			"--context-separator", "--sort", "--sortr", "--max-columns", "--engine",
			"--replace",
		),
		// Excludes -f/--file, -L/--follow, --pre, --pre-glob, --ignore-file.
		boolShort: "inlcwvFQSsuUHhNo0pa.",
		valShort:  "egtTABCmEjMd",
	},
	"grep": {
		boolLong: flagSet(
			"--extended-regexp", "--fixed-strings", "--basic-regexp", "--perl-regexp",
			"--ignore-case", "--no-ignore-case", "--invert-match", "--word-regexp",
			"--line-regexp", "--count", "--files-without-match", "--files-with-matches",
			"--with-filename", "--no-filename", "--line-number", "--quiet", "--silent",
			"--no-messages", "--recursive", "--only-matching", "--byte-offset",
			"--null", "--text", "--binary", "--color",
		),
		valLong: flagSet(
			"--regexp", "--after-context", "--before-context", "--context",
			"--max-count", "--include", "--exclude", "--exclude-dir",
			"--label", "--binary-files",
		),
		optValLong: flagSet("--color", "--binary-files"),
		// Excludes -f/--file, -R/--dereference-recursive, --exclude-from.
		boolShort: "EFGPivwxcLlHhnqsrIobZ",
		valShort:  "eABCm",
	},
}

func isASCIIUint(s string) bool {
	if s == "" {
		return false
	}
	for i := 0; i < len(s); i++ {
		if s[i] < '0' || s[i] > '9' {
			return false
		}
	}
	return true
}

func isShellReadOnly(cleanWork, baseDir string, tokens []string) bool {
	base := tokens[0]
	args := tokens[1:]
	spec, ok := readonlyShellSpecs[base]
	if !ok {
		return false
	}

	saw := map[string]bool{}
	var pos []string
	afterDashDash := false
	for i := 0; i < len(args); i++ {
		a := args[i]
		if afterDashDash {
			pos = append(pos, a)
			continue
		}
		if a == "--" {
			afterDashDash = true
			continue
		}
		if a == "-" || strings.HasPrefix(a, "~") {
			return false
		}
		if strings.HasPrefix(a, "--") {
			name := a
			hasEq := false
			if eq := strings.IndexByte(a, '='); eq >= 0 {
				name = a[:eq]
				hasEq = true
			}
			switch {
			case !hasEq && spec.boolLong[name]:
				saw[name] = true
			case spec.optValLong[name]:
				saw[name] = true
			case spec.valLong[name]:
				saw[name] = true
				if !hasEq {
					if i+1 >= len(args) {
						return false
					}
					i++
				}
			default:
				return false
			}
			continue
		}
		if strings.HasPrefix(a, "-") && len(a) > 1 {
			if spec.allowNum && isASCIIUint(a[1:]) {
				continue
			}
			for j := 1; j < len(a); j++ {
				ch := a[j]
				if strings.IndexByte(spec.boolShort, ch) >= 0 {
					saw["-"+string(ch)] = true
					continue
				}
				if strings.IndexByte(spec.valShort, ch) >= 0 {
					saw["-"+string(ch)] = true
					if j == len(a)-1 {
						if i+1 >= len(args) {
							return false
						}
						i++
					}
					// Any trailing bytes in this token are the option's value
					// (e.g. -Tmake, -n20), never subsequent short flags.
					break
				}
				return false
			}
			continue
		}
		pos = append(pos, a)
	}

	if base == "pwd" {
		return len(pos) == 0
	}

	pathArgs := pos
	if base == "rg" || base == "grep" {
		hasExplicitPattern := saw["-e"] || saw["--regexp"]
		hasFilesFlag := base == "rg" && (saw["--files"] || saw["--type-list"])
		if !hasExplicitPattern && !hasFilesFlag {
			if len(pos) == 0 {
				return false
			}
			pathArgs = pos[1:]
		}
	} else if base != "ls" && len(pathArgs) == 0 {
		// stat, wc, head, tail, cat require at least one workspace file path.
		return false
	}

	for _, p := range pathArgs {
		if _, ok := resolveWithinWork(cleanWork, baseDir, p); !ok {
			return false
		}
	}
	return true
}

func shellEffectiveCwd(cleanWork string, raw json.RawMessage) (string, bool) {
	if cleanWork == "" {
		return "", false
	}
	if len(raw) == 0 {
		return cleanWork, true
	}
	var in struct {
		Cwd              string `json:"cwd"`
		Cwd2             string `json:"Cwd"`
		WorkingDirectory string `json:"working_directory"`
		WorkingDirCamel  string `json:"workingDirectory"`
		Dir              string `json:"dir"`
		Directory        string `json:"directory"`
	}
	if json.Unmarshal(raw, &in) != nil {
		return "", false
	}
	effective := cleanWork
	set := false
	for _, d := range []string{in.Cwd, in.Cwd2, in.WorkingDirectory, in.WorkingDirCamel, in.Dir, in.Directory} {
		d = strings.TrimSpace(d)
		if d == "" {
			continue
		}
		res, ok := resolveWithinWork(cleanWork, cleanWork, d)
		if !ok {
			return "", false
		}
		if !set {
			effective = res
			set = true
		}
	}
	return effective, true
}

func actionPaths(act provider.ToolAction) []string {
	var out []string
	add := func(p string) {
		p = normalizeInputPath(p)
		if p != "" && !slices.Contains(out, p) {
			out = append(out, p)
		}
	}
	for _, p := range act.Paths {
		add(p)
	}
	var in map[string]any
	if len(act.Raw) > 0 && json.Unmarshal(act.Raw, &in) == nil {
		baseCwd := ""
		for _, ck := range []string{"cwd", "Cwd", "working_directory", "workingDirectory"} {
			if s, ok := in[ck].(string); ok && strings.TrimSpace(s) != "" {
				baseCwd = strings.TrimSpace(s)
				break
			}
		}
		resolveRel := func(p string) string {
			p = normalizeInputPath(p)
			if p != "" && baseCwd != "" && !strings.HasPrefix(strings.ToLower(p), "file:") &&
				!filepath.IsAbs(p) && !strings.HasPrefix(p, "/") && !strings.HasPrefix(p, `\`) &&
				!strings.HasPrefix(p, "~") && !hasWindowsDrivePrefix(p) {
				return baseCwd + string(filepath.Separator) + p
			}
			return p
		}
		for _, k := range []string{"path", "file_path", "filePath", "TargetFile", "target_file", "AbsolutePath", "absolute_path", "source", "destination", "new_path", "dir", "directory", "file", "filename"} {
			if v, ok := in[k].(string); ok {
				add(resolveRel(v))
			}
		}
		if baseCwd != "" {
			add(baseCwd)
		}
		for _, k := range []string{"paths", "files"} {
			for _, item := range rawList(in[k]) {
				if s, ok := item.(string); ok {
					add(resolveRel(s))
				}
			}
		}
		for _, item := range rawList(in["edits"]) {
			if m, ok := item.(map[string]any); ok {
				for _, k := range []string{"path", "file_path", "filePath", "file", "TargetFile", "target_file", "source", "destination", "new_path"} {
					if s, ok := m[k].(string); ok && strings.TrimSpace(s) != "" {
						add(resolveRel(s))
					}
				}
			}
		}
		for _, item := range rawList(in["queries"]) {
			if m, ok := item.(map[string]any); ok {
				for _, k := range []string{"path", "dir", "directory"} {
					if s, ok := m[k].(string); ok && strings.TrimSpace(s) != "" {
						add(resolveRel(s))
					}
				}
				for _, pItem := range rawList(m["paths"]) {
					if s, ok := pItem.(string); ok {
						add(resolveRel(s))
					}
				}
			}
		}
	}
	return out
}

func rawList(v any) []any {
	switch x := v.(type) {
	case []any:
		return x
	case string:
		var arr []any
		if json.Unmarshal([]byte(strings.TrimSpace(x)), &arr) == nil {
			return arr
		}
	}
	return nil
}

func normalizeInputPath(p string) string {
	p = strings.TrimSpace(p)
	if strings.HasPrefix(strings.ToLower(p), "file:") {
		if parsed, ok := provider.ParseFileURI(p); ok {
			return parsed
		}
	}
	return p
}

func cleanWorkspace(workDir string) string {
	return provider.CleanWorkspace(workDir)
}

func withinWorkspace(workDir, p string) bool {
	cleanWork := cleanWorkspace(workDir)
	if cleanWork == "" {
		return false
	}
	return withinWorkspaceResolved(cleanWork, p)
}

func pathsWithinWorkspace(cleanWork string, paths []string) bool {
	if len(paths) == 0 {
		return false
	}
	for _, p := range paths {
		if !withinWorkspaceResolved(cleanWork, p) {
			return false
		}
	}
	return true
}

func withinWorkspaceResolved(cleanWork, p string) bool {
	return provider.InsideDir(cleanWork, p)
}
