package acp

import (
	"encoding/json"
	"net/url"
	"os"
	"path/filepath"
	"runtime"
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
		if cleanWork != "" && shellCwdSafe(cleanWork, act.Raw) {
			if tokens, ok := parseSimpleCommand(act.Command); ok && len(tokens) > 0 {
				if isGitReadOnly(cleanWork, tokens) {
					return "git_readonly", true, "git_readonly"
				}
				if isShellReadOnly(cleanWork, tokens) {
					return "shell_readonly", true, "shell_readonly"
				}
			}
		}
	}

	// Non-whitelisted calls: compute sessionKey only when non-destructive.
	if isDestructive(act, rk, workDir) {
		return "", false, ""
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
		if cleanWork != "" && !shellCwdSafe(cleanWork, act.Raw) {
			return true
		}
		return isDestructiveCommand(act.Command)
	}
	return false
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
		base := filepath.Base(strings.Trim(f, `"'`))
		switch base {
		case "rm", "rmdir", "unlink", "shred", "del", "erase", "remove-item",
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
// unquoted escapes, brace expansion, newlines, or unclosed quotes.
func parseSimpleCommand(cmd string) ([]string, bool) {
	s := strings.TrimSpace(cmd)
	if s == "" {
		return nil, false
	}
	if strings.ContainsAny(s, ";&|><`\n\r\x00") || strings.Contains(s, "$(") || strings.Contains(s, "${") {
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
			case '$', '(', ')', '\\', '{', '}':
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

func isGitReadOnly(cleanWork string, tokens []string) bool {
	if len(tokens) < 2 || tokens[0] != "git" {
		return false
	}
	i := 1
	for i < len(tokens) && strings.HasPrefix(tokens[i], "-") {
		f := tokens[i]
		switch {
		case f == "--no-pager", f == "-p", f == "--paginate", f == "--no-optional-locks":
			i++
		case f == "-C":
			if i+1 >= len(tokens) || !withinWorkspaceResolved(cleanWork, tokens[i+1]) {
				return false
			}
			i += 2
		case strings.HasPrefix(f, "-C") && len(f) > 2:
			if !withinWorkspaceResolved(cleanWork, f[2:]) {
				return false
			}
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
	afterDashDash := false
	for _, a := range args {
		if a == "--" {
			afterDashDash = true
			continue
		}
		if afterDashDash {
			continue
		}
		if a == "--output" || strings.HasPrefix(a, "--output=") ||
			a == "--ext-diff" || a == "--no-index" ||
			a == "--contents" || strings.HasPrefix(a, "--contents=") ||
			a == "--orderfile" || strings.HasPrefix(a, "--orderfile=") ||
			a == "-O" || strings.HasPrefix(a, "-O") ||
			a == "--exclude-from" || strings.HasPrefix(a, "--exclude-from=") ||
			a == "--exclude-per-directory" || strings.HasPrefix(a, "--exclude-per-directory=") ||
			a == "--mailmap" || strings.HasPrefix(a, "--mailmap=") ||
			a == "--textconv" || strings.HasPrefix(a, "--textconv=") ||
			a == "--exec" || strings.HasPrefix(a, "--exec=") ||
			a == "--open-files-in-pager" || strings.HasPrefix(a, "--open-files-in-pager=") ||
			(sub == "ls-files" && (a == "-X" || strings.HasPrefix(a, "-X"))) {
			return false
		}
	}
	switch sub {
	case "status", "diff", "log", "show", "rev-parse", "ls-files", "blame", "shortlog", "describe":
		return gitPathArgsSafe(cleanWork, args)
	case "branch":
		listMode := false
		var pos []string
		for j := 0; j < len(args); j++ {
			a := args[j]
			if !strings.HasPrefix(a, "-") {
				pos = append(pos, a)
				continue
			}
			switch {
			case a == "-l", a == "--list":
				listMode = true
			case a == "--contains", a == "--no-contains", a == "--merged", a == "--no-merged", a == "--points-at":
				listMode = true
				if j+1 < len(args) && !strings.HasPrefix(args[j+1], "-") {
					j++
				}
			case strings.HasPrefix(a, "--contains="), strings.HasPrefix(a, "--no-contains="),
				strings.HasPrefix(a, "--merged="), strings.HasPrefix(a, "--no-merged="),
				strings.HasPrefix(a, "--points-at="):
				listMode = true
			case strings.HasPrefix(a, "--sort="), strings.HasPrefix(a, "--format="),
				a == "-a", a == "--all", a == "-r", a == "--remotes", a == "-v", a == "-vv", a == "--verbose", a == "--show-current", a == "--color", a == "--no-color":
			default:
				// Reject -d, -D, -m, -M, -c, -C, -f, -u, --delete, --move, --copy, etc.
				return false
			}
		}
		if len(pos) > 0 && !listMode {
			return false
		}
		return true
	case "tag":
		hasList := false
		for _, a := range args {
			switch {
			case a == "-l", a == "--list":
				hasList = true
			case strings.HasPrefix(a, "--contains="), strings.HasPrefix(a, "--no-contains="),
				strings.HasPrefix(a, "--merged="), strings.HasPrefix(a, "--no-merged="),
				strings.HasPrefix(a, "--points-at="):
				hasList = true
			case strings.HasPrefix(a, "--sort="), strings.HasPrefix(a, "--format="), a == "-n":
			case strings.HasPrefix(a, "-"):
				return false
			}
		}
		return hasList
	case "remote":
		if len(args) == 0 {
			return true
		}
		switch args[0] {
		case "-v", "--verbose":
			return len(args) == 1
		case "show":
			hasNoQuery := false
			hasRemote := false
			for _, a := range args[1:] {
				if strings.HasPrefix(a, "-") {
					if a != "-n" {
						return false
					}
					hasNoQuery = true
					continue
				}
				if strings.Contains(a, "://") || strings.ContainsAny(a, `:/\`) {
					return false
				}
				hasRemote = true
			}
			return hasNoQuery && hasRemote
		case "get-url":
			hasRemote := false
			for _, a := range args[1:] {
				if strings.HasPrefix(a, "-") {
					if a != "--push" && a != "--all" {
						return false
					}
					continue
				}
				if strings.Contains(a, "://") || strings.ContainsAny(a, `:/\`) {
					return false
				}
				hasRemote = true
			}
			return hasRemote
		default:
			return false
		}
	default:
		return false
	}
}

func hasParentTraversal(p string) bool {
	norm := strings.ReplaceAll(p, `\`, "/")
	for _, seg := range strings.Split(norm, "/") {
		if seg == ".." {
			return true
		}
	}
	return false
}

func hasWindowsDrivePrefix(p string) bool {
	if filepath.VolumeName(p) != "" {
		return true
	}
	return len(p) >= 2 && ((p[0] >= 'a' && p[0] <= 'z') || (p[0] >= 'A' && p[0] <= 'Z')) && p[1] == ':'
}

func gitPathArgsSafe(cleanWork string, args []string) bool {
	afterDashDash := false
	for _, a := range args {
		if a == "--" {
			afterDashDash = true
			continue
		}
		if !afterDashDash && strings.HasPrefix(a, "-") {
			continue
		}
		p := a
		isPathspec := false
		if strings.HasPrefix(p, ":") {
			if afterDashDash || strings.HasPrefix(p, ":(") || strings.HasPrefix(p, ":/") || strings.HasPrefix(p, ":!") || strings.HasPrefix(p, ":^") {
				isPathspec = true
				rest := p[1:]
				if strings.HasPrefix(rest, "(") {
					end := strings.IndexByte(rest, ')')
					if end < 0 {
						return false
					}
					rest = rest[end+1:]
				} else {
					rest = strings.TrimLeft(rest, "/!^*")
				}
				p = rest
				if p == "" {
					continue
				}
			}
		}
		if strings.HasPrefix(p, "/") || strings.HasPrefix(p, `\`) || strings.HasPrefix(p, "~") ||
			filepath.IsAbs(p) || hasWindowsDrivePrefix(p) || hasParentTraversal(p) {
			return false
		}
		if afterDashDash || isPathspec {
			if !withinWorkspaceResolved(cleanWork, p) {
				return false
			}
		} else {
			// If a pre-"--" arg names an existing workspace path (e.g. a symlink),
			// ensure its target stays inside cleanWork.
			if _, err := os.Lstat(filepath.Join(cleanWork, p)); err == nil {
				if !withinWorkspaceResolved(cleanWork, p) {
					return false
				}
			}
		}
	}
	return true
}

func isShellReadOnly(cleanWork string, tokens []string) bool {
	base := tokens[0]
	args := tokens[1:]
	switch base {
	case "pwd":
		for _, a := range args {
			if a != "-L" && a != "-P" {
				return false
			}
		}
		return true
	case "ls", "stat", "wc", "head", "tail", "cat", "rg", "grep":
	default:
		return false
	}

	for _, a := range args {
		if strings.HasPrefix(a, "~") {
			return false
		}
		if a == "--pre" || strings.HasPrefix(a, "--pre=") ||
			a == "--pre-glob" || strings.HasPrefix(a, "--pre-glob=") ||
			a == "--file" || strings.HasPrefix(a, "--file=") ||
			a == "--files-from" || strings.HasPrefix(a, "--files-from=") ||
			a == "--files0-from" || strings.HasPrefix(a, "--files0-from=") ||
			a == "--exclude-from" || strings.HasPrefix(a, "--exclude-from=") ||
			a == "--ignore-file" || strings.HasPrefix(a, "--ignore-file=") ||
			a == "-o" || a == "--output" || strings.HasPrefix(a, "--output=") {
			return false
		}
		if base == "tail" && (a == "-f" || a == "-F" || a == "--follow" || strings.HasPrefix(a, "--follow=")) {
			return false
		}
		if base == "rg" && (a == "--follow" || (strings.HasPrefix(a, "-") && !strings.HasPrefix(a, "--") && strings.ContainsAny(a[1:], "fL"))) {
			return false
		}
		if base == "grep" && (a == "--dereference-recursive" || (strings.HasPrefix(a, "-") && !strings.HasPrefix(a, "--") && strings.ContainsAny(a[1:], "fR"))) {
			return false
		}
	}

	hasExplicitPattern := false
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
		if a == "-" {
			return false // reading stdin is not useful here
		}
		if strings.HasPrefix(a, "-") {
			if base == "rg" || base == "grep" {
				if a == "--regexp" || strings.HasPrefix(a, "--regexp=") {
					hasExplicitPattern = true
				} else if !strings.HasPrefix(a, "--") && len(a) > 1 {
					if idx := strings.IndexByte(a[1:], 'e'); idx >= 0 {
						hasExplicitPattern = true
						// If 'e' is the final char of the short flag bundle (e.g. "-e" or "-ie"),
						// it consumes the next argument as the pattern. Otherwise the trailing
						// bytes (e.g. "-ie.") are the pattern itself.
						if idx == len(a[1:])-1 {
							if i+1 >= len(args) {
								return false
							}
							i++
						}
						continue
					}
				}
			}
			if shellFlagTakesArg(base, a) {
				if i+1 >= len(args) {
					return false
				}
				i++
			}
			continue
		}
		pos = append(pos, a)
	}

	pathArgs := pos
	if base == "rg" || base == "grep" {
		hasFilesFlag := base == "rg" && slices.Contains(args, "--files")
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
		if !withinWorkspaceResolved(cleanWork, p) {
			return false
		}
	}
	return true
}

func shellFlagTakesArg(base, flag string) bool {
	if strings.Contains(flag, "=") {
		return false
	}
	switch base {
	case "head", "tail":
		return flag == "-n" || flag == "--lines" || flag == "-c" || flag == "--bytes"
	case "ls":
		return flag == "-I" || flag == "--ignore" || flag == "--hide" ||
			flag == "--time-style" || flag == "--quoting-style" || flag == "--format" ||
			flag == "--sort" || flag == "--time" || flag == "-w" || flag == "--width" || flag == "-T" || flag == "--tabsize"
	case "stat":
		return flag == "-c" || flag == "--format" || flag == "--printf"
	case "rg":
		switch flag {
		case "-e", "--regexp", "-g", "--glob", "--iglob", "-t", "--type", "-T", "--type-not", "--type-add",
			"-A", "--after-context", "-B", "--before-context", "-C", "--context", "-m", "--max-count",
			"--max-depth", "--max-filesize", "-E", "--encoding", "-j", "--threads", "--color", "--colors",
			"--path-separator", "--field-match-separator", "--context-separator", "--sort", "--sortr", "-M", "--max-columns":
			return true
		}
	case "grep":
		switch flag {
		case "-e", "--regexp", "-A", "--after-context", "-B", "--before-context", "-C", "--context",
			"-m", "--max-count", "--include", "--exclude", "--exclude-dir",
			"--label", "-d", "--directories", "-D", "--devices":
			return true
		}
	}
	return false
}

func shellCwdSafe(cleanWork string, raw json.RawMessage) bool {
	if len(raw) == 0 {
		return true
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
		return false
	}
	for _, d := range []string{in.Cwd, in.Cwd2, in.WorkingDirectory, in.WorkingDirCamel, in.Dir, in.Directory} {
		if strings.TrimSpace(d) != "" && !withinWorkspaceResolved(cleanWork, strings.TrimSpace(d)) {
			return false
		}
	}
	return true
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
			if p != "" && baseCwd != "" && !filepath.IsAbs(p) && !strings.HasPrefix(p, "/") && !strings.HasPrefix(p, `\`) && !strings.HasPrefix(p, "~") && !hasWindowsDrivePrefix(p) {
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
	if strings.HasPrefix(strings.ToLower(p), "file://") {
		if u, err := url.Parse(p); err == nil && strings.EqualFold(u.Scheme, "file") && (u.Host == "" || strings.EqualFold(u.Host, "localhost")) {
			up := u.Path
			if runtime.GOOS == "windows" {
				up = filepath.FromSlash(strings.TrimPrefix(up, "/"))
			}
			return up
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
